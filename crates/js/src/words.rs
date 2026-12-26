//! Word queries share one lazily extracted page across callbacks in a job.
use crate::host::{arg, error, host, s};
use crate::{Context, JsArray, JsResult, JsValue};
use std::sync::{Arc, Mutex};

/// One selection word and its top and bottom edges in default PDF user space.
pub struct PageWord {
    pub text: String,
    /// Byte range after trimming whitespace and punctuation.
    pub stripped: std::ops::Range<usize>,
    pub quad: [f64; 8],
}

type Extract = dyn Fn(usize) -> Result<Vec<PageWord>, String> + Send + Sync;

struct Cache {
    extract: Box<Extract>,
    loads: usize,
    page: Option<(usize, Arc<Vec<PageWord>>)>,
}

/// The snapshot's permission-checked page reader. Clones share its work limit.
#[derive(Clone)]
pub struct WordSource(Arc<Mutex<Cache>>);

impl PartialEq for WordSource {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for WordSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WordSource")
    }
}

impl WordSource {
    pub fn new(extract: impl Fn(usize) -> Result<Vec<PageWord>, String> + Send + Sync + 'static) -> Self {
        Self(Arc::new(Mutex::new(Cache { extract: Box::new(extract), loads: 0, page: None })))
    }

    fn read(&self, page: usize) -> JsResult<Arc<Vec<PageWord>>> {
        let mut cache = self.0.lock().map_err(|_| error("page text unavailable"))?;
        if let Some((p, words)) = &cache.page
            && *p == page
        {
            return Ok(words.clone());
        }
        // Native extraction isn't metered by the JavaScript instruction counter. Charge
        // failed attempts too, even if the script catches every exception.
        if cache.loads >= 32 {
            return Err(error("too many page text extractions in one script job"));
        }
        cache.loads += 1;
        cache.page = None;
        let words = Arc::new((cache.extract)(page).map_err(error)?);
        cache.page = Some((page, words.clone()));
        Ok(words)
    }
}

fn index(value: JsValue, limit: usize) -> JsResult<usize> {
    let n = if value.is_undefined() { Some(0.0) } else { value.as_number() };
    n.filter(|n| n.fract() == 0.0 && *n >= 0.0 && *n < limit as f64)
        .map(|n| n as usize)
        .ok_or_else(|| error("page or word index must be an in-range integer"))
}

fn words(args: &[JsValue], ctx: &Context) -> JsResult<Arc<Vec<PageWord>>> {
    let h = host(ctx)?.borrow();
    let page = index(arg(args, 0), h.doc.num_pages)?;
    h.doc.word_source.as_ref().ok_or_else(|| error("page text unavailable"))?.read(page)
}

pub(crate) fn count(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(words(args, ctx)?.len() as f64))
}

pub(crate) fn nth(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let words = words(args, ctx)?;
    let word = &words[index(arg(args, 1), words.len())?];
    let strip = arg(args, 2);
    let text = if strip.is_undefined() || strip.to_boolean() {
        word.text.get(word.stripped.clone()).ok_or_else(|| error("invalid word boundaries"))?
    } else {
        &word.text
    };
    if text.len() > crate::run::MAX_ARRAY_LENGTH as usize {
        return Err(error("word too long for a script"));
    }
    Ok(s(text))
}

pub(crate) fn quads(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let words = words(args, ctx)?;
    let quad = words[index(arg(args, 1), words.len())?].quad;
    if !quad.iter().all(|n| n.is_finite()) {
        return Err(error("invalid word coordinates"));
    }
    let coords = JsArray::from_iter(quad.map(JsValue::from), ctx);
    Ok(JsArray::from_iter([coords.into()], ctx).into())
}
