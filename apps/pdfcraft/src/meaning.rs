//! Search by meaning: passage and query vectors, and a short answer from the best passages,
//! from models on this computer, served by Ollama.
//!
//! Only loopback is ever contacted, so no document text leaves the machine. Nothing starts or
//! downloads a model; without Ollama the Search panel says so. Setup: docs/search-by-meaning.md.

use std::sync::LazyLock;
use std::time::Duration;

const ENDPOINT: &str = "http://127.0.0.1:11434/api/embed";
const MODEL: &str = "embeddinggemma";
const CHAT_ENDPOINT: &str = "http://127.0.0.1:11434/api/chat";
const EXPLAIN_MODEL: &str = "gemma4:e4b";
/// Longest answer shown (chars): the Search panel has room for a few sentences.
const MAX_ANSWER: usize = 600;
/// Longer passages are cut here (the model reads about 2k tokens).
const MAX_CHARS: usize = 2000;

/// Persistent loopback HTTP agents so TCP keep-alive connections are reused across batches and searches.
static EMBED_AGENT: LazyLock<ureq::Agent> =
    LazyLock::new(|| ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(120))).build().new_agent());
static CHAT_AGENT: LazyLock<ureq::Agent> =
    LazyLock::new(|| ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(180))).build().new_agent());

/// Cut `text` to at most `max_chars` characters, preferring a word boundary so truncated text reads cleanly.
fn truncate_words(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_none() {
        return head;
    }
    let cut = match head.rfind(char::is_whitespace) {
        Some(at) if at > head.len() / 2 => head[..at].trim_end(),
        _ => head.trim_end(),
    };
    format!("{cut}…")
}

pub fn embed(texts: &[String], query: bool) -> Result<Vec<Vec<f32>>, String> {
    // The model is trained with these task prefixes.
    let prefix = if query { "task: search result | query: " } else { "title: none | text: " };
    let input: Vec<String> = texts.iter().map(|t| format!("{prefix}{}", t.chars().take(MAX_CHARS).collect::<String>())).collect();
    // Keep the model loaded between searches: loading it again can take most of a minute.
    let body = serde_json::json!({ "model": MODEL, "input": input, "keep_alive": "30m" }).to_string();
    let mut response = EMBED_AGENT
        .post(ENDPOINT)
        .header("Content-Type", "application/json")
        .config()
        .http_status_as_error(false)
        .build()
        .send(body)
        .map_err(|_| "Can't reach Ollama on this computer. Start it, then search again.".to_string())?;
    let status = response.status().as_u16();
    if status == 404 {
        return Err(format!("The search model isn't installed. Run: ollama pull {MODEL}"));
    }
    if !(200..300).contains(&status) {
        return Err(format!("The search failed (Ollama status {status}). Try again."));
    }
    let body = response.body_mut().with_config().limit(256 << 20).read_to_string().map_err(|e| format!("unreadable answer ({e})"))?;
    parse(&body, texts.len())
}

/// A sentence or two answering `query` from `passages` (where each is from, its text), citing them.
pub fn explain(query: &str, passages: &[(String, String)]) -> Result<String, String> {
    let context: String = passages.iter().map(|(from, t)| format!("[{from}]\n{}\n\n", t.chars().take(MAX_CHARS).collect::<String>())).collect();
    let body = serde_json::json!({
        "model": EXPLAIN_MODEL,
        "stream": false,
        "think": false,
        "keep_alive": "30m",
        "options": { "temperature": 0.2, "num_ctx": 8192 },
        "messages": [
            { "role": "system", "content": "You answer questions about a PDF using only the excerpts given. \
                Reply in one or two short plain sentences, in the language of the question, and cite where it says so as in the brackets, like (page 3) or (lease.pdf, page 3). \
                If the excerpts don't answer it, say the document doesn't say." },
            { "role": "user", "content": format!("Excerpts:\n\n{context}Question: {query}") },
        ],
    })
    .to_string();
    let mut response = CHAT_AGENT
        .post(CHAT_ENDPOINT)
        .header("Content-Type", "application/json")
        .config()
        .http_status_as_error(false)
        .build()
        .send(body)
        .map_err(|_| "Can't reach Ollama on this computer. Start it to get written answers.".to_string())?;
    let status = response.status().as_u16();
    if status == 404 {
        return Err(format!("The answer model isn't installed. Run: ollama pull {EXPLAIN_MODEL}"));
    }
    if !(200..300).contains(&status) {
        return Err(format!("The answer failed (Ollama status {status}). Try again."));
    }
    let body = response.body_mut().with_config().limit(1 << 20).read_to_string().map_err(|e| format!("unreadable answer ({e})"))?;
    parse_answer(&body)
}

