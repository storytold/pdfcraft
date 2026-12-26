//! `link_trust` and `link_check`: the web-link mode and site answers that decide whether an
//! address from a document opens, is refused or asks (`pdfcraft_engine::link_trust`). The settings
//! last as long as this automation session.

use pdfcraft_engine::link_trust::{LinkCheck, LinkTrust, MAX_SITES, WebLinkMode};
use serde_json::{Value, json};

use crate::{Args, Automation, Result, ToolError};

fn bad(m: impl Into<String>) -> ToolError {
    ToolError::InvalidArgs(m.into())
}

fn hosts<'a>(a: &'a Args, key: &str) -> Result<Vec<&'a str>> {
    if a.get(key).is_none() {
        return Ok(Vec::new());
    }
    let list = a.strs(key)?;
    if list.len() > MAX_SITES {
        return Err(bad(format!("{key} takes at most {MAX_SITES} hosts")));
    }
    Ok(list)
}

fn state(trust: &LinkTrust) -> Value {
    let sites: Vec<Value> = trust.sites().iter().map(|s| json!({ "host": s.host, "answer": if s.allow { "allow" } else { "block" } })).collect();
    json!({ "mode": trust.mode.name(), "sites": sites })
}

impl Automation {
    /// Read the settings, or change them: `mode`, then `forget`, `allow` and `block` hosts. Every
    /// host is checked before any change is made.
    pub(crate) fn link_trust(&mut self, a: &Args) -> Result<Value> {
        let mode = match a.opt_str("mode")? {
            None => None,
            Some(m) => Some(WebLinkMode::parse(m).ok_or_else(|| bad("mode must be ask, allow or block"))?),
        };
        let (forget, allow, block) = (hosts(a, "forget")?, hosts(a, "allow")?, hosts(a, "block")?);
        for host in forget.iter().chain(&allow).chain(&block) {
            if pdfcraft_engine::link_trust::site_key(host).is_none() {
                return Err(bad(format!("{host:?} is not a host name (no scheme, path, port, spaces or credentials)")));
            }
        }
        let trust = &mut self.link_trust;
        if let Some(mode) = mode {
            trust.mode = mode;
        }
        let forgotten = forget.iter().filter(|h| trust.forget_site(h)).count();
        for h in &allow {
            trust.remember_site(h, true);
        }
        for h in &block {
            trust.remember_site(h, false);
        }
        let mut out = state(trust);
        out["forgotten"] = json!(forgotten);
        Ok(out)
    }

    /// What a document's address does under the current settings, without opening anything.
    pub(crate) fn link_check(&self, a: &Args) -> Result<Value> {
        Ok(match self.link_trust.check(a.str("url")?) {
            LinkCheck::Blocked(e) => json!({ "decision": "refuse", "blocked": e.to_string() }),
            LinkCheck::Decided { url, host, decision } => {
                json!({ "decision": decision.name(), "url": url, "host": host })
            }
        })
    }
}
