//! Online recognition: a page image sent to a text recognition service on the internet, read
//! back as words and boxes (storytold/pdfcraft#9300, step 5).
//!
//! Two services: **Cohere** (its Command A Vision model, asked through the Chat API to transcribe
//! the page as lines with boxes) and **Google Cloud Vision** (`DOCUMENT_TEXT_DETECTION`, which
//! returns words with boxes and confidences). The rules this module keeps:
//!
//! - **Nothing is sent unless the caller builds an [`OnlineRecognizer`]** for a service the person
//!   chose by name. No other engine falls back to one, and "automatic" never picks one.
//! - **The key is a [`SecretString`]**: it is never printed, serialized, put in a URL or logged,
//!   and it is scrubbed from any error text a service sends back.
//! - **HTTPS only**, a 120 s timeout and a capped response.
//! - **A bad answer is refused, not half-applied**: a malformed reply, a box that is not finite or
//!   lies far outside the image, too many words, or an answer the service cut short is an error
//!   for the whole page.
//!
//! The parsers ([`parse_cohere`], [`parse_google`]) are pure and hold no network code, so they
//! build everywhere; the transport is native only (the web build sends nothing).

pub use craft::ai_core::SecretString;
use serde_json::Value;

use crate::{Line, OcrError, Word};

/// The most bytes read from a service's answer.
pub const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

/// The most words one page's answer may hold (the same reading cap as Tesseract's).
pub const MAX_WORDS: usize = 50_000;

/// The most lines a Cohere answer may hold.
const MAX_LINES: usize = 20_000;

/// The longest line of text a Cohere answer may hold, in bytes.
const MAX_LINE_BYTES: usize = 4096;

/// The Cohere model asked to read the page: its vision model.
pub const COHERE_MODEL: &str = "command-a-vision-07-2025";

/// Cohere's scale for line boxes: `0` is the image's top or left edge, `1000` its bottom or right.
const COHERE_SCALE: f32 = 1000.0;

/// How far past the image a Cohere box may reach (in [`COHERE_SCALE`] units) before the answer is
/// refused: a model's estimate may overshoot an edge a little, never by much.
const COHERE_SLACK: f32 = 50.0;

/// The largest image Cohere reads at full detail; larger ones are reduced by the service anyway,
/// so they are reduced here first and sent smaller.
const COHERE_MAX_SIDES: (u32, u32) = (1536, 2048);

/// The largest PNG sent to Google Cloud Vision: its JSON request limit is 10 MB, and base64 makes
/// the image about a third larger.
const GOOGLE_MAX_PNG_BYTES: usize = 7 * 1024 * 1024;

/// An online text recognition service.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Service {
    /// Cohere's Command A Vision model, through the Chat API.
    Cohere,
    /// Google Cloud Vision's document text detection.
    GoogleVision,
}

impl Service {
    /// Every service, in the order lists show them.
    pub const ALL: [Service; 2] = [Service::Cohere, Service::GoogleVision];

    /// The name settings and tools use: `cohere`, `google-vision`.
    pub fn id(self) -> &'static str {
        match self {
            Service::Cohere => "cohere",
            Service::GoogleVision => "google-vision",
        }
    }

    /// The service `name` names (trimmed, case-insensitive), if any.
    pub fn parse(name: &str) -> Option<Service> {
        let name = name.trim();
        Service::ALL.into_iter().find(|s| s.id().eq_ignore_ascii_case(name))
    }

    /// The name shown to people.
    pub fn label(self) -> &'static str {
        match self {
            Service::Cohere => "Cohere Command A Vision",
            Service::GoogleVision => "Google Cloud Vision",
        }
    }

    /// The host the page images are sent to.
    pub fn host(self) -> &'static str {
        match self {
            Service::Cohere => "api.cohere.com",
            Service::GoogleVision => "vision.googleapis.com",
        }
    }

    /// The environment variable a key may come from.
    pub fn key_variable(self) -> &'static str {
        match self {
            Service::Cohere => "PDFCRAFT_COHERE_API_KEY",
            Service::GoogleVision => "PDFCRAFT_GOOGLE_VISION_API_KEY",
        }
    }

    /// Whether its words carry a confidence (Cohere's do not: they are unknown, never good).
    pub fn reports_confidence(self) -> bool {
        matches!(self, Service::GoogleVision)
    }

    /// The address requests go to.
    fn endpoint(self) -> &'static str {
        match self {
            Service::Cohere => "https://api.cohere.com/v2/chat",
            Service::GoogleVision => "https://vision.googleapis.com/v1/images:annotate",
        }
    }
}

