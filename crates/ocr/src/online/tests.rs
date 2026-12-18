use serde_json::json;

use super::*;

fn texts(lines: &[Line]) -> Vec<String> {
    lines.iter().map(Line::text).collect()
}

fn google_word(text: &str, x: [i64; 2], y: [i64; 2], conf: f64, brk: Option<&str>) -> Value {
    let symbols: Vec<Value> = text
        .chars()
        .enumerate()
        .map(|(i, c)| {
            let mut s = json!({ "text": c.to_string() });
            if i + 1 == text.chars().count()
                && let Some(b) = brk
            {
                s["property"] = json!({ "detectedBreak": { "type": b } });
            }
            s
        })
        .collect();
    json!({
        "boundingBox": { "vertices": [{ "x": x[0], "y": y[0] }, { "x": x[1], "y": y[0] }, { "x": x[1], "y": y[1] }, { "x": x[0], "y": y[1] }] },
        "confidence": conf,
        "symbols": symbols,
    })
}

fn google_reply(paragraphs: Vec<Vec<Value>>) -> Vec<u8> {
    let paragraphs: Vec<Value> = paragraphs.into_iter().map(|words| json!({ "words": words })).collect();
    serde_json::to_vec(&json!({ "responses": [{ "fullTextAnnotation": { "pages": [{ "blocks": [{ "paragraphs": paragraphs }] }] } }] })).unwrap()
}

#[test]
fn google_words_break_into_lines_at_line_ends_and_paragraph_ends() {
    let body = google_reply(vec![
        vec![
            google_word("Hello", [10, 60], [10, 30], 0.98, Some("SPACE")),
            google_word("exam", [70, 120], [10, 30], 0.9, Some("HYPHEN")),
            google_word("ple", [10, 40], [40, 60], 0.5, Some("EOL_SURE_SPACE")),
            google_word("next", [10, 50], [70, 90], 0.9, None),
        ],
        vec![google_word("Para", [10, 50], [100, 120], 0.9, None)],
    ]);
    let lines = parse_google(&body, 1.0).unwrap();
    assert_eq!(texts(&lines), ["Hello exam-", "ple", "next", "Para"]);
    let ple = &lines[1].words[0];
    assert!(ple.confidence.is_some_and(|c| c < lines[0].words[0].confidence.unwrap()), "confidence keeps its order on the 0–100 scale");
    assert!(lines.iter().flat_map(|l| &l.words).all(|w| w.source == "google-vision"));
}

#[test]
fn google_boxes_map_back_to_the_page_from_a_reduced_image() {
    let body = google_reply(vec![vec![google_word("Word", [10, 50], [10, 30], 0.9, None)]]);
    let full = parse_google(&body, 1.0).unwrap()[0].words[0].rect;
    let half = parse_google(&body, 0.5).unwrap()[0].words[0].rect;
    assert!(half[2] - half[0] > full[2] - full[0] && half[3] - half[1] > full[3] - full[1], "an image sent at half size maps to a larger page box");
}

#[test]
fn a_google_vertex_without_a_coordinate_is_at_zero() {
    let body = serde_json::to_vec(&json!({ "responses": [{ "fullTextAnnotation": { "pages": [{ "blocks": [{ "paragraphs": [{ "words": [{
        "boundingBox": { "vertices": [{}, { "x": 40 }, { "x": 40, "y": 20 }, { "y": 20 }] },
        "symbols": [{ "text": "A" }],
    }] }] }] }] } }] }))
    .unwrap();
    let w = &parse_google(&body, 1.0).unwrap()[0].words[0];
    assert_eq!(w.rect[0], 0.0);
    assert!(w.confidence.is_none(), "no confidence given reads as unknown");
}

#[test]
fn google_errors_and_malformed_answers_are_refused_whole() {
    let error = serde_json::to_vec(&json!({ "responses": [{ "error": { "code": 3, "message": "Bad image data." } }] })).unwrap();
    assert!(parse_google(&error, 1.0).unwrap_err().to_string().contains("Bad image data."));
    let mut bad_vertex = google_reply(vec![vec![google_word("ok", [1, 9], [1, 9], 0.9, None)]]);
    bad_vertex = String::from_utf8(bad_vertex).unwrap().replace("\"x\":1", "\"x\":\"1\"").into_bytes();
    assert!(parse_google(&bad_vertex, 1.0).is_err(), "a coordinate that is not a number");
    for hostile in [&b"not json"[..], b"{}", b"{\"responses\":[]}", b"{\"responses\":[{\"fullTextAnnotation\":{\"pages\":7}}]}"] {
        assert!(parse_google(hostile, 1.0).is_err(), "{:?}", String::from_utf8_lossy(hostile));
    }
    let blank = serde_json::to_vec(&json!({ "responses": [{}] })).unwrap();
    assert!(parse_google(&blank, 1.0).unwrap().is_empty(), "a page without text reads as no words");
    for scale in [0.0, -1.0, f32::NAN] {
        assert!(parse_google(&blank, scale).is_err());
    }
}

