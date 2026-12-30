//! The opacity of one image or placed form: an `ExtGState` with `CA` and `ca` set by `gs` in a
//! `q … Q` of its own around that `Do` (ISO 32000-2 §8.4.5), and the opacity each image is drawn at.

use pdfcraft_content::Op;
use pdfcraft_cos::{Dict, Document, Object};

use crate::EditError;
use crate::images::{PageImage, page_images};
use crate::text::{content_streams, joined};

/// Names of the graphics states this module writes start with this.
const PREFIX: &str = "PCAlpha";
/// How many names past the first are tried when one is taken by a different state.
const MAX_NAME_TRIES: u32 = 64;
/// The deepest `q` nesting followed when reading opacity: the depth past which [`page_images`]
/// refuses the page, so every image it lists is read at the opacity it is drawn with.
const MAX_DEPTH: usize = 4096;
/// How many forms, nested or side by side, are read when looking for one setting its own opacity.
const MAX_FORMS_READ: usize = 64;
/// The most bytes of one form's content read when looking for its own opacity.
const MAX_FORM_BYTES: usize = 8 * 1024 * 1024;
/// Opacities closer than this are the same.
const SAME: f64 = 1e-6;

/// The fill opacity (`ca`) each of [`page_images`] is drawn at, in the same order. Read from the
/// page's own `gs` operators and resources; a soft mask or a transparency group around it is
/// not counted. Fails when `q` nests deeper than the reader follows.
pub fn image_opacities(doc: &Document, page: usize) -> Result<Vec<f64>, EditError> {
    let p = crate::images::page_of(doc, page)?;
    let ops = joined(&content_streams(doc, &p.dict)?).parse().ops;
    let states = ext_g_states(doc, &p.dict);
    let at = alpha_at(doc, &states, &ops, None)?;
    Ok(page_images(doc, page)?.iter().map(|i| at.get(&i.op).copied().unwrap_or(1.0)).collect())
}

/// Set image `img`'s opacity to `alpha` (0 transparent, 1 opaque). A second call replaces the
/// first rather than stacking; 1 removes it when the image is opaque without it. The value
/// already in effect is refused. A form without a transparency group fades each object it draws.
pub(crate) fn set_image_opacity(doc: &mut Document, page: usize, img: &PageImage, alpha: f64) -> Result<(), EditError> {
    if !(alpha.is_finite() && (0.0..=1.0).contains(&alpha)) {
        return Err(EditError::Invalid("the opacity must be a number from 0 to 1".into()));
    }
    let p = crate::images::page_of(doc, page)?;
    let all = content_streams(doc, &p.dict)?;
    crate::text::drawn_before_damage(&all, img.stream)?;
    let pieces = joined(&all);
    let ops = pieces.parse().ops;
    let hidden = crate::text::first_op_after_damage(&all, &pieces, &ops);
    if !ops.get(img.op).is_some_and(|op| op.is("Do")) {
        return Err(EditError::Invalid("the image operation is missing".into()));
    }
    let mut res = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut states = ext_g_states(doc, &p.dict);
    let drawn = ops.get(img.op).and_then(|op| op.name(0)).and_then(|n| sub_dict(doc, &res, b"XObject").get(n).map(|x| doc.resolve(x)));
    let mut budget = MAX_FORMS_READ;
    if drawn.is_some_and(|x| sets_own_opacity(doc, &x, &res, &mut budget)) {
        return Err(EditError::Invalid("the artwork sets its own opacity, which would replace the one set around it".into()));
    }
    let ours = own_state(doc, &states, &ops, img.op, hidden);
    let without = alpha_at(doc, &states, &ops, ours)?.get(&img.op).copied().unwrap_or(1.0);
    let now = alpha_at(doc, &states, &ops, None)?.get(&img.op).copied().unwrap_or(1.0);
    if (alpha - now).abs() < SAME {
        return Err(EditError::Invalid(format!("the image is already at {}% opacity", (alpha * 100.0).round())));
    }
    let gs = if (alpha - 1.0).abs() < SAME && (without - 1.0).abs() < SAME {
        None
    } else {
        let name = state_name(doc, &states, alpha)?;
        let mut s = Dict::new();
        s.set(b"Type".to_vec(), Object::name("ExtGState"));
        s.set(b"CA".to_vec(), Object::Real(alpha));
        s.set(b"ca".to_vec(), Object::Real(alpha));
        states.set(name.clone().into_bytes(), Object::Dict(s));
        Some(Op::new("gs", vec![Object::name(&name)]))
    };
    let target = img.op;
    if ours.is_none() && gs.is_some() && depth_at(&ops, target) >= MAX_DEPTH {
        return Err(EditError::Invalid("the image graphics state is too deeply nested".into()));
    }
    // Our scope removed whole when it holds nothing but `q gs Do Q`; anything else in it stays.
    let bare = ours.filter(|&at| gs.is_none() && at.checked_add(1) == Some(target) && ops.get(target.saturating_add(1)).is_some_and(|o| o.is("Q")));
    let changed = crate::text::splice(&pieces, &ops, |index| match (ours, &gs) {
        _ if bare.is_some_and(|at| at.checked_sub(1) == Some(index) || index == at || target.checked_add(1) == Some(index)) => (Vec::new(), false),
        (Some(at), Some(gs)) if index == at => (vec![gs.clone()], false),
        (Some(at), None) if index == at => (Vec::new(), false),
        // A new scope opens and closes around the drawing itself, in its own stream, so it never
        // needs to write past content that wasn't read.
        (None, Some(gs)) if index == target => match ops.get(target) {
            Some(draw) => (vec![Op::new("q", vec![]), gs.clone(), draw.clone(), Op::new("Q", vec![])], false),
            None => (Vec::new(), true),
        },
        _ => (Vec::new(), true),
    });
    let contents = crate::text::rewritten_contents(doc, &all, changed)?;
    res.set(b"ExtGState".to_vec(), Object::Dict(states));
    // The page gets its own copy of its resources; a dictionary other pages share stays as it is.
    doc.update_dict(p.obj, |d| {
        d.set(b"Contents".to_vec(), contents);
        d.set(b"Resources".to_vec(), Object::Dict(res));
    })?;
    Ok(())
}

