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
