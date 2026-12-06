//! Script objects: the named JavaScripts a form keeps under a subform's `<variables>` (XFA 3.3 chapter 10). Each one a
//! script can reach is a global whose getter compiles the object the first time it is read, so an object is built only
//! when used, one that uses another declared after it finds it built on demand, and one that does not load fails only
//! the scripts that reach it. Its subform reaches it as a child too (`form1.calcs`, `resolveNode("form1.calcs")`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use boa_engine::interner::Interner;
use boa_engine::parser::Parser;
use boa_engine::property::Attribute;
use boa_engine::{Context, JsNativeError, JsResult, JsValue, NativeFunction, Source, js_string};

use super::host::host;
use super::model::XfaKind;
use super::nodes::node_object;
use crate::{arg, function};

/// A script object a script can reach: its name, the SOM of the subform that declares it (`None` for one the form doesn't
/// name, or a page set's) and its code.
#[derive(Clone, Debug, PartialEq)]
pub struct ScriptObjectCode {
    pub name: String,
    pub som: Option<String>,
    pub text: Arc<str>,
    /// Reached by its bare name: `false` for an outer object an inner one of the same name hides, which its subform still
    /// reaches (`form1.Calc`).
    pub bare: bool,
    /// No event script names it: loaded once an object its code names has loaded, as a module extending it.
    pub unnamed: bool,
}

/// The most script object code one engine may have compiled: each object is at most 2 MiB, and the engine a session's scripts
/// share keeps every object they built, so a load past this total is refused rather than compiled.
pub const MAX_LOADED_BYTES: usize = 8 << 20;

/// The most names one object may declare at its top level: each becomes an accessor, which boa compiles in time growing with
/// the square of their count. Real objects declare a few hundred at most.
pub const MAX_MEMBERS: usize = 2048;

/// Names a script object does not take over as a global: what the host's scripts are run with.
const KEPT: &[&str] = &[
    "xfa",
    "event",
    "__xfa_this",
    "__xfa_src",
    "__xfa_object",
    "__xfa_load",
    "__xfa_extend",
    "__xfa_built",
    "globalThis",
    "undefined",
    "eval",
    "arguments",
];

/// The globals the engine starts with (`Number`, `Date`, …; a test keeps the list in step with boa): a script object of such a
/// name would replace them for every script that reaches it, so it is reached through its subform only.
const BUILT_INS: &[&str] = &[
    "AggregateError",
    "Array",
    "ArrayBuffer",
    "Atomics",
    "BigInt",
    "BigInt64Array",
    "BigUint64Array",
    "Boolean",
    "DataView",
    "Date",
    "Error",
    "EvalError",
    "FinalizationRegistry",
    "Float32Array",
    "Float64Array",
    "Function",
    "Infinity",
    "Int16Array",
    "Int32Array",
    "Int8Array",
    "Iterator",
    "JSON",
    "Map",
    "Math",
    "NaN",
    "Number",
    "Object",
    "Promise",
    "Proxy",
    "RangeError",
    "ReferenceError",
    "Reflect",
    "RegExp",
    "Set",
    "SharedArrayBuffer",
    "String",
    "Symbol",
    "SyntaxError",
    "TypeError",
    "TypedArray",
    "URIError",
    "Uint16Array",
    "Uint32Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "WeakMap",
    "WeakRef",
    "WeakSet",
    "decodeURI",
    "decodeURIComponent",
    "encodeURI",
    "encodeURIComponent",
    "escape",
    "isFinite",
    "isNaN",
    "parseFloat",
    "parseInt",
    "unescape",
];

thread_local! {
    /// The members read from each object's code, by a hash of the code: a form's scripts reach the same objects again and again.
    static MEMBERS: RefCell<HashMap<u64, Result<Arc<str>, String>>> = RefCell::new(HashMap::new());
}

/// The script objects a script reaches, set up on the engine's global object, with `expose`, which gives the getters that reach
/// them again after a script's set-up put the host's globals back. Scripts reaching the same objects share it, and an object one of them built is that same
/// object for the others: it is built once, and keeps its state.
pub(super) struct Defined {
    /// See [`key`].
    pub(super) key: u64,
    expose: JsValue,
    /// The bare names it defined on the global object.
    pub(super) names: Vec<String>,
}

/// What tells one script's reachable objects from another's: each one's identity and how the script reaches it, in order.
pub(super) fn key(objects: &[ScriptObjectCode]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for o in objects {
        identity(o).hash(&mut h);
        (o.bare, o.unnamed).hash(&mut h);
    }
    h.finish()
}