/// The key `service` reads with from its environment variable ([`Service::key_variable`]), when
/// it is set and not blank.
pub fn key_from_environment(service: Service) -> Option<SecretString> {
    std::env::var(service.key_variable()).ok().map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()).map(SecretString::new)
}

/// Whether `key` could be an API key: printable ASCII without spaces, at most 512 bytes. Anything
/// else could not go in a header, so it is refused before a request is built.
pub fn plausible_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 512 && key.bytes().all(|b| b.is_ascii_graphic())
}

/// The instruction Cohere reads with the page.
fn cohere_prompt(languages: &[String]) -> String {
    let mut prompt = String::from(
        "Transcribe all the text in this image. Reply with JSON only, no other words, in exactly this form: \
         {\"lines\":[{\"text\":\"...\",\"box\":[x0,y0,x1,y1]}]}. \
         Give one entry per printed line, in reading order. box is that line's bounding box as integers from 0 to 1000, \
         where 0,0 is the top-left corner of the image and 1000,1000 its bottom-right corner. \
         Copy the text exactly as printed: do not correct, translate, summarize or describe it. \
         If the image has no text, reply {\"lines\":[]}.",
    );
    if !languages.is_empty() {
        prompt.push_str(" The text is written in: ");
        prompt.push_str(&languages.join(", "));
        prompt.push('.');
    }
    prompt
}

/// The language codes of `language` a service may be told (BCP-47 style: letters, digits and
/// `-`); anything else is left out, and the service detects the language itself.
fn language_hints(language: &str) -> Vec<String> {
    crate::languages::parse_set(language)
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') && c.bytes().next().is_some_and(|b| b.is_ascii_alphabetic()))
        .collect()
}

