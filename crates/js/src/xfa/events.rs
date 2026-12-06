//! `execEvent(activity)` on a form node: the node's handlers for that activity run at once, on
//! the same form and effects as the script that called it, which carries on when they are done
//! (XFA 3.3 p. 407, Rule 4 and its Example 10.19: "the execution of the form ready script is
//! suspended while the field enter script executes, then the form ready script resumes
//! executing"; p. 409, Rule 3: "the handler is executed right away (not queued) and when it is
//! finished control returns to the calling script. However, if the container has its presence
//! property set to inactive at the moment the call to execEvent() is made, the call fails and
//! does not execute the handler").
//!
//! A handler runs as a script of its own node would: `this` is that node, unqualified names
//! resolve from it (its children, then each enclosing container's), and a `calculate`
//! handler's result becomes the node's value. A handler's error ends that handler only, and is
//! written to the console; the caller goes on. Handlers nested past [`MAX_EXEC_DEPTH`], or run
//! more than [`MAX_EXEC_RUNS`] times in one script, are left out and noted.

use std::collections::HashSet;

use boa_engine::object::builtins::JsProxy;
use boa_engine::{Context, JsObject, JsResult, JsString, JsValue, js_string};

use super::host::host;
use super::instances::instance_manager;
use super::model::{MAX_DEPTH, XfaEvent};
use super::nodes::{child_named, node_object};
use super::props::{self, Handler};
use super::{ObjectInitializer, XHost, XfaKind};
use crate::host::text_line;
use crate::{Limits, arg, text};

/// Deepest `execEvent` calls may nest (a handler calling `execEvent`, whose handler calls it
/// again): past it a call runs nothing. Forms chain two or three; a cycle stops here.
pub(crate) const MAX_EXEC_DEPTH: usize = 8;

/// Most handlers `execEvent` may run in one script, nested ones included: past it a call runs
/// nothing. A form's script calls it at most a few hundred times (a loop over a table's rows).
pub(crate) const MAX_EXEC_RUNS: usize = 10_000;

/// Engine limits for a FormCalc handler run from a script: those of a script that runs unasked.
const FORMCALC_LIMITS: Limits = Limits { loop_iterations: 100_000, recursion: 64 };

/// The global that runs a JavaScript handler: `this` is the node, the first argument the scope
/// its unqualified names resolve in, the second the script (a direct `eval`, so the completion
/// value comes back).
pub(super) const EXEC: &str = "__xfa_exec";

/// The source of [`EXEC`]. The script runs in a function inside the `with`, so its own
/// declarations (`var t`) come before the names the scope gives, as they come before the
/// globals of a script run on its own; only `arguments` is used, so no name of the handler's is
/// taken.
pub(super) const EXEC_SOURCE: &[u8] =
    b"(function () { with (arguments[0]) { return (function () { return eval(arguments[0]); }).call(this, arguments[1]); } })";

/// What the `execEvent` calls of one script have used, and what they left out.
#[derive(Default)]
pub(crate) struct ExecState {
    /// Handlers running now, one inside the other.
    pub(crate) depth: usize,
    /// Handlers run so far.
    pub(crate) runs: usize,
    /// Calls that ran nothing because of [`MAX_EXEC_DEPTH`] or [`MAX_EXEC_RUNS`].
    pub(crate) dropped: usize,
    /// The names the script's own scope defines as globals (its node's and its containers'
    /// children): a handler on another node doesn't see those its own scope lacks.
    pub(crate) globals: HashSet<String>,
}

impl ExecState {
    pub(crate) fn note(&self) -> Option<String> {
        (self.dropped > 0).then(|| {
            format!(
                "the script ran event handlers nested more than {MAX_EXEC_DEPTH} deep or more than {MAX_EXEC_RUNS} times; {} more calls were left out",
                self.dropped
            )
        })
    }
}

/// Whether node `node` or a container around it is inactive.
fn inactive_within(h: &XHost, node: usize) -> bool {
    let mut at = Some(node);
    // A parent chain is at most as long as there are nodes.
    for _ in 0..h.nodes.len() {
        let Some(n) = at.and_then(|i| h.nodes.get(i)) else { return false };
        if &*n.presence == "inactive" {
            return true;
        }
        at = n.parent;
    }
    false
}

/// `node.execEvent(activity)`: see the module comment. Returns undefined, as the object model's
/// method does.
pub(crate) fn exec_event(_: &JsValue, args: &[JsValue], r: &JsObject, ctx: &mut Context) -> JsResult<JsValue> {
    let node = props::node_of(r, ctx)?;
    let activity = text_line(&arg(args, 0), ctx)?;
    let (handlers, som) = {
        let mut h = host(ctx)?.borrow_mut();
        let Some(n) = h.nodes.get(node) else { return Ok(JsValue::undefined()) };
        // An inactive container's handlers don't run (p. 409), nor a removed instance's. A
        // container inside an inactive one is inactive too, whatever its own presence ("the
        // inner containers inherit the outer container's restricted behavior", p. 68).
        if n.gone || n.kind == XfaKind::Form || inactive_within(&h, node) {
            return Ok(JsValue::undefined());
        }
        let som = n.som.to_string();
        let handlers = props::handlers(&h, node, &activity);
        if handlers.is_empty() {
            return Ok(JsValue::undefined());
        }
        if h.exec.depth >= MAX_EXEC_DEPTH {
            h.exec.dropped = h.exec.dropped.saturating_add(1);
            return Ok(JsValue::undefined());
        }
        (handlers, som)
    };
    let event = XfaEvent { activity: activity.clone(), target: som.clone(), ..Default::default() };
    for Handler { script, formcalc } in handlers {
        let caller = {
            let mut h = host(ctx)?.borrow_mut();
            if h.exec.runs >= MAX_EXEC_RUNS {
                h.exec.dropped = h.exec.dropped.saturating_add(1);
                break;
            }
            h.exec.runs = h.exec.runs.saturating_add(1);
            h.exec.depth = h.exec.depth.saturating_add(1);
            std::mem::replace(&mut h.current, node)
        };
        let result = if formcalc {
            let mut h = host(ctx)?.borrow_mut();
            crate::formcalc::run_formcalc_inline(&mut h, &script, &event, FORMCALC_LIMITS)
        } else {
            run_js(ctx, node, &script)
        };
        let mut h = host(ctx)?.borrow_mut();
        h.current = caller;
        h.exec.depth = h.exec.depth.saturating_sub(1);
        match result {
            // A calculation's result is the object's value (p. 641), as when the form runs it.
            Ok(Some(v)) if activity == "calculate" => {
                h.set_value(node, v);
            }
            Ok(_) => {}
            Err(e) => h.print(super::clip(format!("{som} ({activity}): {e}"))),
        }
    }
    Ok(JsValue::undefined())
}

