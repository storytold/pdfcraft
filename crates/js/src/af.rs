//! Typed bridge to the forms crate's native Format rules. The engine supplies
//! the formatter, so scripts and declarative field actions share one implementation.
use crate::host::{arg, error, host, s};
use crate::{Context, JsResult, JsString, JsValue, NativeFunction, js_string};

pub enum AfFormat {
    Number { decimals: u8, sep: u8, neg: u8, currency: String, prepend: bool },
    Percent { decimals: u8, sep: u8 },
    DatePreset(u8),
    TimePreset(u8),
    Date(String),
    Time(String),
    Special(u8),
}

#[derive(Clone, Copy, Debug)]
pub struct AfFormatter(pub fn(AfFormat, &str) -> Option<String>);

impl PartialEq for AfFormatter {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::fn_addr_eq(self.0, other.0)
    }
}

fn bounded(value: JsValue, limit: usize, ctx: &mut Context) -> JsResult<String> {
    if value.is_null() || value.is_undefined() {
        return Ok(String::new());
    }
    let text = value.to_string(ctx)?;
    if text.len() > limit {
        return Err(error("AF format input too long"));
    }
    Ok(text.to_std_string_escaped())
}

fn format(name: &str, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (formatter, event) = {
        let h = host(ctx)?.borrow();
        (h.doc.af_formatter.ok_or_else(|| error("AF formatting unavailable"))?, h.current_event.clone())
    };
    let event = event.as_object().ok_or_else(|| error("AF formatting requires an event"))?;
    let byte = |index: usize, ctx: &mut Context| -> JsResult<u8> {
        let Some(v) = args.get(index) else { return Ok(0) };
        let n = v.to_number(ctx)?;
        if !n.is_finite() {
            return Err(error("invalid AF format argument"));
        }
        Ok(n.clamp(0., 255.) as u8)
    };
    let rule = match name {
        "AFNumber_Format" => AfFormat::Number {
            decimals: byte(0, ctx)?,
            sep: byte(1, ctx)?,
            neg: byte(2, ctx)?,
            currency: bounded(arg(args, 4), 1024, ctx)?,
            prepend: args.get(5).is_none_or(JsValue::to_boolean),
        },
        "AFPercent_Format" => AfFormat::Percent { decimals: byte(0, ctx)?, sep: byte(1, ctx)? },
        "AFDate_Format" => AfFormat::DatePreset(byte(0, ctx)?),
        "AFTime_Format" => AfFormat::TimePreset(byte(0, ctx)?),
        "AFDate_FormatEx" => AfFormat::Date(bounded(arg(args, 0), 1024, ctx)?),
        "AFTime_FormatEx" => AfFormat::Time(bounded(arg(args, 0), 1024, ctx)?),
        "AFSpecial_Format" => AfFormat::Special(byte(0, ctx)?.min(3)),
        _ => return Err(error("unknown AF format")),
    };
    let input = bounded(event.get(js_string!("value"), ctx)?, 65_536, ctx)?;
    let output = (formatter.0)(rule, &input).ok_or_else(|| error("unknown AF format preset"))?;
    event.set(js_string!("value"), s(&output), true, ctx)?;
    Ok(JsValue::undefined())
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    for (name, len) in [
        ("AFNumber_Format", 6),
        ("AFPercent_Format", 2),
        ("AFDate_Format", 1),
        ("AFTime_Format", 1),
        ("AFDate_FormatEx", 1),
        ("AFTime_FormatEx", 1),
        ("AFSpecial_Format", 1),
    ] {
        let f = NativeFunction::from_copy_closure(move |_, args, ctx| format(name, args, ctx));
        ctx.register_global_callable(JsString::from(name), len, f)?;
    }
    Ok(())
}
