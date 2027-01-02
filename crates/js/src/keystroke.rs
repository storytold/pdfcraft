//! Commit-time AF checks. The host supplies the same rules used by native form edits.

use super::host::{arg, error, host, s};
use super::{Context, JsResult, JsString, JsValue, Message, NativeFunction, js_string};

pub enum CommitRule {
    Number,
    Percent,
    DatePreset(usize),
    TimePreset(usize),
    Date(String),
    Time(String),
    Special(usize),
    Mask(String),
}

/// The engine supplies the form checker without making the interpreter depend on forms.
#[derive(Clone, Copy, Debug)]
pub struct CommitCheck(pub fn(CommitRule, &str, &str) -> Result<String, String>);

impl PartialEq for CommitCheck {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::fn_addr_eq(self.0, other.0)
    }
}

// Conversion can throw (a Symbol or a user-defined conversion). Refuse
// the commit as for a bad preset, preserving engine limits and interrupts.
fn converted<T>(result: JsResult<T>) -> JsResult<Option<T>> {
    match result {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.as_engine().is_some() => Err(e),
        Err(_) => Ok(None),
    }
}

fn bounded(value: &JsValue, limit: usize, ctx: &mut Context) -> JsResult<Option<String>> {
    if value.is_null() || value.is_undefined() {
        return Ok(Some(String::new()));
    }
    let Some(text) = converted(value.to_string(ctx))? else { return Ok(None) };
    Ok((text.len() <= limit).then(|| text.to_std_string_escaped()))
}

fn preset(value: &JsValue, ctx: &mut Context) -> JsResult<Option<usize>> {
    let Some(n) = converted(value.to_number(ctx))? else { return Ok(None) };
    Ok((n >= 0.0 && n.fract() == 0.0).then_some(n as usize))
}

type Rule = fn(&JsValue, &mut Context) -> JsResult<Option<CommitRule>>;

fn check(args: &[JsValue], rule: Rule, ctx: &mut Context) -> JsResult<JsValue> {
    let event = host(ctx)?.borrow().current_event.clone();
    let event = event.as_object().ok_or_else(|| error("AF keystroke checks require an event"))?;
    if !event.get(js_string!("willCommit"), ctx)?.to_boolean() {
        return Err(error("AF keystroke checks are available only on commit"));
    }
    let CommitCheck(check) = host(ctx)?.borrow().doc.commit_check.ok_or_else(|| error("no form checker is available"))?;
    let rule = rule(&arg(args, 0), ctx)?;
    let name = bounded(&event.get(js_string!("targetName"), ctx)?, 1024, ctx)?;
    let value = bounded(&event.get(js_string!("value"), ctx)?, 65536, ctx)?;
    let result = match (rule, name, value.as_deref()) {
        (Some(rule), Some(name), Some(value)) => check(rule, &name, value),
        _ => Err("Invalid AF keystroke argument or input too long".to_string()),
    };
    match result {
        Ok(v) => {
            // Keep a previous refusal, and avoid marking an unchanged value as assigned.
            if Some(&v) != value.as_ref() {
                event.set(js_string!("value"), s(&v), true, ctx)?;
            }
        }
        Err(message) => {
            event.set(js_string!("rc"), false, true, ctx)?;
            host(ctx)?.borrow_mut().alert(Message::plain(message));
        }
    }
    Ok(JsValue::undefined())
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    use CommitRule::*;
    // Decimal, separator and currency arguments affect display only.
    let helpers: [(&str, usize, Rule); 8] = [
        ("AFNumber_Keystroke", 6, |_, _| Ok(Some(Number))),
        ("AFPercent_Keystroke", 2, |_, _| Ok(Some(Percent))),
        ("AFDate_Keystroke", 1, |v, c| Ok(preset(v, c)?.map(DatePreset))),
        ("AFDate_KeystrokeEx", 1, |v, c| Ok(bounded(v, 1024, c)?.map(Date))),
        ("AFTime_Keystroke", 1, |v, c| Ok(preset(v, c)?.map(TimePreset))),
        ("AFTime_KeystrokeEx", 1, |v, c| Ok(bounded(v, 1024, c)?.map(Time))),
        ("AFSpecial_Keystroke", 1, |v, c| Ok(preset(v, c)?.map(Special))),
        ("AFSpecial_KeystrokeEx", 1, |v, c| Ok(bounded(v, 1024, c)?.map(Mask))),
    ];
    for (name, len, rule) in helpers {
        let f = NativeFunction::from_copy_closure(move |_, args, ctx| check(args, rule, ctx));
        ctx.register_global_callable(JsString::from(name), len, f)?;
    }
    Ok(())
}
