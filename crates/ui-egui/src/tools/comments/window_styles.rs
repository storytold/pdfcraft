//! Comment defaults for the open window's hand tools, supplied by a controlling program.

use super::{ALL, CommentPrefs, CommentTool, MAX_LINE_WIDTH, Rgb, color32};
use craft::theme::Rgba;
use serde_json::{Value, json};

fn colour(value: &Value) -> Result<Rgb, String> {
    let rgba = value.as_str().filter(|s| s.len() == 7).and_then(Rgba::from_hex).ok_or("expected a #RRGGBB colour")?;
    let [r, g, b, _] = rgba.0;
    Ok([r, g, b].map(|v| f64::from(v) / 255.0))
}

fn hex(rgb: Rgb) -> String {
    Rgba::from(color32(rgb)).to_hex()
}

impl CommentPrefs {
    /// Apply a patch atomically. A null value drops this window's overrides.
    pub(crate) fn set_window_styles(&mut self, input: &str) -> Result<(), String> {
        let value: Value = serde_json::from_str(input).map_err(|e| format!("invalid comment-styles JSON: {e}"))?;
        if value.is_null() {
            self.window_styles.clear();
            return Ok(());
        }
        let entries = value.as_object().ok_or("comment-styles expects an object keyed by tool name")?;
        let mut changes = Vec::new();
        for (name, value) in entries {
            let tool = CommentTool::from_command(&format!("comment.{name}")).ok_or_else(|| format!("unknown comment tool: {name}"))?;
            let fields = value.as_object().filter(|f| !f.is_empty()).ok_or_else(|| format!("{name} expects a nonempty style object"))?;
            let mut style = self.style(tool);
            for (key, v) in fields {
                let number =
                    |lo, hi| v.as_f64().filter(|n| (lo..=hi).contains(n)).ok_or_else(|| format!("{name}.{key} must be between {lo} and {hi}"));
                match key.as_str() {
                    "color" if tool != CommentTool::Eraser => style.color = colour(v)?,
                    "opacity" if tool != CommentTool::Eraser => style.opacity = number(0.1, 1.0)?,
                    "width" if tool.has_width() => style.width = number(tool.min_width(), MAX_LINE_WIDTH)?,
                    "fill" if tool.has_fill() => style.fill = if v.is_null() { None } else { Some(colour(v)?) },
                    _ => return Err(format!("unsupported style property {name}.{key}")),
                }
            }
            changes.push((tool, style));
        }
        self.window_styles.extend(changes);
        Ok(())
    }

    pub(crate) fn report_styles(&self) -> Value {
        ALL.into_iter()
            .map(|tool| {
                let style = self.style(tool);
                let mut value = json!({});
                if tool != CommentTool::Eraser {
                    value["color"] = json!(hex(style.color));
                    value["opacity"] = json!(style.opacity);
                }
                if tool.has_width() {
                    value["width"] = json!(style.width);
                }
                if tool.has_fill() {
                    value["fill"] = json!(style.fill.map(hex));
                }
                (tool.command().trim_start_matches("comment.").to_owned(), value)
            })
            .collect()
    }
}
