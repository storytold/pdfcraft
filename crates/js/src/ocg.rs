//! `this.getOCGs()`: the document's layers (optional content groups) as OCG objects with
//! `name`, `state` and `initState` (#169, ported from #4751). Setting `state` turns a layer on
//! or off as the Layers panel does: how the document is shown, not the document; the caller
//! reads the layers a run turned in [`crate::Outcome::layers`].

use crate::host::{arg, error, function, host, s};
use crate::{Attribute, Context, JsArray, JsResult, JsValue, NativeFunction, ObjectInitializer, js_string};

/// A layer as `getOCGs` shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layer {
    pub name: String,
    /// Shown now (`ocg.state`).
    pub on: bool,
    /// Shown as the file opens (`ocg.initState`).
    pub initial: bool,
}

/// The layer at an index in `DocInfo::layers`, or the label starting a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayerOrderItem {
    Layer(usize),
    Label(String),
}

/// [getOCGOrder](https://opensource.adobe.com/dc-acrobat-sdk-docs/library/jsapiref/doc.html#getocgorder)
/// returns the order shown in the Layers panel. A folder starts with its label. An
/// unlabelled array following a layer holds that layer's children.
pub(crate) fn get_ocg_order(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (count, rows) = {
        let h = host(ctx)?.borrow();
        (h.doc.layers.len(), h.doc.layer_order.clone())
    };
    if count == 0 {
        return Ok(JsValue::null());
    }
    let mut objects = std::collections::HashMap::new();
    let mut parents: Vec<Vec<JsValue>> = Vec::new();
    let mut items = Vec::new();
    // Complete each array before exposing it to scripts. Close the root last.
    let mut rows = rows.iter().peekable();
    loop {
        let depth = rows.peek().map_or(0, |(depth, _)| usize::from(*depth));
        while parents.len() > depth {
            let Some(mut parent) = parents.pop() else { break };
            parent.push(JsArray::from_iter(items, ctx).into());
            items = parent;
        }
        let Some((_, row)) = rows.next() else { break };
        while parents.len() < depth {
            parents.push(std::mem::take(&mut items));
        }
        match row {
            LayerOrderItem::Layer(i) => {
                if *i >= count {
                    return Err(error("the layer is no longer available"));
                }
                items.push(objects.entry(*i).or_insert_with(|| ocg(ctx, *i)).clone());
            }
            LayerOrderItem::Label(label) => {
                parents.push(std::mem::take(&mut items));
                items.push(s(label));
            }
        }
    }
    Ok(JsArray::from_iter(items, ctx).into())
}

const IGNORED_PAGE_FILTER: &str = "PdfCraft ignores the getOCGs page filter and returns all document layers.";

/// `this.getOCGs(nPage)`: every layer of the document, whatever the page (which pages a layer
/// is on isn't known here), or `null` when it has none.
pub(crate) fn get_ocgs(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let n = host(ctx)?.borrow().doc.layers.len();
    if n == 0 {
        return Ok(JsValue::null());
    }
    // The host has no page membership snapshot. Keep the existing fallback visible
    // to callers without coercing script objects or running their getters.
    let page = arg(args, 0);
    if !page.is_undefined() && !page.is_null() && page.as_number() != Some(-1.0) {
        // Once per run: a script reading page by page would otherwise fill the console.
        let mut h = host(ctx)?.borrow_mut();
        if !h.ocg_filter_noticed {
            h.ocg_filter_noticed = true;
            h.notice(IGNORED_PAGE_FILTER);
        }
    }
    let items: Vec<JsValue> = (0..n).map(|i| ocg(ctx, i)).collect();
    Ok(JsArray::from_iter(items, ctx).into())
}

fn layer(c: &Context, i: u32) -> JsResult<Layer> {
    host(c)?.borrow().doc.layers.get(i as usize).cloned().ok_or_else(|| error("the layer is no longer available"))
}

fn ocg(ctx: &mut Context, index: usize) -> JsValue {
    fn name(_: &JsValue, _: &[JsValue], i: &u32, c: &mut Context) -> JsResult<JsValue> {
        Ok(s(&layer(c, *i)?.name))
    }
    fn state(_: &JsValue, _: &[JsValue], i: &u32, c: &mut Context) -> JsResult<JsValue> {
        Ok(JsValue::from(layer(c, *i)?.on))
    }
    fn initial(_: &JsValue, _: &[JsValue], i: &u32, c: &mut Context) -> JsResult<JsValue> {
        Ok(JsValue::from(layer(c, *i)?.initial))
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
        .build()
        .into()
}
