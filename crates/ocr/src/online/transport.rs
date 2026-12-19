//! Sending a page to a service and reading its answer (native builds only).

use std::time::Duration;

use base64::Engine as _;
use craft::ai_core::SecretString;
use craft::ai_core::secret::redact;
use serde_json::{Value, json};

use super::{
    COHERE_MAX_SIDES, COHERE_MODEL, GOOGLE_MAX_PNG_BYTES, MAX_RESPONSE_BYTES, Service, cohere_prompt, language_hints, parse_cohere, parse_google,
    short,
};
use crate::{Line, OcrError, OcrImage, RecognizeOptions, Recognizer};

/// How long one page may take, from connecting to the last byte of the answer.
const TIMEOUT: Duration = Duration::from_secs(120);

/// The most bytes of an error answer read for its message.
const MAX_ERROR_BYTES: u64 = 64 * 1024;

/// Reads pages with an online [`Service`], using the person's key. Building one sends nothing;
/// every [`Recognizer::recognize`] call sends that one page image to [`Service::host`].
pub struct OnlineRecognizer {
    service: Service,
    key: SecretString,
    endpoint: String,
    /// Off only for a test's loopback server.
    https_only: bool,
}

impl std::fmt::Debug for OnlineRecognizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnlineRecognizer").field("service", &self.service).field("key", &self.key).finish_non_exhaustive()
    }
}

impl OnlineRecognizer {
    /// A recogniser for `service` that authenticates with `key`.
    pub fn new(service: Service, key: SecretString) -> OnlineRecognizer {
        OnlineRecognizer { service, key, endpoint: service.endpoint().to_owned(), https_only: true }
    }

    /// A recogniser that sends to `endpoint` over plain HTTP: a test's loopback server.
    #[cfg(test)]
    pub(crate) fn at(service: Service, key: SecretString, endpoint: String) -> OnlineRecognizer {
        OnlineRecognizer { service, key, endpoint, https_only: false }
    }

    /// The service it reads with.
    pub fn service(&self) -> Service {
        self.service
    }

    fn agent(&self) -> ureq::Agent {
        ureq::Agent::config_builder()
            .https_only(self.https_only)
            .http_status_as_error(false)
            .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
            .timeout_global(Some(TIMEOUT))
            .build()
            .new_agent()
    }

    /// POST `body` as JSON with the service's key header; the answer's bytes on success.
    fn post(&self, body: &Value) -> Result<Vec<u8>, OcrError> {
        let label = self.service.label();
        let fail = |what: String| OcrError::Online(redact(&what, &[&self.key]));
        let body = serde_json::to_vec(body).map_err(|e| fail(format!("building the request for {label} failed: {e}")))?;
        let request = self.agent().post(&self.endpoint).header("Content-Type", "application/json");
        let request = match self.service {
            Service::Cohere => request.header("Authorization", format!("Bearer {}", self.key.expose())),
            Service::GoogleVision => request.header("x-goog-api-key", self.key.expose()),
        };
        let mut response = request.send(&body[..]).map_err(|e| fail(format!("{label} could not be reached: {e}")))?;
        let status = response.status();
        if status.is_success() {
            return response
                .body_mut()
                .with_config()
                .limit(MAX_RESPONSE_BYTES)
                .read_to_vec()
                .map_err(|e| fail(format!("reading {label}'s answer failed: {e}")));
        }
        let detail = response.body_mut().with_config().limit(MAX_ERROR_BYTES).read_to_vec().ok().map(|b| error_message(&b)).unwrap_or_default();
        let hint = match status.as_u16() {
            401 | 403 => " Check the API key.",
            429 => " The service is limiting requests; try again later.",
            _ => "",
        };
        Err(fail(format!(
            "{label} refused the page (HTTP {}): {}{hint}",
            status.as_u16(),
            if detail.is_empty() { "no reason given" } else { &detail }
        )))
    }