/// The words of a Cohere answer: `body` is the Chat API's JSON reply; the line boxes in it are
/// on Cohere's 0–1000 scale and are mapped onto a `width` x `height` image. Each line's words
/// share its box in proportion to their lengths, and carry no confidence.
///
/// # Errors
///
/// [`OcrError::Online`] for an answer that is not the Chat API's reply, was cut short, holds no
/// JSON of the asked form, has a line whose box is not finite, has no area or lies far outside the
/// image, or holds more than [`MAX_WORDS`] words.
pub fn parse_cohere(body: &[u8], width: u32, height: u32) -> Result<Vec<Line>, OcrError> {
    let bad = |why: &str| OcrError::Online(format!("Cohere's answer was refused: {why}"));
    let reply: Value = serde_json::from_slice(body).map_err(|_| bad("it is not JSON"))?;
    let finish = reply["finish_reason"].as_str().unwrap_or_default();
    if !finish.eq_ignore_ascii_case("COMPLETE") {
        return Err(match finish.to_ascii_uppercase().as_str() {
            "MAX_TOKENS" => bad("the page holds more text than one answer can return, so the reading is incomplete"),
            "" => bad("it does not say it is complete"),
            other => bad(&format!("it ended with {}", short(other))),
        });
    }
    let parts = reply["message"]["content"].as_array().ok_or_else(|| bad("it holds no message"))?;
    let text: String = parts.iter().filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect();
    let json = json_object_in(&text).ok_or_else(|| bad("it holds no JSON object"))?;
    let lines: Value = serde_json::from_str(json).map_err(|_| bad("its JSON does not parse"))?;
    let lines = lines["lines"].as_array().ok_or_else(|| bad("its JSON has no \"lines\" list"))?;
    if lines.len() > MAX_LINES {
        return Err(bad(&format!("it holds more than {MAX_LINES} lines")));
    }
    let (w, h) = (width as f32, height as f32);
    let mut out = Vec::new();
    let mut words = 0usize;
    for (n, line) in lines.iter().enumerate() {
        let n = n + 1;
        let text = line["text"].as_str().ok_or_else(|| bad(&format!("line {n} has no text")))?;
        if text.len() > MAX_LINE_BYTES {
            return Err(bad(&format!("line {n} is longer than {MAX_LINE_BYTES} bytes")));
        }
        let pieces: Vec<&str> = text.split_whitespace().collect();
        if pieces.is_empty() {
            continue;
        }
        let corners = line["box"].as_array().filter(|b| b.len() == 4).ok_or_else(|| bad(&format!("line {n} has no box of four numbers")))?;
        let mut b = [0f32; 4];
        for (slot, v) in b.iter_mut().zip(corners) {
            *slot = v.as_f64().filter(|v| v.is_finite()).ok_or_else(|| bad(&format!("line {n}'s box is not four numbers")))? as f32;
        }
        let range = -COHERE_SLACK..=COHERE_SCALE + COHERE_SLACK;
        if !b.iter().all(|v| range.contains(v)) {
            return Err(bad(&format!("line {n}'s box lies outside the image")));
        }
        let clamp = |v: f32| v.clamp(0.0, COHERE_SCALE);
        let (x0, x1) = (clamp(b[0].min(b[2])) / COHERE_SCALE * w, clamp(b[0].max(b[2])) / COHERE_SCALE * w);
        let (y0, y1) = (clamp(b[1].min(b[3])) / COHERE_SCALE * h, clamp(b[1].max(b[3])) / COHERE_SCALE * h);
        if x1 - x0 < 1.0 || y1 - y0 < 1.0 {
            return Err(bad(&format!("line {n}'s box has no area")));
        }
        words += pieces.len();
        if words > MAX_WORDS {
            return Err(bad(&format!("it holds more than {MAX_WORDS} words")));
        }
        out.push(Line { words: split_line(&pieces, [x0, y0, x1, y1], Service::Cohere.id()) });
    }
    Ok(out)
}

/// The words `pieces` of one line laid along `rect`, each as wide as its share of the line's
/// characters (one space between words counts as a character).
fn split_line(pieces: &[&str], rect: [f32; 4], source: &str) -> Vec<Word> {
    let lengths: Vec<usize> = pieces.iter().map(|p| p.chars().count()).collect();
    let total = lengths.iter().sum::<usize>() + pieces.len().saturating_sub(1);
    let per = (rect[2] - rect[0]) / total.max(1) as f32;
    let mut x = rect[0];
    pieces
        .iter()
        .zip(lengths)
        .map(|(piece, len)| {
            let right = (x + per * len as f32).min(rect[2]);
            let word = Word::new(*piece, [x, rect[1], right, rect[3]], source);
            x = right + per;
            word
        })
        .collect()
}

/// The first `{` to the last `}` of `text`: the JSON object a model wrote, without the fence or
/// words it may have put around it.
fn json_object_in(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    (start < end).then(|| &text[start..=end])
}