#[test]
fn google_answers_past_the_word_cap_are_refused() {
    let words: Vec<Value> =
        (0..=MAX_WORDS).map(|_| json!({ "boundingBox": { "vertices": [{ "x": 1, "y": 1 }] }, "symbols": [{ "text": "a" }] })).collect();
    let body = google_reply(vec![words]);
    assert!(parse_google(&body, 1.0).unwrap_err().to_string().contains("more than"));
}

fn cohere_reply(text: &str, finish: &str) -> Vec<u8> {
    serde_json::to_vec(
        &json!({ "id": "x", "finish_reason": finish, "message": { "role": "assistant", "content": [{ "type": "text", "text": text }] } }),
    )
    .unwrap()
}

#[test]
fn cohere_lines_become_words_inside_their_line_box_in_reading_order() {
    let text = "```json\n{\"lines\":[{\"text\":\"Hi wide world\",\"box\":[100,100,900,150]},{\"text\":\"  \",\"box\":[0,0,1,1]},{\"text\":\"Two\",\"box\":[100,200,300,250]}]}\n```";
    let lines = parse_cohere(&cohere_reply(text, "COMPLETE"), 2000, 1000).unwrap();
    assert_eq!(texts(&lines), ["Hi wide world", "Two"], "a blank line is left out");
    let words = &lines[0].words;
    let (l, r) = (200.0, 1800.0);
    assert!(words.iter().all(|w| w.rect[0] >= l && w.rect[2] <= r && w.rect[1] >= 100.0 && w.rect[3] <= 150.0), "{words:?}");
    assert!(words.windows(2).all(|p| p[0].rect[2] <= p[1].rect[0]), "words run left to right without overlapping");
    assert!(words[2].rect[2] - words[2].rect[0] > words[0].rect[2] - words[0].rect[0], "a longer word gets a wider box");
    assert!(lines.iter().flat_map(|l| &l.words).all(|w| w.confidence.is_none() && w.source == "cohere"));
}

#[test]
fn a_cohere_box_given_backwards_or_just_past_an_edge_is_kept_inside_the_image() {
    let text = "{\"lines\":[{\"text\":\"Edge\",\"box\":[1020,150,800,100]}]}";
    let w = &parse_cohere(&cohere_reply(text, "complete"), 1000, 1000).unwrap()[0].words[0];
    assert!(w.rect[0] < w.rect[2] && w.rect[2] <= 1000.0, "{:?}", w.rect);
}

#[test]
fn cohere_answers_that_are_incomplete_or_malformed_are_refused_whole() {
    let good = "{\"lines\":[{\"text\":\"ok\",\"box\":[1,1,500,50]}]}";
    assert!(parse_cohere(&cohere_reply(good, "MAX_TOKENS"), 100, 100).unwrap_err().to_string().contains("incomplete"));
    assert!(parse_cohere(&cohere_reply(good, "ERROR"), 100, 100).is_err());
    for text in [
        "I can't read this image.",
        "{\"text\":\"no lines\"}",
        "{\"lines\":[{\"text\":\"ok\",\"box\":[1,1,500,50]},{\"text\":\"far\",\"box\":[1,1,5000,50]}]}",
        "{\"lines\":[{\"text\":\"flat\",\"box\":[10,10,500,10]}]}",
        "{\"lines\":[{\"text\":\"three\",\"box\":[10,10,500]}]}",
        "{\"lines\":[{\"text\":\"word\",\"box\":[\"10\",10,500,50]}]}",
        "{\"lines\":[{\"box\":[10,10,500,50]}]}",
    ] {
        assert!(parse_cohere(&cohere_reply(text, "COMPLETE"), 100, 100).is_err(), "{text}");
    }
    for hostile in [&b"not json"[..], b"{}", b"{\"finish_reason\":\"COMPLETE\"}", b"{\"finish_reason\":\"COMPLETE\",\"message\":{\"content\":\"x\"}}"]
    {
        assert!(parse_cohere(hostile, 100, 100).is_err(), "{:?}", String::from_utf8_lossy(hostile));
    }
}

