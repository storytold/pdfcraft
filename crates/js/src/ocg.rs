//! `this.getOCGs()`: the document's layers (optional content groups) as OCG objects with
//! `name`, `state`, `initState` and `getIntent()`. Setting `state` changes the layer in the
//! viewer; [`crate::Outcome::layers`] reports the toggles. Reading intent names does not
//! change the document or viewer.

use std::sync::Arc;

use crate::host::{arg, error, function, host, s};
use crate::{Attribute, Context, JsArray, JsResult, JsValue, NativeFunction, ObjectInitializer, js_string};

/// A layer as `getOCGs` shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    pub name: String,
    /// Shown now (`ocg.state`).
    pub on: bool,
    /// Shown as the file opens (`ocg.initState`).
    pub initial: bool,
    /// Effective PDF intent names; `None` when the host could not read them.
    pub intents: Option<Arc<[String]>>,
}

impl Default for Layer {
    fn default() -> Self {
        Self { name: String::new(), on: false, initial: false, intents: Some(["View".into()].into()) }
    }
}

/// `this.getOCGs(nPage)`: every layer of the document, whatever the page (which pages a layer
/// is on isn't known here), or `null` when it has none.
pub(crate) fn get_ocgs(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let n = host(ctx)?.borrow().doc.layers.len();
    if n == 0 {
        return Ok(JsValue::null());
    }
    let intents = ObjectInitializer::new(ctx)
        .property(js_string!("view"), s("View"), Attribute::READONLY)
        .property(js_string!("design"), s("Design"), Attribute::READONLY)
        .build();
    let constants = ObjectInitializer::new(ctx).property(js_string!("intents"), intents, Attribute::READONLY).build();
    let items: Vec<JsValue> = (0..n).map(|i| ocg(ctx, i, &constants)).collect();
    Ok(JsArray::from_iter(items, ctx).into())
}

fn layer(c: &Context, i: u32) -> JsResult<Layer> {
    host(c)?.borrow().doc.layers.get(i as usize).cloned().ok_or_else(|| error("the layer is no longer available"))
}

fn ocg(ctx: &mut Context, index: usize, constants: &crate::JsObject) -> JsValue {
    fn name(_: &JsValue, _: &[JsValue], i: &u32, c: &mut Context) -> JsResult<JsValue> {
        Ok(s(&layer(c, *i)?.name))
    }
    fn state(_: &JsValue, _: &[JsValue], i: &u32, c: &mut Context) -> JsResult<JsValue> {
        Ok(JsValue::from(layer(c, *i)?.on))
    }
    fn initial(_: &JsValue, _: &[JsValue], i: &u32, c: &mut Context) -> JsResult<JsValue> {
        Ok(JsValue::from(layer(c, *i)?.initial))
    }
    fn get_intent(_: &JsValue, _: &[JsValue], i: &u32, c: &mut Context) -> JsResult<JsValue> {
        let intents = layer(c, *i)?.intents.ok_or_else(|| error("the layer intent is invalid or exceeds inspection limits"))?;
        Ok(JsArray::from_iter(intents.iter().map(|intent| s(intent)), c).into())
    }
    fn set_state(_: &JsValue, args: &[JsValue], i: &u32, c: &mut Context) -> JsResult<JsValue> {
        let on = arg(args, 0).to_boolean();
        let mut h = host(c)?.borrow_mut();
        let l = h.doc.layers.get_mut(*i as usize).ok_or_else(|| error("the layer is no longer available"))?;
        l.on = on;
        h.layers_changed.insert(*i as usize);
        Ok(JsValue::undefined())
    }
    let i = u32::try_from(index).unwrap_or(u32::MAX);
    let name = function(ctx, NativeFunction::from_copy_closure_with_captures(name, i));
    let state = function(ctx, NativeFunction::from_copy_closure_with_captures(state, i));
    let set_state = function(ctx, NativeFunction::from_copy_closure_with_captures(set_state, i));
    let initial = function(ctx, NativeFunction::from_copy_closure_with_captures(initial, i));
    let rw = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    ObjectInitializer::new(ctx)
        .accessor(js_string!("name"), Some(name), None, rw)
        .accessor(js_string!("state"), Some(state), Some(set_state), rw)
        .accessor(js_string!("initState"), Some(initial), None, rw)
        .property(js_string!("constants"), constants.clone(), Attribute::READONLY)
        .function(NativeFunction::from_copy_closure_with_captures(get_intent, i), js_string!("getIntent"), 0)
        .build()
        .into()
}
