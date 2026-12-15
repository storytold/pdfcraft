//! The header and footer settings `doc_header_footer` and `doc_print`'s `header_footer` take.

use pdfcraft_engine::HeaderFooter;
use serde_json::Value;

use crate::comments;
use crate::error::{Result, ToolError};
use crate::json::Args;

/// The six text boxes, in [`HeaderFooter::text`]'s order.
const BOXES: [&str; 6] = ["header_left", "header_center", "header_right", "footer_left", "footer_center", "footer_right"];

/// The settings besides the text boxes.
const SETTINGS: [&str; 6] = ["font", "font_size", "color", "margins", "start_number", "shrink"];

/// A header and footer from `a`'s text boxes, font, font_size, color, margins, start_number and shrink.
pub(crate) fn header_footer(a: &Args) -> Result<HeaderFooter> {
    let color = |key: &str, default: [f64; 3]| -> Result<[f64; 3]> { Ok(a.opt_str(key)?.map(comments::parse_color).transpose()?.unwrap_or(default)) };
    let mut hf = HeaderFooter::default();
    for (k, key) in BOXES.iter().enumerate() {
        hf.text[k] = a.opt_str(key)?.unwrap_or_default().to_string();
    }
    if let Some(s) = a.opt_num("font_size")? {
        hf.font_size = s;
    }
    hf.font = match a.opt_str("font")? {
        None | Some("Helvetica") => pdfcraft_engine::FontFamily::Helvetica,
        Some("Times") => pdfcraft_engine::FontFamily::Times,
        Some("Courier") => pdfcraft_engine::FontFamily::Courier,
        Some(other) => {
            return Err(ToolError::InvalidArgs(format!("font must be \"Helvetica\", \"Times\" or \"Courier\", not {other:?}")));
        }
    };
    hf.color = color("color", hf.color)?;
    if let Some(m) = a.get("margins").filter(|m| !m.is_null()) {
        let wrong = || ToolError::InvalidArgs("margins must be 4 numbers: top, bottom, left, right in points".into());
        let m = m.as_array().ok_or_else(wrong)?;
        let m: Option<Vec<f64>> = m.iter().map(|v| v.as_f64().filter(|f| f.is_finite())).collect();
        hf.margins = <[f64; 4]>::try_from(m.ok_or_else(wrong)?).map_err(|_| wrong())?;
    }
    if let Some(s) = a.opt_int("start_number")? {
        hf.start_number = u32::try_from(s)
            .ok()
            .filter(|n| *n >= 1)
            .ok_or_else(|| ToolError::InvalidArgs(format!("start_number must be from 1 to {}", u32::MAX)))?;
    }
    hf.shrink = a.opt_bool("shrink")?.unwrap_or(false);
    Ok(hf)
}

/// `doc_print`'s `header_footer`: the same settings as `doc_header_footer`, in one object, for the printed copy
/// only. `None` when it is absent or has no text.
pub(crate) fn printed(a: &Args) -> Result<Option<HeaderFooter>> {
    match a.get("header_footer") {
        None | Some(Value::Null) => Ok(None),
        // A header and footer with no text prints nothing, so it is no reason to refuse a print.
        Some(Value::Object(o)) if let Some(k) = o.keys().find(|k| !BOXES.contains(&k.as_str()) && !SETTINGS.contains(&k.as_str())) => {
            Err(ToolError::InvalidArgs(format!("header_footer: unknown setting {k:?} (expected: {}, {})", BOXES.join(", "), SETTINGS.join(", "))))
        }
        Some(v @ Value::Object(_)) => Ok(Some(header_footer(&Args(v))?).filter(|hf| hf.text.iter().any(|t| !t.trim().is_empty()))),
        Some(_) => Err(ToolError::InvalidArgs("header_footer must be an object of doc_header_footer's settings".into())),
    }
}
