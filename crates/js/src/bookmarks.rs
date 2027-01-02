//! Read-only Bookmark objects for a single document snapshot.

use crate::host::{error, function, host, s};
use crate::{Context, JsArray, JsObject, JsResult, JsString, JsValue, NativeFunction, js_string};
use boa_engine::{object::IntegrityLevel, property::PropertyDescriptor};

/// One bookmark in outline order, with the synthetic root at index zero.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bookmark {
    /// Index of the parent, which must precede this entry. Top-level entries use zero.
    pub parent: usize,
    pub name: String,
    pub open: bool,
    pub color: [f32; 3],
    pub style: u8,
}

pub(crate) fn root(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let entries = {
        let h = host(ctx)?.borrow();
        if let Some(root) = &h.bookmark_root {
            return Ok(root.clone().into());
        }
        h.doc.bookmarks.clone().ok_or_else(|| error("The bookmark tree is unavailable or exceeds the script limits"))?
    };
    let doc = ctx.global_object();
    let readonly = function(ctx, NativeFunction::from_fn_ptr(|_, _, _| Err(error("Editing bookmarks from scripts is not supported"))));
    let root = JsObject::with_object_proto(ctx.intrinsics());
    let mut tree: Vec<(JsObject, Vec<JsValue>)> = Vec::with_capacity(entries.len() + 1);
    let top = Bookmark { open: true, ..Bookmark::default() };
    for (index, item) in std::iter::once(&top).chain(entries.iter()).enumerate() {
        let (node, parent) = if index == 0 {
            (root.clone(), JsValue::null())
        } else {
            let (parent, children) = tree.get_mut(item.parent).ok_or_else(|| error("Invalid bookmark parent"))?;
            let node = JsObject::with_object_proto(ctx.intrinsics());
            children.push(node.clone().into());
            (node, parent.clone().into())
        };
        node.create_data_property_or_throw(js_string!("doc"), doc.clone(), ctx)?;
        node.create_data_property_or_throw(js_string!("parent"), parent, ctx)?;
        let color = JsArray::from_iter(std::iter::once(s("RGB")).chain(item.color.map(JsValue::from)), ctx);
        color.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
        // These properties are writable in the authoring API. Refuse writes even in a
        // non-strict script, where assignment to a frozen property would silently succeed.
        for (key, value) in [("name", s(&item.name)), ("color", color.into()), ("style", item.style.into()), ("open", item.open.into())] {
            let get = function(ctx, NativeFunction::from_copy_closure_with_captures(|_, _, v: &JsValue, _| Ok(v.clone()), value));
            node.define_property_or_throw(JsString::from(key), PropertyDescriptor::builder().get(get).set(readonly.clone()).enumerable(true), ctx)?;
        }
        tree.push((node, Vec::new()));
    }
    for (node, children) in tree {
        let value = if children.is_empty() {
            JsValue::null()
        } else {
            let list = JsArray::from_iter(children, ctx);
            list.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
            list.into()
        };
        node.create_data_property_or_throw(js_string!("children"), value, ctx)?;
        node.set_integrity_level(IntegrityLevel::Frozen, ctx)?;
    }
    host(ctx)?.borrow_mut().bookmark_root = Some(root.clone());
    Ok(root.into())
}