/// Sets `objects` up on the global object: an object named like a host global (`util`, say) replaces it, there and each time
/// [`expose`] gives the getters again.
pub(super) fn setup(ctx: &mut Context, objects: &[ScriptObjectCode], key: u64) -> JsResult<Defined> {
    let globals: Vec<(usize, String)> = objects
        .iter()
        .enumerate()
        .filter(|(_, o)| o.bare && !KEPT.contains(&o.name.as_str()) && !BUILT_INS.contains(&o.name.as_str()))
        .map(|(k, o)| (k, o.name.clone()))
        .collect();
    let load = function(ctx, NativeFunction::from_fn_ptr(load));
    ctx.register_global_property(js_string!("__xfa_load"), load, Attribute::CONFIGURABLE)?;
    let extend = function(ctx, NativeFunction::from_fn_ptr(extend));
    ctx.register_global_property(js_string!("__xfa_extend"), extend, Attribute::CONFIGURABLE)?;
    let ids: Vec<String> = objects.iter().map(|o| format!("{:?}", identity(o))).collect();
    let names: Vec<String> = globals.iter().map(|(k, n)| format!("[{k}, {n:?}]")).collect();
    let code = format!(
        r#"(function (g, ids, names) {{
  if (!g.__xfa_built) Object.defineProperty(g, "__xfa_built", {{ configurable: true, value: Object.create(null) }});
  var built = g.__xfa_built, state = [];
  function loader(k) {{
    var id = ids[k];
    if (id === undefined) return undefined;
    if (id in built) return built[id];
    if (state[k] === 1) return undefined;
    state[k] = 1;
    var o;
    try {{ o = __xfa_load(k); }} catch (e) {{ state[k] = 0; throw e; }}
    state[k] = 0;
    built[id] = o;
    try {{ __xfa_extend(k); }} catch (e) {{}}
    return o;
  }}
  function expose(t) {{
    Object.defineProperty(t, "__xfa_object", {{ configurable: true, value: loader }});
    names.forEach(function (n) {{
      Object.defineProperty(t, n[1], {{ configurable: true,
        get: function () {{ return loader(n[0]); }},
        set: function (v) {{ Object.defineProperty(t, n[1], {{ value: v, writable: true, configurable: true }}); }} }});
    }});
  }}
  expose(g);
  return [loader, expose];
}})(globalThis, [{}], [{}])"#,
        ids.join(", "),
        names.join(", ")
    );
    let pair = ctx.eval(Source::from_bytes(code.as_bytes()))?;
    let pair = pair.as_object().ok_or_else(|| JsNativeError::typ().with_message("the script objects were not set up"))?;
    let expose = pair.get(1, ctx)?;
    Ok(Defined { key, expose, names: globals.into_iter().map(|(_, n)| n).collect() })
}

/// Gives the global object the objects of `d` again: `__xfa_object` and a getter for each bare name.
pub(super) fn expose(ctx: &mut Context, d: &Defined) -> JsResult<()> {
    let global: JsValue = ctx.global_object().into();
    match d.expose.as_callable() {
        Some(f) => f.call(&JsValue::undefined(), &[global], ctx).map(|_| ()),
        None => Ok(()),
    }
}

thread_local! {
    /// The hash of each object's code, by where the code is: a session's scripts reach the same objects again and again.
    static CODE_HASHES: RefCell<HashMap<(usize, usize), u64>> = RefCell::new(HashMap::new());
}

/// Forget the code hashes: the objects they were taken from may be gone.
pub(super) fn forget_hashes() {
    CODE_HASHES.with(|c| c.borrow_mut().clear());
}

/// What tells one script object from another across a session's scripts: its subform, name and code.
fn identity(o: &ScriptObjectCode) -> String {
    use std::hash::{Hash, Hasher};
    let at = (o.text.as_ptr() as usize, o.text.len());
    let hash = CODE_HASHES.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(h) = c.get(&at) {
            return *h;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        o.text.hash(&mut h);
        let h = h.finish();
        if c.len() >= 4096 {
            c.clear();
        }
        c.insert(at, h);
        h
    });
    format!("{}|{}|{:x}", o.som.as_deref().unwrap_or(""), o.name, hash)
}

/// The script object `name` that the subform at node `idx` declares, if it declares one: `undefined` otherwise.
pub(super) fn child_object(ctx: &mut Context, idx: usize, name: &str) -> JsResult<JsValue> {
    let k = {
        let h = host(ctx)?.borrow();
        let Some(som) = h.nodes.get(idx).map(|n| Arc::clone(&n.som)) else { return Ok(JsValue::undefined()) };
        h.objects.iter().position(|o| o.name == name && o.som.as_deref() == Some(&*som))
    };
    k.map_or(Ok(JsValue::undefined()), |k| object_at(ctx, k))
}

