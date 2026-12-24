// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Styled [`Run`]s to an `/RV` rich text string, the inverse of [`super::parse`] (ISO 32000-1
//! §12.7.3.4, Tables 223–225).

use std::fmt::Write as _;

use super::{Align, MAX_RICH_BYTES, Run, Stretch, Style};

/// Table 224 `xmlns`, the XFA namespace with its trailing slash as XFA writes it.
const BODY_NAMESPACES: &str = concat!("xmlns=\"http://www.w3.org/1999/xhtml\" ", "xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"");

/// The most blank paragraphs one call writes, so a hostile paragraph index can't allocate
/// without limit; half of what fits in [`MAX_RICH_BYTES`], leaving room for the text.
const MAX_BLANK_PARAGRAPHS: usize = MAX_RICH_BYTES / "<p></p>".len() / 2;

/// Write `runs` as an XHTML rich text string, a `/RV` value: one `<p>` per paragraph (a skipped
/// index is a blank `<p></p>`, no runs at all one blank `<p></p>`), one `<span style="…">` per
/// styled run, every set [`Style`] property as its Table 225 declaration. A paragraph whose runs
/// share one `text-align` carries it on the `<p>`. Only the PDF 1.5 markup is written, and the
/// `<body>` declares that level (`xfa:spec="2.0.2"`), as the free text annotations here do.
///
/// `parse(&to_xhtml(&runs), None)` gives `runs` back for any `runs` that [`super::parse`]
/// returned. Otherwise empty runs other than a last paragraph's are dropped, an off-scale weight
/// and non-finite numbers are left out, colours are quantised to `#rrggbb`, and family names lose
/// `,`, `;` and quotes. A carriage return is written as `&#xD;`; the characters XML forbids, even as
/// references, are left out.
#[must_use]
pub fn to_xhtml(runs: &[Run]) -> String {
    let mut out = format!("<?xml version=\"1.0\"?><body {BODY_NAMESPACES} xfa:contentType=\"text/html\" xfa:spec=\"2.0.2\">");
    let mut blanks_left = MAX_BLANK_PARAGRAPHS;
    let paras = paragraphs(runs);
    if paras.is_empty() {
        out.push_str("<p></p>");
    }
    for (gap, para) in paras {
        let blanks = gap.min(blanks_left);
        blanks_left = blanks_left.saturating_sub(blanks);
        for _ in 0..blanks {
            out.push_str("<p></p>");
        }
        write_paragraph(&mut out, &para);
    }
    out.push_str("</body>");
    out
}

/// The runs grouped into paragraphs, each with the number of blank
/// paragraphs before it. An empty run makes its paragraph exist.
fn paragraphs(runs: &[Run]) -> Vec<(usize, Vec<&Run>)> {
    let mut out: Vec<(usize, Vec<&Run>)> = Vec::new();
    let mut last = None;
    for run in runs {
        match (last, out.last_mut()) {
            (Some(p), Some((_, para))) if p == run.paragraph => para.push(run),
            (Some(p), _) => {
                let gap = run.paragraph.saturating_sub(p).saturating_sub(1);
                out.push((gap, vec![run]));
            }
            (None, _) => out.push((run.paragraph, vec![run])),
        }
        last = Some(run.paragraph);
    }
    out
}

fn write_paragraph(out: &mut String, all: &[&Run]) {
    let runs: Vec<&Run> = all.iter().copied().filter(|r| !r.text.is_empty()).collect();
    // A paragraph with no text still carries the style it was given.
    if let (true, Some(empty)) = (runs.is_empty(), all.first()) {
        let decls = declarations(&empty.style, true);
        out.push_str("<p");
        if !decls.is_empty() {
            out.push_str(" style=\"");
            escape(out, &decls, true);
            out.push('"');
        }
        out.push_str("></p>");
        return;
    }
    let shared = runs.first().and_then(|r| r.style.align).filter(|a| runs.iter().all(|r| r.style.align == Some(*a)));
    out.push_str("<p");
    if let Some(a) = shared {
        let _ = write!(out, " style=\"text-align:{}\"", align_name(a));
    }
    out.push('>');
    // A bare text node after another would merge with it on reading, so
    // only a run following markup may go bare.
    let mut prev_bare = false;
    for run in runs {
        let decls = declarations(&run.style, shared.is_none());
        if decls.is_empty() && !prev_bare {
            escape(out, &run.text, false);
            prev_bare = true;
            continue;
        }
        out.push_str("<span");
        if !decls.is_empty() {
            out.push_str(" style=\"");
            escape(out, &decls, true);
            out.push('"');
        }
        out.push('>');
        escape(out, &run.text, false);
        out.push_str("</span>");
        prev_bare = false;
    }
    out.push_str("</p>");
}

/// `style`'s Table 225 declarations, `; `-joined; `text-align` only when
/// `with_align`.
fn declarations(style: &Style, with_align: bool) -> String {
    let mut d: Vec<String> = Vec::new();
    if let Some(a) = style.align.filter(|_| with_align) {
        d.push(format!("text-align:{}", align_name(a)));
    }
    if let Some(v) = style.baseline_shift_pt.filter(|v| v.is_finite()) {
        d.push(format!("vertical-align:{v}pt"));
    }
    if let Some(v) = style.size_pt.filter(|v| v.is_finite()) {
        d.push(format!("font-size:{v}pt"));
    }
    if let Some(i) = style.italic {
        d.push(format!("font-style:{}", if i { "italic" } else { "normal" }));
    }
    if let Some(w) = style.weight.filter(|w| (100..=900).contains(w) && w % 100 == 0) {
        d.push(format!("font-weight:{w}"));
    }
    if let Some(f) = family_list(&style.family) {
        d.push(format!("font-family:{f}"));
    }
    if let Some(c) = style.color.and_then(hex_color) {
        d.push(format!("color:{c}"));
    }
    d.extend(decoration(style.underline, style.strikethrough));
    if let Some(s) = style.stretch {
        d.push(format!("font-stretch:{}", stretch_name(s)));
    }
    d.join("; ")
}

/// The `text-decoration` declarations for an underline/line-through pair.
/// `none` turns both off, so one "off" beside one "on" is `none` followed
/// by the "on" — read in order, the second overrides only its own flag.
fn decoration(underline: Option<bool>, strike: Option<bool>) -> Vec<String> {
    let td = |v: &str| format!("text-decoration:{v}");
    match (underline, strike) {
        (None, None) => vec![],
        (Some(true), None) => vec![td("underline")],
        (None, Some(true)) => vec![td("line-through")],
        (Some(true), Some(true)) => vec![td("underline line-through")],
        (Some(true), Some(false)) => vec![td("none"), td("underline")],
        (Some(false), Some(true)) => vec![td("none"), td("line-through")],
        (Some(false), _) | (_, Some(false)) => vec![td("none")],
    }
}

/// The family list as a CSS value, each name quoted; `None` when no name
/// survives sanitising.
fn family_list(family: &[String]) -> Option<String> {
    let names: Vec<String> = family
        .iter()
        .map(|f| {
            let kept: String = f.chars().filter(|c| !matches!(c, ',' | ';')).collect();
            kept.trim().trim_matches(['"', '\'']).trim().to_owned()
        })
        .filter(|f| !f.is_empty())
        .map(|f| {
            let q = if f.contains('\'') { '"' } else { '\'' };
            format!("{q}{f}{q}")
        })
        .collect();
    (!names.is_empty()).then(|| names.join(", "))
}

/// Table 225 `#rrggbb`, the components scaled back to 0..=255.
fn hex_color(c: [f64; 3]) -> Option<String> {
    if !c.iter().all(|v| v.is_finite()) {
        return None;
    }
    // The nearest byte, found without a float-to-integer cast.
    let byte = |v: f64| {
        let target = if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) * 255.0 };
        (0..=u8::MAX).find(|&b| f64::from(b) + 0.5 > target).unwrap_or(u8::MAX)
    };
    let [r, g, b] = c;
    Some(format!("#{:02X}{:02X}{:02X}", byte(r), byte(g), byte(b)))
}

