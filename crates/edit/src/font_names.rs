//! Finding and renaming the fonts a content stream we wrote selects.

use std::borrow::Cow;

fn rest(content: &[u8], from: usize) -> &[u8] {
    content.get(from..).unwrap_or_default()
}

/// Whether what follows a name is `size Tf`, which makes the name a font. Only the next 400 bytes
/// are read (the longest size a formatter writes fits), so content with many names scans quickly.
fn selects_font(after: &[u8]) -> bool {
    let after = after.get(..400).unwrap_or(after);
    let mut tokens = after.split(|b| b.is_ascii_whitespace() || *b == 0).filter(|t| !t.is_empty());
    let size = tokens.next().is_some_and(|t| t.iter().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+')));
    let ends = |b: u8| matches!(b, b'(' | b'<' | b'[' | b'/' | b'%');
    size && tokens.next().and_then(|t| t.strip_prefix(b"Tf")).is_some_and(|t| t.first().is_none_or(|&b| ends(b)))
}

/// Call `found(start, end)` for every font `content` selects with `Tf`: `content[start..end]` is
/// the slash and the name. Names inside strings, hex strings and comments are skipped. The data
/// of an inline image is not, so `content` must hold none.
fn for_each_font(content: &[u8], mut found: impl FnMut(usize, usize)) {
    let is_delimiter = |b: u8| b.is_ascii_whitespace() || matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%' | 0);
    let mut i = 0;
    while let Some(&b) = content.get(i) {
        match b {
            b'%' => i = rest(content, i).iter().position(|&c| c == b'\n' || c == b'\r').map_or(content.len(), |n| i.saturating_add(n)),
            b'(' => {
                let mut depth = 0usize;
                while let Some(&c) = content.get(i) {
                    i = i.saturating_add(1);
                    match c {
                        b'\\' => i = i.saturating_add(1),
                        b'(' => depth = depth.saturating_add(1),
                        b')' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
            b'<' if content.get(i.saturating_add(1)) == Some(&b'<') => i = i.saturating_add(2),
            b'<' if content.get(i.saturating_add(1)) != Some(&b'<') => {
                i = rest(content, i).iter().position(|&c| c == b'>').map_or(content.len(), |n| i.saturating_add(n).saturating_add(1));
            }
            b'/' => {
                let end = rest(content, i.saturating_add(1))
                    .iter()
                    .position(|&c| is_delimiter(c))
                    .map_or(content.len(), |n| i.saturating_add(1).saturating_add(n));
                if selects_font(rest(content, end)) {
                    found(i, end);
                }
                i = end;
            }
            _ => i = i.saturating_add(1),
        }
    }
}

/// Whether `content` selects the font `name` (without its slash).
pub(crate) fn uses_font(content: &[u8], name: &[u8]) -> bool {
    let mut used = false;
    for_each_font(content, |start, end| used |= content.get(start.saturating_add(1)..end) == Some(name));
    used
}

/// `content` with each font `from` (without its slash) of `renames` selected as `to`.
pub(crate) fn rename_fonts<'a>(content: &'a [u8], renames: &[(&[u8], &[u8])]) -> Cow<'a, [u8]> {
    let mut spans: Vec<(usize, usize, &[u8])> = Vec::new();
    for_each_font(content, |start, end| {
        let name = content.get(start.saturating_add(1)..end).unwrap_or_default();
        if let Some((_, to)) = renames.iter().find(|(from, _)| *from == name) {
            spans.push((start, end, to));
        }
    });
    if spans.is_empty() {
        return Cow::Borrowed(content);
    }
    let mut out = Vec::with_capacity(content.len().saturating_add(spans.len().saturating_mul(4)));
    let mut at = 0;
    for (start, end, to) in spans {
        out.extend_from_slice(content.get(at..start).unwrap_or_default());
        out.push(b'/');
        out.extend_from_slice(to);
        at = end;
    }
    out.extend_from_slice(content.get(at..).unwrap_or_default());
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn renamed(content: &str) -> String {
        String::from_utf8_lossy(&rename_fonts(content.as_bytes(), &[(b"PCHelv", b"PCHelv_1")])).into_owned()
    }

    #[test]
    fn only_selected_fonts_are_renamed() {
        assert_eq!(renamed("BT /PCHelv 9 Tf ET"), "BT /PCHelv_1 9 Tf ET");
        assert_eq!(renamed("(a /PCHelv b) Tj /PCHelv 1 Tf"), "(a /PCHelv b) Tj /PCHelv_1 1 Tf");
        assert_eq!(renamed("(a \\) /PCHelv (b)) /PCHelv 1 Tf"), "(a \\) /PCHelv (b)) /PCHelv_1 1 Tf");
        assert_eq!(renamed("(x (/PCHelv) y) /PCHelv 1 Tf"), "(x (/PCHelv) y) /PCHelv_1 1 Tf");
        assert_eq!(renamed("% /PCHelv\n/PCHelv 1 Tf"), "% /PCHelv\n/PCHelv_1 1 Tf");
        assert_eq!(renamed("<2F50> /PCHelv 1 Tf"), "<2F50> /PCHelv_1 1 Tf");
        assert_eq!(renamed("/PCHelvetica 1 Tf"), "/PCHelvetica 1 Tf");
        assert_eq!(renamed("/PCHelv -9.5 Tf(a) Tj"), "/PCHelv_1 -9.5 Tf(a) Tj");
    }

    #[test]
    fn a_font_with_a_huge_size_is_found() {
        assert!(uses_font(format!("/PCHelv {:.4} Tf", f64::MAX).as_bytes(), b"PCHelv"));
    }

    #[test]
    fn a_name_from_another_resource_list_is_kept() {
        for content in ["q /PCHelv Do Q", "/PCHelv gs 9 Tf", "/PCHelv 9 Tfx", "/Span /PCHelv BDC", "/PCHelv", "/PCHelv 9"] {
            assert_eq!(renamed(content), content);
            assert!(!uses_font(content.as_bytes(), b"PCHelv"), "{content}");
        }
    }

    #[test]
    fn a_dictionary_is_not_a_hex_string() {
        assert_eq!(renamed("<< /K (a>b) >> BDC /PCHelv 1 Tf"), "<< /K (a>b) >> BDC /PCHelv_1 1 Tf");
        assert!(uses_font(b"<</K 1>> BDC /PCHelv 1 Tf", b"PCHelv"));
    }

    #[test]
    fn broken_content_does_not_panic_or_hang() {
        for content in ["(unterminated /PCHelv", "<2F50", "%", "(\\", "/", "<<", ""] {
            let _ = rename_fonts(content.as_bytes(), &[(b"PCHelv", b"x")]);
            let _ = uses_font(content.as_bytes(), b"PCHelv");
        }
    }
}
