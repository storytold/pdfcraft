//! Whether an address a document asks to open opens, is refused, or waits for the user: the
//! web-link mode and the sites the user answered for (Acrobat's Trust Manager, Internet Access).
//! This is policy only; the confirmation dialog and where the answers are kept belong to the app.
//!
//! An address is first judged by [`crate::links::document_url`]; only one that passes reaches the
//! mode and the site list, so a site answer can never let through an address that check refuses.
//! A site is the host the browser will connect to ([`crate::links::display_host`]), matched
//! exactly: an answer for `example.org` does not cover `www.example.org`.

use crate::links::{BlockedLink, display_host, document_url};

/// The most remembered sites; the oldest is dropped past it.
pub const MAX_SITES: usize = 256;

/// The longest host a site answer may name (DNS: 253 characters).
pub const MAX_SITE_HOST: usize = 253;

/// The most text [`LinkTrust::from_text`] reads: room for [`MAX_SITES`] answers of the longest host
/// (`web_site = allow `, the host, a newline) and the mode line.
pub const MAX_TEXT_BYTES: usize = MAX_SITES * (MAX_SITE_HOST + 18) + 64;

/// What a link does before any site answer is looked at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WebLinkMode {
    /// Ask, unless the site has an answer.
    #[default]
    Ask,
    /// Open every address without asking.
    Allow,
    /// Refuse every address without asking.
    Block,
}

impl WebLinkMode {
    pub const ALL: [Self; 3] = [Self::Ask, Self::Allow, Self::Block];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Allow => "allow",
            Self::Block => "block",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.name() == name.trim())
    }
}

/// What to do with one address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkDecision {
    Open,
    Refuse,
    Ask,
}

impl LinkDecision {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Refuse => "refuse",
            Self::Ask => "ask",
        }
    }
}

/// The user's answer for one site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteAnswer {
    /// The host as the browser connects to it: lowercase, international names in punycode.
    pub host: String,
    pub allow: bool,
}

/// The verdict on an address from a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkCheck {
    /// [`document_url`] refuses the address; no answer can change that.
    Blocked(BlockedLink),
    Decided {
        /// The address as it will be opened ([`document_url`]'s result).
        url: String,
        /// The site, for a web address; an email address has none.
        host: Option<String>,
        decision: LinkDecision,
    },
}

/// The web-link mode and the remembered site answers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkTrust {
    pub mode: WebLinkMode,
    sites: Vec<SiteAnswer>,
}

/// The host of a site answer in the form the browser connects to, or `None` for text that is not
/// a bare host (a path, port, credentials, spaces, an address that browsers reject).
pub fn site_key(host: &str) -> Option<String> {
    let host = host.trim();
    let bracketed = host.starts_with('[');
    let bad = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\' | '?' | '#' | '@') || (!bracketed && c == ':');
    // A bracketed host ends at its bracket: a port after it is no part of a host.
    if host.is_empty() || host.len() > MAX_SITE_HOST || host.chars().any(bad) || (bracketed && !host.ends_with(']')) {
        return None;
    }
    let shown = display_host(&format!("https://{host}/"))?;
    let ascii = without_root_dot(&shown.ascii);
    // One root dot is the same site; a second is no host, and would not survive being read again.
    (!ascii.is_empty() && ascii.len() <= MAX_SITE_HOST && !ascii.ends_with('.')).then(|| ascii.to_string())
}

/// `example.org.` and `example.org` are the same site; the browser connects to both alike.
fn without_root_dot(host: &str) -> &str {
    host.strip_suffix('.').unwrap_or(host)
}

impl LinkTrust {
    pub fn sites(&self) -> &[SiteAnswer] {
        &self.sites
    }

    /// Remember `allow` for `host`, replacing an earlier answer. `false` when `host` is not a
    /// host ([`site_key`]).
    pub fn remember_site(&mut self, host: &str, allow: bool) -> bool {
        let Some(host) = site_key(host) else { return false };
        self.sites.retain(|s| s.host != host);
        if self.sites.len() >= MAX_SITES {
            self.sites.remove(0);
        }
        self.sites.push(SiteAnswer { host, allow });
        true
    }

    /// Forget the answer for `host`; whether there was one.
    pub fn forget_site(&mut self, host: &str) -> bool {
        let Some(host) = site_key(host) else { return false };
        let before = self.sites.len();
        self.sites.retain(|s| s.host != host);
        self.sites.len() != before
    }

    /// What a link to `host` (as [`site_key`] writes it) does. A site answer counts only while the
    /// mode is [`WebLinkMode::Ask`]: Allow and Block are the user's word for every site.
    pub fn decision_for_host(&self, host: &str) -> LinkDecision {
        match self.mode {
            WebLinkMode::Allow | WebLinkMode::Block => self.mode_decision(),
            WebLinkMode::Ask => match self.sites.iter().find(|s| s.host == host) {
                Some(s) if s.allow => LinkDecision::Open,
                Some(_) => LinkDecision::Refuse,
                None => LinkDecision::Ask,
            },
        }
    }

    /// What the mode alone decides: for an address with no site, or a mode that overrides sites.
    fn mode_decision(&self) -> LinkDecision {
        match self.mode {
            WebLinkMode::Allow => LinkDecision::Open,
            WebLinkMode::Block => LinkDecision::Refuse,
            WebLinkMode::Ask => LinkDecision::Ask,
        }
    }

    /// Judge an address that came from a document (a link, a button's URI action, a script's
    /// `app.launchURL`). An email address has no site, so only the mode applies to it.
    pub fn check(&self, raw: &str) -> LinkCheck {
        let url = match document_url(raw) {
            Ok(url) => url,
            Err(e) => return LinkCheck::Blocked(e),
        };
        let host = display_host(&url).map(|h| without_root_dot(&h.ascii).to_string());
        let decision = match &host {
            Some(h) => self.decision_for_host(h),
            None => self.mode_decision(),
        };
        LinkCheck::Decided { url, host, decision }
    }

    /// The settings as text: `web_links = <mode>` then one `web_site = allow|block <host>` per
    /// answer, oldest first.
    pub fn to_text(&self) -> String {
        let mut out = format!("web_links = {}\n", self.mode.name());
        for s in &self.sites {
            out.push_str(&format!("web_site = {} {}\n", if s.allow { "allow" } else { "block" }, s.host));
        }
        out
    }

    /// Read [`Self::to_text`]'s form. Lines it does not understand are skipped and counted; reading
    /// stops at [`MAX_TEXT_BYTES`], and a line it cuts through is not read.
    pub fn from_text(text: &str) -> (Self, usize) {
        let mut trust = Self::default();
        let mut skipped = 0;
        let end = (0..=text.len().min(MAX_TEXT_BYTES)).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
        let mut read = text.get(..end).unwrap_or_default();
        if end < text.len() && !text.get(end..).is_some_and(|rest| rest.starts_with('\n') || rest.starts_with("\r\n")) {
            read = read.rfind('\n').and_then(|i| read.get(..=i)).unwrap_or_default();
        }
        for line in read.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let ok = line.split_once('=').is_some_and(|(key, value)| match key.trim() {
                "web_links" => WebLinkMode::parse(value).map(|m| trust.mode = m).is_some(),
                "web_site" => match value.trim().split_once(char::is_whitespace) {
                    Some(("allow", host)) => trust.remember_site(host, true),
                    Some(("block", host)) => trust.remember_site(host, false),
                    _ => false,
                },
                _ => false,
            });
            if !ok {
                skipped += 1;
            }
        }
        (trust, skipped)
    }
}

#[cfg(test)]
mod tests;