#[test]
fn only_plain_language_codes_are_passed_to_a_service() {
    assert_eq!(language_hints("en+zh-hant"), ["en", "zh-hant"]);
    assert!(language_hints("chi_sim").is_empty(), "a Tesseract pack name is no language tag");
    assert!(language_hints("en;rm -rf").is_empty());
}

#[test]
fn a_key_is_plausible_only_as_one_printable_token() {
    assert!(plausible_key("abc-DEF_123"));
    for bad in ["", "two words", "line\nbreak", "ключ", &"k".repeat(513)] {
        assert!(!plausible_key(bad), "{bad:?}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod transport {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::net::TcpListener;

    use super::*;
    use crate::{OcrImage, RecognizeOptions, Recognizer};

    /// A one-request HTTP server on loopback: answers `status` with `body` and hands back the
    /// request it read (head, then body).
    fn serve_once(status: u16, body: Vec<u8>) -> (String, std::thread::JoinHandle<(String, Vec<u8>)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                head.push_str(&line);
            }
            let length = head
                .lines()
                .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                .unwrap_or(0);
            let mut request = vec![0; length];
            reader.read_exact(&mut request).unwrap();
            let mut stream = stream;
            write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
                .unwrap();
            stream.write_all(&body).unwrap();
            (head, request)
        });
        (format!("http://{addr}/"), handle)
    }

    fn page() -> OcrImage {
        OcrImage::new(40, 20, vec![255; 40 * 20 * 4]).unwrap()
    }

    #[test]
    fn cohere_gets_the_key_in_its_header_and_the_page_in_the_message() {
        let reply = cohere_reply("{\"lines\":[{\"text\":\"Hi there\",\"box\":[100,100,900,900]}]}", "COMPLETE");
        let (url, server) = serve_once(200, reply);
        let r = OnlineRecognizer::at(Service::Cohere, SecretString::new("sekret-key"), url);
        let options = RecognizeOptions { language: "de+en".into(), ..Default::default() };
        let lines = r.recognize(&page(), &options).unwrap();
        assert_eq!(texts(&lines), ["Hi there"]);
        let (head, body) = server.join().unwrap();
        assert!(head.to_ascii_lowercase().contains("authorization: bearer sekret-key"), "{head}");
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert!(!body.to_string().contains("sekret-key"), "the key goes in the header only");
        assert_eq!(body["model"], COHERE_MODEL);
        let content = &body["messages"][0]["content"];
        assert!(content[1]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,"));
        assert!(content[0]["text"].as_str().unwrap().contains("de, en"), "the languages asked for are named");
    }

    #[test]
    fn google_gets_the_key_in_its_header_and_the_page_as_content() {
        let reply = google_reply(vec![vec![google_word("Hi", [1, 10], [1, 10], 0.9, None)]]);
        let (url, server) = serve_once(200, reply);
        let r = OnlineRecognizer::at(Service::GoogleVision, SecretString::new("g-key"), url);
        assert_eq!(texts(&r.recognize(&page(), &RecognizeOptions::default()).unwrap()), ["Hi"]);
        let (head, body) = server.join().unwrap();
        assert!(head.to_ascii_lowercase().contains("x-goog-api-key: g-key"), "{head}");
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert!(!body.to_string().contains("g-key"));
        assert_eq!(body["requests"][0]["features"][0]["type"], "DOCUMENT_TEXT_DETECTION");
        assert_eq!(body["requests"][0]["imageContext"]["languageHints"], json!(["en"]));
    }

    #[test]
    fn a_refusal_names_the_status_and_never_shows_the_key() {
        let echo = serde_json::to_vec(&json!({ "message": "invalid api token: leaked-key" })).unwrap();
        let (url, server) = serve_once(401, echo);
        let r = OnlineRecognizer::at(Service::Cohere, SecretString::new("leaked-key"), url);
        let err = r.recognize(&page(), &RecognizeOptions::default()).unwrap_err().to_string();
        server.join().unwrap();
        assert!(err.contains("401") && err.contains("API key"), "{err}");
        assert!(!err.contains("leaked-key"), "{err}");
        assert!(!format!("{r:?}").contains("leaked-key"));
    }

    #[test]
    fn nothing_is_sent_without_a_usable_key() {
        let r = OnlineRecognizer::at(Service::Cohere, SecretString::new("has space"), "http://127.0.0.1:9/".into());
        assert!(!r.available());
        assert!(r.recognize(&page(), &RecognizeOptions::default()).unwrap_err().to_string().contains("no usable API key"));
    }
}
