//! Read-only comment snapshots. Widgets and links have their own APIs.
use crate::host::{arg, error, host, s};
use crate::{Attribute, Context, JsArray, JsResult, JsString, JsValue, ObjectInitializer, js_string};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Comment {
    pub page: usize,
    pub subtype: String,
    pub name: Option<String>,
    pub author: String,
    pub contents: String,
    pub rect: [f32; 4],
    pub in_reply_to: Option<String>,
}

impl Comment {
    fn object(&self, ctx: &mut Context) -> JsValue {
        let rect = JsArray::from_iter(self.rect.map(|n| JsValue::from(f64::from(n))), ctx);
        let read = Attribute::ENUMERABLE;
        ObjectInitializer::new(ctx)
            .property(js_string!("type"), s(&self.subtype), read)
            .property(js_string!("page"), JsValue::from(self.page as f64), read)
            .property(js_string!("name"), s(self.name.as_deref().unwrap_or_default()), read)
            .property(js_string!("author"), s(&self.author), read)
            .property(js_string!("contents"), s(&self.contents), read)
            .property(js_string!("rect"), rect, read)
            .property(js_string!("inReplyTo"), s(self.in_reply_to.as_deref().unwrap_or_default()), read)
            .build()
            .into()
    }
}

fn parameter(args: &[JsValue], i: usize, key: &str, ctx: &mut Context) -> JsResult<JsValue> {
    if let Some(o) = arg(args, 0).as_object() {
        if args.len() != 1 || o.is_array() || o.is_callable() {
            return Err(error("expected annotation options or positional arguments"));
        }
        o.get(JsString::from(key), ctx)
    } else {
        Ok(arg(args, i))
    }
}

fn query(args: &[JsValue], single: bool, ctx: &mut Context) -> JsResult<JsValue> {
    let page = parameter(args, 0, "nPage", ctx)?;
    let page = if !single && page.is_undefined() {
        None
    } else {
        let pages = host(ctx)?.borrow().doc.num_pages;
        Some(page.as_number().filter(|n| n.fract() == 0. && *n >= 0. && *n < pages as f64).ok_or_else(|| error("invalid annotation page"))? as usize)
    };
    let name = if single {
        let value = parameter(args, 1, "cName", ctx)?;
        let name = value.as_string().ok_or_else(|| error("annotation name must be a string"))?;
        if name.len() > crate::run::MAX_ARRAY_LENGTH as usize {
            return Err(error("annotation name too long"));
        }
        let mut h = host(ctx)?.borrow_mut();
        h.comment_budget = h.comment_budget.checked_sub(name.len()).ok_or_else(|| error("too much comment data requested"))?;
        drop(h);
        Some(name.to_std_string_escaped())
    } else {
        for (i, key) in [(1, "nSortBy"), (2, "bReverse"), (3, "nFilterBy")] {
            if !parameter(args, i, key, ctx)?.is_undefined() {
                return Err(error(format!("getAnnots does not support {key}")));
            }
        }
        None
    };
    let comments = host(ctx)?.borrow().doc.comments.clone().ok_or_else(|| error("annotation list unavailable or too large"))?;
    // Account for scanning even when a name or page has no matches, and for
    // repeated construction of large strings and objects in a script loop.
    let mut h = host(ctx)?.borrow_mut();
    h.comment_budget = h.comment_budget.checked_sub(comments.len()).ok_or_else(|| error("too many comment queries"))?;
    let mut list = Vec::new();
    for a in comments.iter() {
        if page.is_some_and(|p| a.page != p) {
            continue;
        }
        if let Some(name) = &name {
            let candidate = a.name.as_deref().unwrap_or_default();
            if candidate.len() != name.len() {
                continue;
            }
            h.comment_budget = h.comment_budget.checked_sub(candidate.len()).ok_or_else(|| error("too much comment data requested"))?;
            if candidate != name {
                continue;
            }
        }
        let cost = 1024
            + a.subtype.len()
            + a.author.len()
            + a.contents.len()
            + a.name.as_ref().map_or(0, String::len)
            + a.in_reply_to.as_ref().map_or(0, String::len);
        h.comment_budget = h.comment_budget.checked_sub(cost).ok_or_else(|| error("too much comment data requested"))?;
        list.push(a);
        if single {
            break;
        }
    }
    drop(h);
    if list.is_empty() {
        return Ok(JsValue::null());
    }
    if single {
        return Ok(list[0].object(ctx));
    }
    let items: Vec<_> = list.into_iter().map(|a| a.object(ctx)).collect();
    Ok(JsArray::from_iter(items, ctx).into())
}

pub(crate) fn get_annot(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    query(args, true, ctx)
}

pub(crate) fn get_annots(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    query(args, false, ctx)
}

#[test]
fn annotation_queries_reject_bad_arguments_and_expose_read_only_snapshots() {
    let a = Comment { name: Some("item".into()), contents: "Original".into(), ..Default::default() };
    let unnamed = Comment { contents: "No name".into(), ..Default::default() };
    let doc = crate::DocInfo { num_pages: 1, comments: Some(std::sync::Arc::new(vec![a, unnamed])), ..Default::default() };
    let run = |script| crate::run(script, &crate::Event::doc("Console"), &doc, &[], &[], Default::default());
    for bad in [
        "getAnnots(0.5)",
        "getAnnot(-1,'item')",
        "getAnnot(0)",
        "getAnnots({nSortBy:2})",
        "getAnnots(0,undefined,undefined,1)",
        "'use strict'; getAnnot(0,'item').contents='changed'",
    ] {
        assert!(run(bad).error.is_some(), "{bad}");
    }
    let out = run("getAnnots({ get nPage() { return getAnnot(0,'item').page; } })[0].contents");
    assert_eq!(out.result.as_deref(), Some("Original"));
    assert_eq!(run("getAnnot(0, getAnnots()[1].name).contents").result.as_deref(), Some("No name"));
}