/// What `node.resolveNode("calcs")` finds: the object of that name the nearest subform from node `from` up declares, else a
/// reachable one the form doesn't place.
pub(super) fn scoped_object(ctx: &mut Context, from: usize, name: &str) -> JsResult<JsValue> {
    let k = {
        let h = host(ctx)?.borrow();
        let declared = |som: &str| h.objects.iter().position(|o| o.name == name && o.som.as_deref() == Some(som));
        std::iter::successors(Some(from), |&i| h.nodes.get(i).and_then(|n| n.parent))
            .take(h.nodes.len())
            .find_map(|i| h.nodes.get(i).and_then(|n| declared(&n.som)))
            .or_else(|| h.objects.iter().position(|o| o.name == name && o.som.is_none() && o.bare))
    };
    k.map_or(Ok(JsValue::undefined()), |k| object_at(ctx, k))
}

/// `__xfa_extend(k)`: loads the never-named objects whose code names object `k`, now that `k` is built (a failing one is left
/// out, as it was never run before).
fn extend(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let k = arg(args, 0).to_number(ctx)? as usize;
    let modules: Vec<usize> = {
        let h = host(ctx)?.borrow();
        let Some(name) = h.objects.get(k).map(|o| o.name.clone()) else { return Ok(JsValue::undefined()) };
        h.objects.iter().enumerate().filter(|(j, o)| *j != k && o.unnamed && words(&o.text).any(|w| w == name)).map(|(j, _)| j).collect()
    };
    for j in modules {
        let _ = object_at(ctx, j);
    }
    Ok(JsValue::undefined())
}

fn object_at(ctx: &mut Context, k: usize) -> JsResult<JsValue> {
    let loader = ctx.global_object().get(js_string!("__xfa_object"), ctx)?;
    match loader.as_callable() {
        Some(f) => f.call(&JsValue::undefined(), &[JsValue::from(k as f64)], ctx),
        None => Ok(JsValue::undefined()),
    }
}

/// `__xfa_load(k)`: compiles script object `k` and runs its code once, `this` its subform, returning an object with each
/// function and variable it declares at its top level.
fn load(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let k = arg(args, 0).to_number(ctx)? as usize;
    let (object, this, id, known) = {
        let h = host(ctx)?.borrow();
        let Some(o) = h.objects.get(k).cloned() else { return Ok(JsValue::undefined()) };
        let id = identity(&o);
        let known = h.failed_objects.get(&id).cloned();
        if known.is_none() {
            check_room(h.loaded_bytes, o.text.len(), &o.name)?;
        }
        let this = o.som.as_deref().and_then(|som| h.nodes.iter().position(|n| &*n.som == som && n.kind != XfaKind::Form));
        (o, this, id, known)
    };
    let failed = |why: String| JsNativeError::error().with_message(format!("the script object {} did not load: {why}", object.name));
    // an object whose code failed once fails the same way again, without running or counting again
    if let Some(why) = known {
        return Err(failed(why).into());
    }
    if let Some(why) = crate::run::refuse_nesting(&object.text) {
        return Err(failed(why).into());
    }
    let members = members_of(&object.text).map_err(failed)?;
    // the members it exports are code compiled too: a short object declaring many names comes to more than its text
    {
        let mut h = host(ctx)?.borrow_mut();
        let size = object.text.len().saturating_add(members.len());
        check_room(h.loaded_bytes, size, &object.name)?;
        h.loaded_bytes = h.loaded_bytes.saturating_add(size);
    }
    let code = format!("(function () {{\n{}\n;return (function (o) {{ {members} return o; }})({{}});\n}})", object.text);
    let built = match ctx.eval(Source::from_bytes(code.as_bytes())) {
        Ok(build) => {
            let this = match this {
                Some(i) => node_object(ctx, i)?,
                None => JsValue::undefined(),
            };
            match build.as_callable() {
                Some(build) => build.call(&this, &[], ctx),
                None => Ok(JsValue::undefined()),
            }
        }
        Err(e) => Err(e),
    };
    built.map_err(|e| {
        let why = e.to_string();
        if let Ok(h) = host(ctx) {
            h.borrow_mut().failed_objects.insert(id, why.clone());
        }
        failed(why).into()
    })
}

/// Whether `size` more bytes of object code fit on an engine that compiled `loaded` already: an object refused counts nothing,
/// so a smaller one may still load after it.
fn check_room(loaded: usize, size: usize, name: &str) -> JsResult<()> {
    if loaded.saturating_add(size) > MAX_LOADED_BYTES {
        let why = format!("the script object {name} was not loaded: the form's objects pass {} MiB", MAX_LOADED_BYTES >> 20);
        return Err(JsNativeError::range().with_message(why).into());
    }
    Ok(())
}

