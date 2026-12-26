use super::*;

fn decided(t: &LinkTrust, url: &str) -> (Option<String>, LinkDecision) {
    match t.check(url) {
        LinkCheck::Decided { host, decision, .. } => (host, decision),
        LinkCheck::Blocked(e) => panic!("{url} was blocked: {e}"),
    }
}

#[test]
fn by_default_every_address_asks() {
    let t = LinkTrust::default();
    assert_eq!(decided(&t, "https://example.org/a").1, LinkDecision::Ask);
    assert_eq!(decided(&t, "mailto:a@example.org"), (None, LinkDecision::Ask));
}

#[test]
fn a_site_answer_decides_only_while_the_mode_is_ask() {
    let mut t = LinkTrust::default();
    assert!(t.remember_site("Example.ORG", true));
    assert!(t.remember_site("evil.example", false));
    assert_eq!(decided(&t, "https://example.org/x").1, LinkDecision::Open);
    assert_eq!(decided(&t, "https://evil.example/").1, LinkDecision::Refuse);
    assert_eq!(decided(&t, "https://other.example/").1, LinkDecision::Ask);
    t.mode = WebLinkMode::Block;
    assert_eq!(decided(&t, "https://example.org/x").1, LinkDecision::Refuse, "block is the word for every site");
    t.mode = WebLinkMode::Allow;
    assert_eq!(decided(&t, "https://evil.example/").1, LinkDecision::Open);
    assert_eq!(decided(&t, "mailto:a@example.org").1, LinkDecision::Open, "the mode covers email too");
}

#[test]
fn an_answer_names_the_host_the_browser_connects_to() {
    let mut t = LinkTrust::default();
    t.remember_site("trusted.example", true);
    // Credentials and a backslash do not move the site.
    assert_eq!(decided(&t, "https://trusted.example@other.example/").1, LinkDecision::Ask);
    assert_eq!(decided(&t, "https://other.example\\@trusted.example/").1, LinkDecision::Ask);
    // A trailing dot names the same site, so it cannot slip past a Block.
    t.remember_site("bad.example.", false);
    assert_eq!(decided(&t, "https://bad.example./").1, LinkDecision::Refuse);
    assert_eq!(decided(&t, "https://bad.example/").1, LinkDecision::Refuse);
    // A subdomain is another site.
    assert_eq!(decided(&t, "https://www.trusted.example/").1, LinkDecision::Ask);
    // Case, a port and the scheme do not matter.
    assert_eq!(decided(&t, "HTTP://TRUSTED.example:8080/p").1, LinkDecision::Open);
    // An international name is kept in punycode, so a lookalike is its own site.
    assert!(t.remember_site("p\u{430}ypal.com", true));
    assert_eq!(t.sites().last().map(|s| s.host.as_str()), Some("xn--pypal-4ve.com"));
    assert_eq!(decided(&t, "https://paypal.com/").1, LinkDecision::Ask);
}

#[test]
fn an_address_the_link_check_refuses_stays_refused_whatever_the_answers() {
    let mut t = LinkTrust { mode: WebLinkMode::Allow, ..LinkTrust::default() };
    t.remember_site("example.org", true);
    for url in ["file:///C:/x.exe", "javascript:alert(1)", "https://exa\u{200B}mple.org/", "", "https:///x"] {
        assert!(matches!(t.check(url), LinkCheck::Blocked(_)), "{url:?}");
    }
}

#[test]
fn only_a_bare_host_can_be_remembered() {
    let mut t = LinkTrust::default();
    for bad in ["", "  ", "example.org/path", "user@example.org", "example.org:81", "two words", "a\u{0}b", "https://example.org", &"a".repeat(300)] {
        assert!(!t.remember_site(bad, true), "{bad:?}");
    }
    assert!(t.sites().is_empty());
    assert!(t.remember_site("[::1]", false));
    assert!(t.remember_site("192.168.0.1", true));
    assert_eq!(t.sites().len(), 2);
}

