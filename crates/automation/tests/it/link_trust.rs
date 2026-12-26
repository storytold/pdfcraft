//! Which addresses from a document open, ask or are refused: `link_trust` and `link_check`.

use pdfcraft_automation::{Automation, Content, ToolError};
use serde_json::{Value, json};

fn tool(a: &mut Automation, name: &str, args: Value) -> Value {
    match a.call(name, &args).unwrap().remove(0) {
        Content::Json(value) => value,
        other => panic!("expected JSON: {other:?}"),
    }
}

fn decision(a: &mut Automation, url: &str) -> Value {
    tool(a, "link_check", json!({ "url": url }))
}

#[test]
fn an_address_asks_until_the_user_answers_for_its_site() {
    let mut a = Automation::new();
    assert_eq!(decision(&mut a, "https://example.org/a")["decision"], "ask");
    let state = tool(&mut a, "link_trust", json!({ "allow": ["Example.org"], "block": ["bad.example"] }));
    assert_eq!(state["mode"], "ask");
    assert_eq!(state["sites"], json!([{ "host": "example.org", "answer": "allow" }, { "host": "bad.example", "answer": "block" }]));
    let ok = decision(&mut a, "https://example.org/a");
    assert_eq!((ok["decision"].as_str(), ok["host"].as_str()), (Some("open"), Some("example.org")));
    assert_eq!(decision(&mut a, "https://bad.example/")["decision"], "refuse");
    assert_eq!(decision(&mut a, "https://www.example.org/")["decision"], "ask", "a subdomain is another site");
    assert_eq!(decision(&mut a, "https://example.org@bad.example/")["decision"], "refuse", "credentials do not move the site");
    assert_eq!(tool(&mut a, "link_trust", json!({ "forget": ["bad.example", "never.example"] }))["forgotten"], 1);
    assert_eq!(decision(&mut a, "https://bad.example/")["decision"], "ask");
}

#[test]
fn the_mode_overrides_site_answers_and_never_lets_a_refused_address_through() {
    let mut a = Automation::new();
    tool(&mut a, "link_trust", json!({ "allow": ["example.org"] }));
    tool(&mut a, "link_trust", json!({ "mode": "block" }));
    assert_eq!(decision(&mut a, "https://example.org/")["decision"], "refuse");
    tool(&mut a, "link_trust", json!({ "mode": "allow" }));
    assert_eq!(decision(&mut a, "mailto:a@example.org")["decision"], "open");
    for url in ["file:///C:/Windows/system32/calc.exe", "javascript:alert(1)", "smb://host/share", "https://exam\u{202e}ple.org/"] {
        let out = decision(&mut a, url);
        assert_eq!(out["decision"], "refuse", "{url}");
        assert!(out["blocked"].is_string(), "{url}: says why");
    }
}

#[test]
fn bad_arguments_change_nothing() {
    let mut a = Automation::new();
    for args in [
        json!({ "mode": "sometimes" }),
        json!({ "allow": ["a.example", "https://b.example/path"] }),
        json!({ "block": [7] }),
        json!({ "allow": vec!["x.example"; 257] }),
    ] {
        assert!(matches!(a.call("link_trust", &args), Err(ToolError::InvalidArgs(_))), "{args}");
    }
    assert_eq!(tool(&mut a, "link_trust", json!({}))["sites"], json!([]), "a refused call left no answer behind");
    assert!(matches!(a.call("link_check", &json!({})), Err(ToolError::InvalidArgs(_))));
}