fn parse_answer(body: &str) -> Result<String, String> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|e| format!("unreadable answer ({e})"))?;
    let raw = v["message"]["content"].as_str().ok_or("No answer came back. Try again.")?;
    let clean: String = raw.chars().filter(|c| !c.is_control() || *c == '\n').collect();
    let text = clean.trim();
    if text.is_empty() {
        return Err("No answer came back. Try again.".into());
    }
    Ok(truncate_words(text, MAX_ANSWER))
}

fn parse(body: &str, expected: usize) -> Result<Vec<Vec<f32>>, String> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|e| format!("unreadable answer ({e})"))?;
    let rows = v["embeddings"].as_array().ok_or("the search model gave no answer")?;
    if rows.len() != expected {
        return Err("the search model gave the wrong number of answers".into());
    }
    rows.iter()
        .map(|r| {
            let r = r.as_array().ok_or("unreadable answer")?;
            r.iter().map(|x| x.as_f64().map(|x| x as f32).ok_or_else(|| "unreadable answer".to_string())).collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_checked() {
        assert_eq!(parse(r#"{"embeddings":[[1,0.5],[0,-1]]}"#, 2).unwrap(), vec![vec![1.0, 0.5], vec![0.0, -1.0]]);
        assert!(parse(r#"{"embeddings":[[1]]}"#, 2).is_err());
        assert!(parse(r#"{"embeddings":[["x"]]}"#, 1).is_err());
        assert!(parse(r#"{"error":"model not found"}"#, 1).is_err());
        assert!(parse("<html>", 1).is_err());
    }

    #[test]
    fn explanations_are_checked_and_capped() {
        assert_eq!(parse_answer(r#"{"message":{"content":"  Only with consent (page 1). "}}"#).unwrap(), "Only with consent (page 1).");
        assert!(parse_answer(r#"{"message":{"content":"   "}}"#).is_err());
        assert!(parse_answer(r#"{"error":"model not found"}"#).is_err());
        let long = format!(r#"{{"message":{{"content":"{}"}}}}"#, "a".repeat(5000));
        assert_eq!(parse_answer(&long).unwrap().chars().count(), MAX_ANSWER + 1);
        // Stripped control characters must not trigger a truncation ellipsis when the visible text fits.
        let crlf = format!(r#"{{"message":{{"content":"{}\r\n{}"}}}}"#, "a".repeat(MAX_ANSWER - 10), "b".repeat(9));
        let parsed = parse_answer(&crlf).unwrap();
        assert!(!parsed.ends_with('…') && parsed.chars().count() == MAX_ANSWER);
        // Control-only content is rejected as empty.
        assert!(parse_answer(r#"{"message":{"content":"\u0000\u0007"}}"#).is_err());
        // Word-boundary truncation avoids cutting mid-word when spaces exist.
        let words = format!("{{\"message\":{{\"content\":\"{} trailingword\"}}}}", "word ".repeat(MAX_ANSWER / 5));
        let parsed = parse_answer(&words).unwrap();
        assert!(parsed.ends_with("word…"), "expected clean word boundary: {parsed:?}");
    }
}