/// A live member on `o` for every function, variable and lexical name `text` declares at its top level (`var`s in its blocks
/// too): reading it reads the binding, writing it writes the binding, so `Calc.step = 10` changes what `Calc.twice` uses.
/// The names are read by the parser, so regular expressions, templates and strings are read as they run.
fn members_of(text: &str) -> Result<Arc<str>, String> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    let key = hasher.finish();
    if let Some(known) = MEMBERS.with(|m| m.borrow().get(&key).cloned()) {
        return known;
    }
    let read = read_members(text);
    MEMBERS.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() >= 256 {
            m.clear();
        }
        m.insert(key, read.clone());
    });
    read
}

fn read_members(text: &str) -> Result<Arc<str>, String> {
    use boa_engine::ast::StatementListItem;
    use boa_engine::ast::operations::{bound_names, var_declared_names};
    let mut interner = Interner::default();
    let body = Parser::new(Source::from_bytes(text.as_bytes())).parse_function_body(&mut interner, false, false).map_err(|e| e.to_string())?;
    let mut names: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for item in body.statements() {
        let syms: Vec<_> = match item {
            StatementListItem::Statement(s) => var_declared_names(&**s).into_iter().collect(),
            StatementListItem::Declaration(d) => bound_names(&**d),
        };
        for sym in syms {
            let name = interner.resolve_expect(sym).to_string();
            if seen.insert(name.clone()) {
                names.push(name);
            }
        }
    }
    if names.len() > MAX_MEMBERS {
        return Err(format!("it declares {} names at its top level, more than {MAX_MEMBERS}", names.len()));
    }
    // each name is written into the getters below as it resolved: one spelled with escapes may resolve to a word that can't be
    // written as a name there
    if let Some(bad) = names.iter().find(|n| !writable_name(n)) {
        return Err(format!("it declares {bad:?}, which can't be written as a plain name (a reserved word, or a name spelled with escapes)"));
    }
    names.sort();
    let member = |n: &String| {
        format!(
            "Object.defineProperty(o, {n:?}, {{ enumerable: true, configurable: true, get: function () {{ return {n}; }}, set: function (v) {{ {n} = v; }} }});"
        )
    };
    Ok(names.iter().map(member).collect::<Vec<_>>().join(" ").into())
}

/// Words that are never a name in a script (ECMA-262's reserved words, the literals `null`, `true` and `false` among them).
/// Those reserved only in strict code, or in modules and async code (`await`), are left out: an object that declares one runs
/// as sloppy code, and its getters do too.
const RESERVED: &str = "break case catch class const continue debugger default delete do else enum export extends false finally for \
    function if import in instanceof new null return super switch this throw true try typeof var void while with";

/// Whether `name`, as the parser resolved it, can be written as it is where a name goes: not a reserved word, and made of
/// characters a name is written with (no escape, quote or space left in it).
fn writable_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else { return false };
    let plain = |c: char| if c.is_ascii() { c.is_ascii_alphanumeric() || c == '_' || c == '$' } else { !c.is_whitespace() && !c.is_control() };
    !first.is_ascii_digit() && plain(first) && chars.all(plain) && !RESERVED.split_whitespace().any(|w| w == name)
}

/// The identifier-like words of `text`, strings and comments not told apart.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).filter(|w| !w.is_empty())
}

#[cfg(test)]
mod tests {
    /// The fixed list of built-ins is every global a fresh engine has, apart from those [`super::KEPT`] already keeps: a boa
    /// update adding one shows here.
    #[test]
    fn the_built_ins_are_the_globals_a_fresh_engine_has() {
        let mut ctx = boa_engine::Context::default();
        let global = ctx.global_object();
        let mut fresh: Vec<String> = global.own_property_keys(&mut ctx).unwrap().iter().map(ToString::to_string).collect();
        fresh.retain(|n| !super::KEPT.contains(&n.as_str()));
        fresh.sort();
        let mut listed: Vec<String> = super::BUILT_INS.iter().map(|n| n.to_string()).collect();
        listed.sort();
        assert_eq!(listed, fresh);
    }

    /// A name the parser resolved is written into the getters only when it can be written as it is: a reserved word (which
    /// boa's parser also refuses when spelled with escapes) or a name left holding a quote, a backslash or a space is not.
    #[test]
    fn only_names_that_can_be_written_as_they_are_get_getters() {
        for ok in ["calc", "_x", "$1", "let", "yield", "await", "static", "\u{e1}b", "a\u{200c}b"] {
            assert!(super::writable_name(ok), "{ok}");
        }
        for bad in ["", "var", "this", "null", "enum", "1a", "a b", "a\"b", "a\\u0061", "a-b", "a\u{2028}b"] {
            assert!(!super::writable_name(bad), "{bad:?}");
        }
    }
}