/// The page's `ExtGState` resources, resolved into one dictionary (empty when there are none).
fn ext_g_states(doc: &Document, page: &Dict) -> Dict {
    page.get(b"Resources")
        .map(|r| doc.resolve(r))
        .and_then(|r| r.as_dict().and_then(|d| d.get(b"ExtGState").map(|g| doc.resolve(g))).and_then(|g| g.as_dict().cloned()))
        .unwrap_or_default()
}

/// Entry `key` of resource dictionary `res`, resolved (empty when absent).
fn sub_dict(doc: &Document, res: &Dict, key: &[u8]) -> Dict {
    res.get(key).map(|v| doc.resolve(v)).and_then(|v| v.as_dict().cloned()).unwrap_or_default()
}

/// Whether `xobject` is a form without a transparency group whose content, or a form it draws,
/// sets `CA` or `ca` with `gs`: that replaces the opacity set around it (ISO 32000-2 §8.4.5),
/// where a group is painted at it as a whole (§11.6.6). A form past what `budget` allows to be
/// read, or whose content can't be read, counts as one that does.
fn sets_own_opacity(doc: &Document, xobject: &Object, inherited: &Dict, budget: &mut usize) -> bool {
    let Object::Stream(s) = xobject else { return false };
    if !crate::ungroup::is_name(doc, &s.dict, b"Subtype", b"Form") || s.dict.get(b"Group").is_some() {
        return false;
    }
    let Some(left) = budget.checked_sub(1) else { return true };
    *budget = left;
    let Ok(data) = s.decoded_strict_within(MAX_FORM_BYTES) else { return true };
    let res = s.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_else(|| inherited.clone());
    let (states, xobjects) = (sub_dict(doc, &res, b"ExtGState"), sub_dict(doc, &res, b"XObject"));
    pdfcraft_content::parse(&data).ops.iter().any(|op| match op.op.as_slice() {
        b"gs" => op
            .name(0)
            .and_then(|n| states.get(n))
            .map(|st| doc.resolve(st))
            .is_some_and(|st| st.as_dict().is_some_and(|d| d.get(b"CA").is_some() || d.get(b"ca").is_some())),
        b"Do" => op.name(0).and_then(|n| xobjects.get(n)).is_some_and(|x| sets_own_opacity(doc, &doc.resolve(x), &res, budget)),
        _ => false,
    })
}

/// A name for a state with this opacity: an existing one of ours with exactly these values, else
/// one not taken. A state only close to it is not reused: rewriting it would move the opacity of
/// what else draws with it.
fn state_name(doc: &Document, states: &Dict, alpha: f64) -> Result<String, EditError> {
    let base = format!("{PREFIX}{}", (alpha * 1000.0).round() as i64);
    for k in 0..=MAX_NAME_TRIES {
        let name = if k == 0 { base.clone() } else { format!("{base}_{k}") };
        let Some(existing) = states.get(name.as_bytes()) else {
            return Ok(name);
        };
        // Reused only when it sets nothing but the opacity: it is rewritten with only these keys.
        let same = doc.resolve(existing).as_dict().is_some_and(|d| {
            let value = |key: &[u8]| d.get(key).map(|v| doc.resolve(v)).and_then(|v| v.as_f64());
            opacity_only(d) && [b"CA".as_slice(), b"ca"].iter().all(|k| value(k) == Some(alpha))
        });
        if same {
            return Ok(name);
        }
    }
    Err(EditError::Invalid("the page has too many graphics states with this name".into()))
}

