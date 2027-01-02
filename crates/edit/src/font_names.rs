//! Finding and renaming the fonts a content stream we wrote selects.

use std::borrow::Cow;

use pdfcraft_cos::{Lexer, Object};

/// Whether `size Tf` comes next, which makes the name before it a font.
fn selects_font(lexer: &mut Lexer) -> bool {
    lexer.skip_ws();
    let size = lexer.token();
    let is_number = !size.is_empty() && size.iter().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+'));
    lexer.skip_ws();
    is_number && lexer.token() == b"Tf"
}

/// Call `found(start, end, name)` for every font `content` selects with `Tf`: `content[start..end]`
/// is the slash and the name as written, `name` what it means once its `#xx` escapes are read.
/// Names inside strings, hex strings and comments are skipped. The data of an inline image is
/// not, so `content` must hold none.
fn for_each_font(content: &[u8], mut found: impl FnMut(usize, usize, &[u8])) {
    let mut lexer = Lexer::new(content, 0);
    loop {
        lexer.skip_ws();
        let start = lexer.pos;
        let Some(&b) = content.get(start) else { return };
        let dictionary = b == b'<' && content.get(start.saturating_add(1)) == Some(&b'<');
        match b {
            b'/' => {
                if let Ok(Object::Name(name)) = lexer.object() {
                    let end = lexer.pos;
                    if selects_font(&mut lexer) {
                        found(start, end, &name);
                    }
                    lexer.pos = end;
                }
            }
            b'<' if dictionary => lexer.pos = start.saturating_add(2),
            // A string that doesn't parse is read as far as it goes.
            b'(' | b'<' => drop(lexer.object()),
            _ => drop(lexer.token()),
        }
        lexer.pos = lexer.pos.max(start.saturating_add(1));
    }
}

/// Whether `content` selects the font `name` (without its slash).
pub(crate) fn uses_font(content: &[u8], name: &[u8]) -> bool {
    let mut used = false;
    for_each_font(content, |_, _, selected| used |= selected == name);
    used
}

/// `content` with each font `from` (without its slash) of `renames` selected as `to`.
pub(crate) fn rename_fonts<'a>(content: &'a [u8], renames: &[(&[u8], &[u8])]) -> Cow<'a, [u8]> {
    let mut spans: Vec<(usize, usize, &[u8])> = Vec::new();
    for_each_font(content, |start, end, name| {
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
    fn a_font_is_found_however_its_operands_are_written() {
        assert_eq!(renamed("/PC#48elv 9 Tf"), "/PCHelv_1 9 Tf");
        assert_eq!(renamed("/PCHelv 9% size\nTf"), "/PCHelv_1 9% size\nTf");
        assert_eq!(renamed("/PCHelv% /PCHelv 1 Tf\n9 Tf"), "/PCHelv_1% /PCHelv 1 Tf\n9 Tf");
        assert!(uses_font(format!("/PCHelv{}9 Tf", " ".repeat(5000)).as_bytes(), b"PCHelv"));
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
