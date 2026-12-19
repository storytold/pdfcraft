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
    if let Some(m) = a.get("margins").and_then(Value::as_array) {
        let m: Vec<f64> = m.iter().filter_map(Value::as_f64).collect();
        hf.margins = <[f64; 4]>::try_from(m).map_err(|_| ToolError::InvalidArgs("margins must be 4 numbers".into()))?;
    }
    if let Some(s) = a.opt_int("start_number")? {
        hf.start_number = s.clamp(1, u32::MAX as i64) as u32;
    }
    hf.shrink = a.opt_bool("shrink")?.unwrap_or(false);
    Ok(hf)
}

/// `doc_print` refuses what `doc_header_footer` quietly corrects: a `margins` that is not four finite numbers
/// and a `start_number` outside 1..=u32::MAX.
fn check_printed(o: &serde_json::Map<String, Value>) -> Result<()> {
    if let Some(m) = o.get("margins").filter(|m| !m.is_null()) {
        let ok = m.as_array().is_some_and(|m| m.len() == 4 && m.iter().all(|v| v.as_f64().is_some_and(f64::is_finite)));
        if !ok {
            return Err(ToolError::InvalidArgs("margins must be 4 numbers: top, bottom, left, right in points".into()));
        }
    }
    if let Some(s) = o.get("start_number").filter(|s| !s.is_null())
        && !s.as_i64().is_some_and(|n| (1..=i64::from(u32::MAX)).contains(&n))
    {
        return Err(ToolError::InvalidArgs(format!("start_number must be from 1 to {}", u32::MAX)));
    }
    Ok(())
}

/// `doc_print`'s `header_footer`: the same settings as `doc_header_footer`, in one object, for the printed copy
/// only. `None` when it is absent or has no text; a header and footer with no text prints nothing, so none of its
/// other settings can refuse the print.
pub(crate) fn printed(a: &Args) -> Result<Option<HeaderFooter>> {
    match a.get("header_footer") {
        None | Some(Value::Null) => Ok(None),
        Some(v @ Value::Object(o)) => {
            let args = Args(v);
            let mut any_text = false;
            for key in BOXES {
                any_text |= !args.opt_str(key)?.unwrap_or_default().trim().is_empty();
            }
            if !any_text {
                return Ok(None);
            }
            if let Some(k) = o.keys().find(|k| !BOXES.contains(&k.as_str()) && !SETTINGS.contains(&k.as_str())) {
                return Err(ToolError::InvalidArgs(format!(
                    "header_footer: unknown setting {k:?} (expected: {}, {})",
                    BOXES.join(", "),
                    SETTINGS.join(", ")
                )));
            }
            check_printed(o)?;
            Ok(Some(header_footer(&args)?))
        }
        Some(_) => Err(ToolError::InvalidArgs("header_footer must be an object of doc_header_footer's settings".into())),
    }
}