/// The `gs` this module wrote for the `Do` at `target`: the operator right after the `q` of a
/// scope that holds the `Do`, paints nothing else, sets no other state over it and closes before
/// `hidden`, the first operator drawn after content that wasn't read.
fn own_state(doc: &Document, states: &Dict, ops: &[Op], target: usize, hidden: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = target;
    let mut found = None;
    // Walk out from the Do: each `q` with nothing painted between it and the Do whose matching
    // `Q` also comes with nothing else painted.
    while let Some(prev) = i.checked_sub(1) {
        i = prev;
        let op = ops.get(i)?;
        if op.is("Q") {
            depth = depth.checked_add(1)?;
        } else if op.is("q") {
            if depth == 0 {
                if is_ours(doc, states, ops.get(i.checked_add(1)?)?) && closes_alone(ops, i, target, hidden) {
                    found = Some(i.checked_add(1)?);
                }
            } else {
                depth -= 1;
            }
        } else if depth == 0 && paints(op) {
            break;
        }
    }
    found
}

/// A `gs` of a state with our name that sets nothing but the opacity, so replacing or removing
/// it changes nothing else.
fn is_ours(doc: &Document, states: &Dict, op: &Op) -> bool {
    let Some(name) = op.operands.first().and_then(|o| o.as_name()) else { return false };
    op.is("gs") && name.starts_with(PREFIX.as_bytes()) && states.get(name).is_some_and(|s| doc.resolve(s).as_dict().is_some_and(opacity_only))
}

/// Whether a graphics state sets no key but `Type`, `CA` and `ca`.
fn opacity_only(d: &Dict) -> bool {
    d.iter().all(|(k, _)| matches!(&k[..], b"Type" | b"CA" | b"ca"))
}

/// Whether the scope opened by the `q` at `open` closes before `hidden` with the `Do` at `target`
/// the only paint in it, and no `gs` other than the one after `open` sets state before the `Do`.
fn closes_alone(ops: &[Op], open: usize, target: usize, hidden: usize) -> bool {
    let mut depth = 0usize;
    let ours = open.saturating_add(1);
    for (i, op) in ops.iter().enumerate().skip(open) {
        if op.is("q") {
            depth = depth.saturating_add(1);
        } else if op.is("Q") {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return i > target && i < hidden;
            }
        } else if (i != target && paints(op)) || (op.is("gs") && i != ours && i < target) {
            return false;
        }
    }
    false
}

/// How many `q` are open at operator `target`.
fn depth_at(ops: &[Op], target: usize) -> usize {
    ops.iter().take(target).fold(0, |d: usize, op| {
        if op.is("q") {
            d.saturating_add(1)
        } else if op.is("Q") {
            d.saturating_sub(1)
        } else {
            d
        }
    })
}

fn paints(op: &Op) -> bool {
    matches!(op.op.as_slice(), b"Do" | b"Tj" | b"TJ" | b"'" | b"\"" | b"sh" | b"BI" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*")
}

/// The fill opacity in effect at each `Do`, by operator index, ignoring the `gs` at `skip`.
/// Saves nested past [`MAX_DEPTH`] are refused rather than dropped, as `page_images` refuses them.
fn alpha_at(doc: &Document, states: &Dict, ops: &[Op], skip: Option<usize>) -> Result<std::collections::BTreeMap<usize, f64>, EditError> {
    let mut out = std::collections::BTreeMap::new();
    let mut stack: Vec<f64> = Vec::new();
    let mut ca = 1.0;
    for (i, op) in ops.iter().enumerate() {
        match op.op.as_slice() {
            b"q" => {
                if stack.len() >= MAX_DEPTH {
                    return Err(EditError::Invalid("the image graphics state is too deeply nested".into()));
                }
                stack.push(ca);
            }
            b"Q" => ca = stack.pop().unwrap_or(ca),
            b"gs" if Some(i) != skip => {
                let value = op
                    .operands
                    .first()
                    .and_then(|n| n.as_name())
                    .and_then(|n| states.get(n))
                    .map(|s| doc.resolve(s))
                    .and_then(|s| s.as_dict().and_then(|d| d.get(b"ca").map(|v| doc.resolve(v)).and_then(|v| v.as_f64())));
                if let Some(v) = value.filter(|v| v.is_finite()) {
                    ca = v.clamp(0.0, 1.0);
                }
            }
            b"Do" => {
                out.insert(i, ca);
            }
            _ => {}
        }
    }
    Ok(out)
}
