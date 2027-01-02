//! Document queries for inactive 3D annotations. No scene runtime is created.
use crate::host::{arg, error, function, host, s};
use crate::{Attribute, Context, JsArray, JsResult, JsString, JsValue, NativeFunction, ObjectInitializer, js_string};

use std::sync::{Arc, LazyLock};

type Models = Option<Arc<[Annot3d]>>;
type ReadModels = Box<dyn FnOnce() -> Models + Send + Sync>;

/// A snapshot does no annotation work unless a script asks. Repeated calls
/// share the same bounded scan within the job.
#[derive(Clone)]
pub struct ModelSource(Arc<LazyLock<Models, ReadModels>>);

impl ModelSource {
    pub fn new(read: impl FnOnce() -> Models + Send + Sync + 'static) -> Self {
        Self(Arc::new(LazyLock::new(Box::new(read))))
    }
}

impl PartialEq for ModelSource {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for ModelSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ModelSource")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Annot3d {
    pub page: usize,
    pub name: Option<String>,
    pub rect: [f64; 4],
    pub inner: [f64; 4],
}

impl Annot3d {
    fn object(&self, ctx: &mut Context) -> JsValue {
        let rect = JsArray::from_iter(self.rect.map(JsValue::from), ctx);
        let inner = JsArray::from_iter(self.inner.map(JsValue::from), ctx);
        let read = Attribute::ENUMERABLE;
        let inactive = function(ctx, NativeFunction::from_fn_ptr(|_, _, _| Ok(false.into())));
        let refuse = function(ctx, NativeFunction::from_fn_ptr(|_, _, _| Err(error("3D activation is not supported"))));
        ObjectInitializer::new(ctx)
            .property(js_string!("name"), s(self.name.as_deref().unwrap_or_default()), read)
            .property(js_string!("page"), JsValue::from(self.page as f64), read)
            .property(js_string!("rect"), rect, read)
            .property(js_string!("innerRect"), inner, read)
            .accessor(js_string!("activated"), Some(inactive), Some(refuse), read)
            .property(js_string!("context3D"), JsValue::undefined(), read)
            .build()
            .into()
    }
}

pub(crate) fn query<const ONE: bool>(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let mut param = |index, name: &str| {
        if let Some(o) = arg(args, 0).as_object() {
            if args.len() != 1 || o.is_array() || o.is_callable() {
                return Err(error("expected 3D annotation options or positional arguments"));
            }
            o.get(JsString::from(name), ctx)
        } else {
            Ok(arg(args, index))
        }
    };
    let page = param(0, "nPage")?;
    let name = if ONE {
        let value = param(1, "cName")?;
        let name = value.as_string().filter(|n| n.len() <= 1 << 20).ok_or_else(|| error("invalid 3D annotation name"))?;
        Some(name.clone())
    } else {
        None
    };
    let pages = host(ctx)?.borrow().doc.num_pages;
    let page =
        page.as_number().filter(|n| n.fract() == 0. && *n >= 0. && *n < pages as f64).ok_or_else(|| error("invalid 3D annotation page"))? as usize;
    let source = host(ctx)?.borrow().doc.models.clone().ok_or_else(|| error("3D annotation list unavailable"))?;
    let models = LazyLock::force(&source.0).as_ref().ok_or_else(|| error("3D annotation list too large"))?;
    let mut list = Vec::new();
    let mut h = host(ctx)?.borrow_mut();
    let mut spend = |bytes| -> JsResult<()> {
        h.model_budget = h.model_budget.checked_sub(bytes).ok_or_else(|| error("too much 3D annotation data requested"))?;
        Ok(())
    };
    spend(models.len() + name.as_ref().map_or(0, JsString::len))?;
    let name = name.map(|n| n.to_std_string_escaped());
    for model in models.iter().filter(|m| m.page == page) {
        spend(model.name.as_ref().map_or(0, String::len))?;
        if ONE && name.as_deref() != Some(model.name.as_deref().unwrap_or_default()) {
            continue;
        }
        spend(1024)?;
        list.push(model);
        if ONE {
            break;
        }
    }
    drop(h);
    let mut objects = list.into_iter().map(|model| model.object(ctx));
    let Some(first) = objects.next() else { return Ok(JsValue::undefined()) };
    if ONE {
        return Ok(first);
    }
    let values = std::iter::once(first).chain(objects).collect::<Vec<_>>();
    Ok(JsArray::from_iter(values, ctx).into())
}