/// The words of a Google Cloud Vision answer: `body` is the `images:annotate` reply to one
/// image. Its boxes are in the pixels of the image sent, which was the page scaled by `scale`;
/// they are mapped back to the page. A word whose last symbol ends a line ends its [`Line`], and
/// so does the end of a paragraph. A line that ends in a hyphen keeps it.
///
/// # Errors
///
/// [`OcrError::Online`] for an answer that is not the reply asked for, an error the service
/// reports, a word without text or with a box that is not numbers, or more than [`MAX_WORDS`]
/// words.
pub fn parse_google(body: &[u8], scale: f32) -> Result<Vec<Line>, OcrError> {
    let bad = |why: &str| OcrError::Online(format!("Google Cloud Vision's answer was refused: {why}"));
    if !(scale.is_finite() && scale > 0.0) {
        return Err(bad("the image scale is not a positive number"));
    }
    let reply: Value = serde_json::from_slice(body).map_err(|_| bad("it is not JSON"))?;
    let response = reply["responses"].as_array().and_then(|r| r.first()).ok_or_else(|| bad("it holds no response"))?;
    if let Some(error) = response.get("error").filter(|e| !e.is_null()) {
        let message = error["message"].as_str().unwrap_or("no reason given");
        return Err(OcrError::Online(format!("Google Cloud Vision could not read the page: {}", short(message))));
    }
    let Some(annotation) = response.get("fullTextAnnotation").filter(|a| !a.is_null()) else {
        return Ok(Vec::new());
    };
    let list = |v: &Value, key: &str| -> Result<Vec<Value>, OcrError> {
        match v.get(key) {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(a)) => Ok(a.clone()),
            Some(_) => Err(bad(&format!("its {key} is not a list"))),
        }
    };
    let mut lines = Vec::new();
    let mut current = Vec::new();
    let mut count = 0usize;
    for page in list(annotation, "pages")? {
        for block in list(&page, "blocks")? {
            for paragraph in list(&block, "paragraphs")? {
                for word in list(&paragraph, "words")? {
                    let symbols = list(&word, "symbols")?;
                    let mut text = String::new();
                    for s in &symbols {
                        text.push_str(s["text"].as_str().ok_or_else(|| bad("a symbol has no text"))?);
                    }
                    let ends = symbols.last().map(|s| s["property"]["detectedBreak"]["type"].as_str().unwrap_or_default()).unwrap_or_default();
                    if ends == "HYPHEN" {
                        text.push('-');
                    }
                    if text.trim().is_empty() {
                        continue;
                    }
                    count += 1;
                    if count > MAX_WORDS {
                        return Err(bad(&format!("it holds more than {MAX_WORDS} words")));
                    }
                    let rect = google_rect(&word["boundingBox"], scale).ok_or_else(|| bad("a word's box is not numbers"))?;
                    let mut w = Word::new(text, rect, Service::GoogleVision.id());
                    if let Some(c) = word["confidence"].as_f64() {
                        w = w.with_confidence((c * 100.0) as f32);
                    }
                    current.push(w);
                    if matches!(ends, "EOL_SURE_SPACE" | "LINE_BREAK" | "HYPHEN") {
                        lines.push(Line { words: std::mem::take(&mut current) });
                    }
                }
                if !current.is_empty() {
                    lines.push(Line { words: std::mem::take(&mut current) });
                }
            }
        }
    }
    Ok(lines)
}

/// The rectangle around a Vision `BoundingPoly`'s vertices, in page pixels (`scale` undone). A
/// vertex coordinate of 0 may be left out, so a missing one reads as 0; one that is there but not
/// a number, or no vertices at all, is `None`.
fn google_rect(poly: &Value, scale: f32) -> Option<[f32; 4]> {
    let vertices = poly["vertices"].as_array().filter(|v| !v.is_empty())?;
    let mut r = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    for v in vertices {
        let coord = |key: &str| match v.get(key) {
            None | Some(Value::Null) => Some(0.0),
            Some(n) => n.as_f64().filter(|n| n.is_finite()).map(|n| n as f32),
        };
        let (x, y) = (coord("x")?.max(0.0) / scale, coord("y")?.max(0.0) / scale);
        r = [r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)];
    }
    r.iter().all(|v| v.is_finite()).then_some(r)
}

/// `text` cut to 300 characters, for an error message.
fn short(text: &str) -> String {
    let mut out: String = text.chars().take(300).collect();
    if out.len() < text.len() {
        out.push('…');
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
mod transport;
#[cfg(not(target_arch = "wasm32"))]
pub use transport::OnlineRecognizer;

#[cfg(test)]
mod tests;