/// Run the JavaScript handler `script` on node `node`: its completion value (`None` when
/// undefined), or its error as text.
fn run_js(ctx: &mut Context, node: usize, script: &str) -> Result<Option<String>, String> {
    let run = |ctx: &mut Context| -> JsResult<Option<String>> {
        let exec = ctx.global_object().get(JsString::from(EXEC), ctx)?;
        let exec = exec.as_callable().ok_or_else(|| crate::error("the XFA script host is not set up"))?.clone();
        let this = node_object(ctx, node)?;
        let scope = scope_object(ctx, node)?;
        let r = exec.call(&this, &[scope, JsValue::from(JsString::from(script))], ctx)?;
        if r.is_undefined() {
            return Ok(None);
        }
        if r.is_null() {
            return Ok(Some(String::new()));
        }
        // Best effort, as for a script's own result: a value that can't be made text is none.
        Ok(text(&r, ctx).ok())
    };
    run(ctx).map_err(|e| e.to_string())
}

/// What an unqualified name in a handler on node `node` names: a child of the node or of one of
/// its containers, the nearest first, or (`_name`) the instance manager of a repeatable one; as
/// the globals a script of that node is given ([`super::globals`]).
enum Scoped {
    Node(usize),
    Manager(usize, String),
}

fn scoped(h: &XHost, node: usize, name: &str) -> Option<Scoped> {
    let mut at = Some(node);
    let mut depth = 0;
    while let Some(scope) = at
        && depth <= MAX_DEPTH
    {
        if let Some(c) = child_named(h, scope, name) {
            return Some(Scoped::Node(c));
        }
        if let Some(base) = name.strip_prefix('_')
            && let Some(c) = child_named(h, scope, base)
            && h.nodes.get(c).is_some_and(|n| n.repeatable)
        {
            return Some(Scoped::Manager(scope, base.to_string()));
        }
        at = h.nodes.get(scope).and_then(|n| n.parent);
        depth += 1;
    }
    None
}

/// The scope a handler on `node` runs in (the object of a `with`): the names [`scoped`] finds,
/// and, as unset, those the calling script's scope defines that the handler's lacks. Every other
/// name (the script's own variables, the host's globals) is looked up as usual. Its target keeps
/// the node under the empty name, which no identifier is, so every name (a field called `node`
/// too) is the traps' to answer. An assignment to a name it answers lands on the target: a name
/// the scope finds keeps naming its object, as a global of a script on its own does (they are
/// not writable), and a name of the caller's the handler lacks reads the value assigned to it, as
/// an undeclared name would there.
fn scope_object(ctx: &mut Context, node: usize) -> JsResult<JsValue> {
    let target = ObjectInitializer::new(ctx).property(js_string!(""), JsValue::from(node as f64), boa_engine::property::Attribute::READONLY).build();
    let proxy = JsProxy::builder(target).has(scope_has).get(scope_get).build(ctx)?;
    Ok(proxy.into())
}

/// The node and name a trap on the scope object is about; `None` for a symbol key or a name
/// that stays what JavaScript and the host mean by it.
fn scope_key(args: &[JsValue], ctx: &mut Context) -> JsResult<Option<(usize, String)>> {
    let key = arg(args, 1);
    if key.as_symbol().is_some() {
        return Ok(None);
    }
    let name = text(&key, ctx)?;
    if super::globals::RESERVED.contains(&name.as_str()) {
        return Ok(None);
    }
    let node = arg(args, 0).as_object().map(|o| o.get(js_string!(""), ctx)).transpose()?.map(|v| v.to_number(ctx)).transpose()?;
    Ok(node.filter(|n| n.is_finite() && *n >= 0.0).map(|n| (n as usize, name)))
}

fn scope_has(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Some((node, name)) = scope_key(args, ctx)? else { return Ok(JsValue::from(false)) };
    let h = host(ctx)?.borrow();
    Ok(JsValue::from(scoped(&h, node, &name).is_some() || h.exec.globals.contains(&name)))
}

fn scope_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Some((node, name)) = scope_key(args, ctx)? else { return Ok(JsValue::undefined()) };
    let found = scoped(&host(ctx)?.borrow(), node, &name);
    match found {
        Some(Scoped::Node(c)) => node_object(ctx, c),
        Some(Scoped::Manager(scope, base)) => instance_manager(ctx, scope, &base),
        // A caller's name the handler assigned to reads what it was given; unset until then.
        None => match arg(args, 0).as_object() {
            Some(t) if t.has_own_property(JsString::from(name.as_str()), ctx)? => t.get(JsString::from(name.as_str()), ctx),
            _ => Ok(JsValue::undefined()),
        },
    }
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