#[test]
fn a_new_answer_replaces_the_old_and_the_list_is_capped() {
    let mut t = LinkTrust::default();
    t.remember_site("a.example", true);
    t.remember_site("a.example", false);
    assert_eq!(t.sites(), [SiteAnswer { host: "a.example".into(), allow: false }]);
    for i in 0..MAX_SITES + 10 {
        t.remember_site(&format!("h{i}.example"), true);
    }
    assert_eq!(t.sites().len(), MAX_SITES);
    assert!(t.sites().iter().all(|s| s.host != "a.example"), "the oldest went first");
    assert!(t.forget_site("H265.example"));
    assert!(!t.forget_site("H265.example"));
    assert!(!t.forget_site("not a host"));
}

#[test]
fn the_text_form_round_trips_and_skips_what_it_cannot_read() {
    let mut t = LinkTrust { mode: WebLinkMode::Ask, ..LinkTrust::default() };
    t.remember_site("a.example", true);
    t.remember_site("b.example", false);
    let (back, skipped) = LinkTrust::from_text(&t.to_text());
    assert_eq!((back, skipped), (t, 0));
    let (t, skipped) = LinkTrust::from_text(
        "# note\nweb_links = block\nweb_links = sometimes\nweb_site = allow\nweb_site = maybe x.example\nweb_site = block y.example\nother = 1\n",
    );
    assert_eq!(t.mode, WebLinkMode::Block);
    assert_eq!(t.sites().len(), 1);
    assert_eq!(skipped, 4);
}

#[test]
fn reading_stops_at_the_size_cap_on_a_character_boundary() {
    let text = format!("web_site = allow a.example\n{}\nweb_site = allow late.example\n", "\u{e9}".repeat(MAX_TEXT_BYTES));
    let (t, _) = LinkTrust::from_text(&text);
    assert_eq!(t.sites().len(), 1);
}

#[test]
fn a_full_policy_of_the_longest_hosts_reads_back_whole() {
    let mut t = LinkTrust { mode: WebLinkMode::Ask, ..LinkTrust::default() };
    for i in 0..MAX_SITES {
        let host = format!("{i:03}{}.example", "a".repeat(MAX_SITE_HOST - 11));
        assert_eq!(host.len(), MAX_SITE_HOST);
        assert!(t.remember_site(&host, i % 2 == 0));
    }
    let text = t.to_text();
    assert!(text.len() <= MAX_TEXT_BYTES, "{} bytes", text.len());
    assert_eq!(LinkTrust::from_text(&text), (t, 0));
}

#[test]
fn a_line_the_cap_cuts_through_is_not_read_as_a_shorter_host() {
    let filler = "# x\n".repeat(MAX_TEXT_BYTES / 4 - 7);
    let text = format!("{filler}web_site = allow cut.example.org\n");
    assert!(filler.len() + 17 < MAX_TEXT_BYTES && text.len() > MAX_TEXT_BYTES, "the cap falls inside the host");
    let (t, _) = LinkTrust::from_text(&text);
    assert!(t.sites().is_empty(), "{:?}", t.sites());
}

#[test]
fn a_port_after_a_bracketed_host_is_not_a_host() {
    assert_eq!(site_key("[::1]").as_deref(), Some("[::1]"));
    assert_eq!(site_key("[::1]:8443"), None);
    assert!(!LinkTrust::default().remember_site("[::1]:8443", true));
}

#[test]
fn a_host_with_more_than_one_trailing_dot_is_no_site() {
    let mut t = LinkTrust::default();
    assert_eq!(site_key("example.org.."), None);
    assert!(!t.remember_site("example.org..", true));
    assert!(t.sites().is_empty());
    // One root dot is the same site, and the stored key survives forgetting and a text round trip.
    assert!(t.remember_site("example.org.", true));
    assert_eq!(t.sites().first().map(|s| s.host.as_str()), Some("example.org"));
    let (again, _) = LinkTrust::from_text(&t.to_text());
    assert_eq!(again.sites(), t.sites());
    assert!(t.forget_site("example.org."));
    assert!(t.sites().is_empty());
}