fn align_name(a: Align) -> &'static str {
    match a {
        Align::Left => "left",
        Align::Center => "center",
        Align::Right => "right",
    }
}

fn stretch_name(s: Stretch) -> &'static str {
    match s {
        Stretch::UltraCondensed => "ultra-condensed",
        Stretch::ExtraCondensed => "extra-condensed",
        Stretch::Condensed => "condensed",
        Stretch::SemiCondensed => "semi-condensed",
        Stretch::Normal => "normal",
        Stretch::SemiExpanded => "semi-expanded",
        Stretch::Expanded => "expanded",
        Stretch::ExtraExpanded => "extra-expanded",
        Stretch::UltraExpanded => "ultra-expanded",
    }
}

/// Append `s` XML-escaped; `attr` also escapes `"` and the whitespace an
/// attribute-value normaliser would turn into spaces.
fn escape(out: &mut String, s: &str, attr: bool) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attr => out.push_str("&quot;"),
            '\t' | '\n' if attr => {
                let _ = write!(out, "&#x{:X};", u32::from(c));
            }
            '\t' | '\n' => out.push(c),
            '\r' => out.push_str("&#xD;"),
            // XML 1.0 forbids these even as references, so they are left out.
            '\u{0}'..='\u{1F}' | '\u{FFFE}' | '\u{FFFF}' => {}
            _ => out.push(c),
        }
    }
}
