//! Finding and renaming the resource names a content stream we wrote draws with.

use std::borrow::Cow;

fn rest(content: &[u8], from: usize) -> &[u8] {
    content.get(from..).unwrap_or_default()
}

/// Call `found(start, end)` for every name operand in `content`: `content[start..end]` is the
/// slash and the name. Names inside strings, hex strings and comments are not operands.
fn for_each_name(content: &[u8], mut found: impl FnMut(usize, usize)) {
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
                found(i, end);
                i = end;
            }
            _ => i = i.saturating_add(1),
        }
    }
}

/// Whether `content` has `name` (without its slash) as a name operand.
pub(crate) fn uses_name(content: &[u8], name: &[u8]) -> bool {
    let mut used = false;
    for_each_name(content, |start, end| used |= content.get(start.saturating_add(1)..end) == Some(name));
    used
}

/// `content` with each name operand `from` (without its slash) of `renames` spelled `to`.
pub(crate) fn rename_names<'a>(content: &'a [u8], renames: &[(&[u8], &[u8])]) -> Cow<'a, [u8]> {
    let mut spans: Vec<(usize, usize, &[u8])> = Vec::new();
    for_each_name(content, |start, end| {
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
        String::from_utf8_lossy(&rename_names(content.as_bytes(), &[(b"PCHelv", b"PCHelv_1")])).into_owned()
    }

    #[test]
    fn only_name_operands_are_renamed() {
        assert_eq!(renamed("BT /PCHelv 9 Tf ET"), "BT /PCHelv_1 9 Tf ET");
        assert_eq!(renamed("(a /PCHelv b) Tj /PCHelv 1 Tf"), "(a /PCHelv b) Tj /PCHelv_1 1 Tf");
        assert_eq!(renamed("(a \\) /PCHelv (b)) /PCHelv 1 Tf"), "(a \\) /PCHelv (b)) /PCHelv_1 1 Tf");
        assert_eq!(renamed("(x (/PCHelv) y) /PCHelv 1 Tf"), "(x (/PCHelv) y) /PCHelv_1 1 Tf");
        assert_eq!(renamed("% /PCHelv\n/PCHelv 1 Tf"), "% /PCHelv\n/PCHelv_1 1 Tf");
        assert_eq!(renamed("<2F50> /PCHelv 1 Tf"), "<2F50> /PCHelv_1 1 Tf");
        assert_eq!(renamed("/PCHelvetica 1 Tf"), "/PCHelvetica 1 Tf");
    }

    #[test]
    fn a_dictionary_is_not_a_hex_string() {
        assert_eq!(renamed("<< /K (a>b) >> BDC /PCHelv 1 Tf"), "<< /K (a>b) >> BDC /PCHelv_1 1 Tf");
        assert!(uses_name(b"<</Font /PCHelv>>", b"PCHelv"));
    }

    #[test]
    fn broken_content_does_not_panic_or_hang() {
        for content in ["(unterminated /PCHelv", "<2F50", "%", "(\\", "/", "<<", ""] {
            let _ = rename_names(content.as_bytes(), &[(b"PCHelv", b"x")]);
            let _ = uses_name(content.as_bytes(), b"PCHelv");
        }
    }
}