    fn read_cohere(&self, image: &OcrImage, options: &RecognizeOptions) -> Result<Vec<Line>, OcrError> {
        let (max_short, max_long) = COHERE_MAX_SIDES;
        let (short_side, long_side) = (image.width().min(image.height()), image.width().max(image.height()));
        let scale = (f64::from(max_long) / f64::from(long_side)).min(f64::from(max_short) / f64::from(short_side)).min(1.0);
        let png = if scale < 1.0 { encode_png(&crate::preprocess::resize_bilinear(image, scale)?)? } else { encode_png(image)? };
        let url = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&png));
        let body = json!({
            "model": COHERE_MODEL,
            "temperature": 0,
            "messages": [{ "role": "user", "content": [
                { "type": "text", "text": cohere_prompt(&language_hints(&options.language)) },
                { "type": "image_url", "image_url": { "url": url, "detail": "high" } },
            ]}],
        });
        // The boxes are on a 0–1000 scale of the whole image, so they map onto the page as sent.
        parse_cohere(&self.post(&body)?, image.width(), image.height())
    }

    fn read_google(&self, image: &OcrImage, options: &RecognizeOptions) -> Result<Vec<Line>, OcrError> {
        let mut scale = 1.0f64;
        let mut png = encode_png(image)?;
        for _ in 0..4 {
            if png.len() <= GOOGLE_MAX_PNG_BYTES {
                break;
            }
            scale *= (GOOGLE_MAX_PNG_BYTES as f64 / png.len() as f64).sqrt() * 0.9;
            png = encode_png(&crate::preprocess::resize_bilinear(image, scale)?)?;
        }
        if png.len() > GOOGLE_MAX_PNG_BYTES {
            return Err(OcrError::Online("the page image is too large to send to Google Cloud Vision".into()));
        }
        let mut request = json!({
            "image": { "content": base64::engine::general_purpose::STANDARD.encode(&png) },
            "features": [{ "type": "DOCUMENT_TEXT_DETECTION" }],
        });
        let hints = language_hints(&options.language);
        if !hints.is_empty() {
            request["imageContext"] = json!({ "languageHints": hints });
        }
        parse_google(&self.post(&json!({ "requests": [request] }))?, scale as f32)
    }
}

impl Recognizer for OnlineRecognizer {
    fn id(&self) -> &'static str {
        self.service.id()
    }

    fn available(&self) -> bool {
        super::plausible_key(self.key.expose())
    }

    fn languages(&self) -> Vec<(String, String)> {
        crate::tesseract::LANGUAGE_NAMES.iter().map(|(c, n)| ((*c).to_string(), (*n).to_string())).collect()
    }

    fn recognize(&self, image: &OcrImage, options: &RecognizeOptions) -> Result<Vec<Line>, OcrError> {
        if !self.available() {
            return Err(OcrError::Online(format!("no usable API key is set for {}", self.service.label())));
        }
        match self.service {
            Service::Cohere => self.read_cohere(image, options),
            Service::GoogleVision => self.read_google(image, options),
        }
    }
}

/// The message in a service's error answer: Cohere's `message`, or Google's `error.message`;
/// otherwise nothing (the status says enough).
fn error_message(body: &[u8]) -> String {
    let Ok(v) = serde_json::from_slice::<Value>(body) else { return String::new() };
    v["message"].as_str().or_else(|| v["error"]["message"].as_str()).map(short).unwrap_or_default()
}

/// Encode an RGBA raster as PNG.
fn encode_png(image: &OcrImage) -> Result<Vec<u8>, OcrError> {
    let img = craft_image_codecs::Image::from_u8(image.width(), image.height(), craft_image_codecs::ChannelLayout::Rgba, image.rgba().to_vec())
        .map_err(|e| OcrError::Online(format!("encoding the page image failed: {e}")))?;
    craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default())
        .map_err(|e| OcrError::Online(format!("encoding the page image failed: {e}")))
}
