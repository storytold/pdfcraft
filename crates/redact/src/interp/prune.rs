use super::{
    DecodeBudget, Dict, Document, HashMap, HashSet, MAX_DEPTH, Matrix, Metrics, ObjRef, Object, Op, Pieces, Rc, RedactError, Scope, is_vertical, num,
    overlaps, page_streams, res_dict, type3_glyph_shift,
};

fn resolve(doc: &Document, obj: &Object) -> Object {
    let mut cur = obj.clone();
    for _ in 0..16 {
        let Object::Ref(r) = cur else { break };
        cur = (*doc.get(r)).clone();
    }
    cur
}

fn target_ref(doc: &Document, obj: &Object) -> Option<ObjRef> {
    let mut cur = obj.as_ref()?;
    for _ in 0..16 {
        match &*doc.get(cur) {
            Object::Ref(next) => cur = *next,
            _ => return Some(cur),
        }
    }
    None
}

fn dict_name(doc: &Document, d: &Dict, key: &[u8]) -> Option<Vec<u8>> {
    d.get(key).and_then(|v| resolve(doc, v).as_name().map(<[u8]>::to_vec))
}

fn matches_retired(doc: &Document, value: &Object, retired: &[Object]) -> bool {
    retired.contains(value) || target_ref(doc, value).is_some_and(|r| retired.iter().any(|item| target_ref(doc, item) == Some(r)))
}

/// Drop every `replaced` name of the XObject resources `xo` that the rewritten `content` no
/// longer draws, so a full-rewrite save stops reaching the original image or form it named. A
/// name still drawn is kept: by a surviving `Do` (the same image shown again outside a mark), or
/// by a form without /Resources of its own, which draws through `xo` too. Such forms are read
/// within `budget`, what is left of the page's allowance ([`resource_ops`]). Fails, as the cleanup
/// of the fonts and properties these forms draw with does, when that can't be told: such a form
/// doesn't decode (an image codec or a /Filter it can't run, say) or runs past `budget` (for the
/// fonts' cleanup, an allowance of its own when no Type 3 font is listed), the walk passes
/// 2,000,000 operators, or the parser can't read all of such a form or of `content`.
/// Corrupt data in such a form is read, tolerantly, up to the damage, which may be nothing.
pub(crate) fn prune(doc: &Document, budget: &mut DecodeBudget, xo: &mut Dict, replaced: &[Vec<u8>], content: &[Vec<u8>]) -> Result<(), RedactError> {
    if replaced.is_empty() {
        return Ok(());
    }
    let res = Dict::from_iter([(b"XObject".to_vec(), Object::Dict(xo.clone()))]);
    let ops = resource_ops(doc, budget, &res, content)?;
    let drawn: HashSet<&[u8]> = ops.iter().filter(|op| op.is("Do")).filter_map(Op::last_name).collect();
    for n in replaced {
        if !drawn.contains(n.as_slice()) {
            xo.remove(n);
        }
    }
    Ok(())
}

/// The XObject names of the resource dictionary `xo` that `content` draws: directly, or through
/// a form that has no /Resources of its own (such a form draws through its caller's). Each such
/// form is read once, however many names are asked about, with its `/DecodeParms` given by
/// reference. The flag says whether some of what `content` draws could not be read (a form that
/// will not decode, or nesting past the limit), so a name missing from the set may still be drawn.
/// Operators are read one at a time, since only the `Do`s matter: no stream's are held whole, and
/// each form is decoded only in its turn.
fn names_content_draws(doc: &Document, content: &[Vec<u8>], xo: &Dict) -> (HashSet<Vec<u8>>, bool) {
    let mut drawn = HashSet::new();
    let mut seen = HashSet::new();
    let joined = Pieces::join(content);
    // What is still to read, each with its depth: `content` itself (`None`), then the forms it draws.
    let mut pending: Vec<(Option<ObjRef>, usize)> = vec![(None, 0)];
    // A form that will not decode makes the answer uncertain, but it does not stop the forms
    // already queued from being read: a name drawn only inside one of those need not be unknown.
    let mut unknown = false;
    while let Some((form, depth)) = pending.pop() {
        let data = match form {
            None => std::borrow::Cow::Borrowed(joined.data()),
            Some(r) => {
                let obj = doc.get(r);
                let Object::Stream(s) = &*obj else { continue };
                match doc.with_direct_parms(s).decoded() {
                    Ok(data) => std::borrow::Cow::Owned(data),
                    Err(_) => {
                        unknown = true;
                        continue;
                    }
                }
            }
        };
        for op in pdfcraft_content::ops(&data).filter(|op| op.is("Do")) {
            let Some(n) = op.last_name() else { continue };
            if !drawn.insert(n.to_vec()) {
                continue;
            }
            let Some(r) = xo.get(n).and_then(|v| target_ref(doc, v)) else { continue };
            let obj = doc.get(r);
            let Object::Stream(s) = &*obj else { continue };
            // A /Resources that isn't a dictionary (null, or a missing object) is no resources of
            // its own, as for `resource_ops` and the interpreter.
            if dict_name(doc, &s.dict, b"Subtype").as_deref() != Some(b"Form")
                || s.dict.get(b"Resources").is_some_and(|r| resolve(doc, r).as_dict().is_some())
                || !seen.insert(r)
            {
                continue;
            }
            if depth < MAX_DEPTH {
                pending.push((Some(r), depth + 1));
            } else {
                unknown = true;
            }
        }
    }
    (drawn, unknown)
}

/// Whether any of `drawn` (from [`names_content_draws`]) draws `name`: `None` when none is known to and
/// one could not be read in full.
fn any_draws(drawn: &[(HashSet<Vec<u8>>, bool)], name: &[u8]) -> Option<bool> {
    if drawn.iter().any(|(names, _)| names.contains(name)) {
        Some(true)
    } else if drawn.iter().any(|(_, unknown)| *unknown) {
        None
    } else {
        Some(false)
    }
}

/// Every page-tree node with a /Resources of its own, and the pages that draw through it (the
/// nearest such node above a page, or the page itself). Cycles are cut as in
/// `pdfcraft_model::pages`. The flag is false when a node was reached twice (listed under two
/// parents, or in a cycle) or the walk stopped early: a page may then draw through a holder it
/// isn't listed under.
fn resource_holders(doc: &Document) -> (Vec<(ObjRef, Vec<ObjRef>)>, bool) {
    let mut holders: Vec<(ObjRef, Vec<ObjRef>)> = Vec::new();
    let mut whole = true;
    let Some(top) =
        doc.root().and_then(|root| resolve(doc, &Object::Ref(root)).as_dict().and_then(|d| d.get(b"Pages")).and_then(|p| target_ref(doc, p)))
    else {
        return (holders, whole);
    };
    let mut seen = HashSet::new();
    let mut stack: Vec<(ObjRef, Option<usize>)> = vec![(top, None)];
    while let Some((node, mut holder)) = stack.pop() {
        if !seen.insert(node) || seen.len() > 1_000_000 {
            whole = false;
            continue;
        }
        let obj = doc.get(node);
        let Some(d) = obj.as_dict() else { continue };
        if d.contains(b"Resources") {
            holders.push((node, Vec::new()));
            holder = Some(holders.len() - 1);
        }
        let kind = dict_name(doc, d, b"Type");
        let is_pages = kind.as_deref() == Some(b"Pages") || (d.contains(b"Kids") && kind.as_deref() != Some(b"Page"));
        if is_pages {
            let kids = d.get(b"Kids").and_then(|k| resolve(doc, k).as_array().cloned()).unwrap_or_default();
            stack.extend(kids.iter().filter_map(|k| target_ref(doc, k)).map(|k| (k, holder)));
        } else if let Some(h) = holder.and_then(|i| holders.get_mut(i)) {
            h.1.push(node);
        }
    }
    (holders, whole)
}

/// Unlink the image and form XObjects nothing draws from the page-tree resource dictionaries
/// that still name them: Delete Image and Replace Image take an image off the page but leave it
/// listed there, and so in a full-rewrite save. A name stays when anything that draws through the
/// dictionary uses it ([`names_drawn`]), and a dictionary whose use can't be told is left as it
/// is, as is every one when a page is listed twice in the page tree. A dictionary that loses an
/// entry is replaced by a private copy on its node, as in [`unlink_doomed`]. Returns how many
/// names went.
pub(crate) fn unlink_undrawn(doc: &mut Document) -> Result<usize, RedactError> {
    let index: HashMap<ObjRef, usize> = pdfcraft_model::pages(doc).iter().enumerate().map(|(i, p)| (p.obj, i)).collect();
    let (holders, whole) = resource_holders(doc);
    if !whole {
        return Ok(0);
    }
    let mut n = 0;
    for (node, users) in holders {
        let Some(mut res) = doc.get(node).as_dict().and_then(|d| d.get(b"Resources")).and_then(|r| doc.resolve(r).as_dict().cloned()) else {
            continue;
        };
        let mut xo = res_dict(doc, &res, b"XObject");
        let listed: Vec<Vec<u8>> = xo
            .iter()
            .filter(|(_, v)| {
                v.as_ref().is_some_and(|r| matches!(&*doc.get(r), Object::Stream(s) if matches!(s.dict.name(b"Subtype"), Some(b"Image" | b"Form"))))
            })
            .map(|(name, _)| name.to_vec())
            .collect();
        if listed.is_empty() {
            continue;
        }
        let mut pruned = false;
        // A form that goes may have been all that drew another name: look again while names go.
        for _ in 0..MAX_DEPTH {
            let Some(drawn) = names_drawn(doc, &res, &users, &index) else { break };
            let mut gone = 0;
            for name in listed.iter().filter(|name| !drawn.contains(*name)) {
                gone += usize::from(xo.remove(name).is_some());
            }
            if gone == 0 {
                break;
            }
            n += gone;
            pruned = true;
            res.set(b"XObject".to_vec(), Object::Dict(xo.clone()));
        }
        if pruned {
            doc.update_dict(node, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
        }
    }
    Ok(n)
}

/// Every name used with `Do` by what draws through `res`, the resource dictionary of `pages`:
/// their content, their annotations' appearances, and every form, tiling pattern, Type 3 glyph
/// and soft mask those can reach, with /Resources of their own or not. A name such a stream
/// doesn't define is looked up in the resources of whatever draws it, up to the page's, so a `Do`
/// anywhere in there may draw from `res`. Going by name keeps more than it must, never less.
/// Each stream is read once, against one budget. `None` when that can't be told: a page or
/// stream that won't decode, or the budget spent.
fn names_drawn(doc: &Document, res: &Dict, pages: &[ObjRef], index: &HashMap<ObjRef, usize>) -> Option<HashSet<Vec<u8>>> {
    let mut drawn = HashSet::new();
    let mut note = |data: &[u8]| {
        for op in pdfcraft_content::parse(data).ops.iter().filter(|op| op.is("Do")) {
            if let Some(name) = op.last_name() {
                drawn.insert(name.to_vec());
            }
        }
    };
    // Streams still to read, and resource dictionaries still to look through.
    let mut streams: Vec<ObjRef> = Vec::new();
    let mut dicts: Vec<Dict> = vec![res.clone()];
    for page in pages {
        let dict = doc.get(*page).as_dict().cloned().unwrap_or_default();
        let (_, content) = page_streams(doc, &dict, index.get(page).copied().unwrap_or(0)).ok()?;
        // One stream may end with a name its `Do` begins the next with: read them as one.
        note(Pieces::join(&content).data());
        let annots = dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
        for annot in annots {
            let ap = doc.resolve(&annot).as_dict().and_then(|a| a.get(b"AP")).map(|ap| doc.resolve(ap)).and_then(|ap| ap.as_dict().cloned());
            // Each of /N, /R and /D is an appearance, or a dictionary of them by state.
            for (_, look) in ap.unwrap_or_default().iter() {
                match look.as_ref() {
                    Some(r) if matches!(&*doc.resolve(look), Object::Stream(_)) => streams.push(r),
                    _ => streams.extend(doc.resolve(look).as_dict().into_iter().flat_map(|states| states.iter().filter_map(|(_, v)| v.as_ref()))),
                }
            }
        }
    }
    let mut budget = DecodeBudget::page();
    let mut read = HashSet::new();
    let mut looked = 0;
    loop {
        while let Some(dict) = dicts.get(looked) {
            let (found, fonts) = drawn_through(doc, dict);
            looked += 1;
            streams.extend(found);
            // Type 3 fonts' own resources, each look charged like a form so fonts naming each
            // other can't go round for ever.
            for font_res in fonts {
                if !budget.enter_form() {
                    return None;
                }
                dicts.push(font_res);
            }
        }
        let Some(r) = streams.pop() else { break };
        if !read.insert(r) {
            continue;
        }
        let obj = doc.resolve(&Object::Ref(r));
        let Object::Stream(s) = &*obj else { continue };
        if !budget.enter_form() {
            return None;
        }
        note(&budget.decode_strict(doc, s).ok()?);
        if let Some(own) = s.dict.get(b"Resources").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()) {
            dicts.push(own);
        }
    }
    Some(drawn)
}

/// The content streams the resource dictionary `res` lists: its form XObjects, its tiling
/// patterns, its Type 3 fonts' glyph procedures and its soft masks' groups. Then the /Resources
/// of those Type 3 fonts, which their glyphs look names up in first. An object that holds only a
/// reference stands for what it names, as the renderer reads it.
fn drawn_through(doc: &Document, res: &Dict) -> (Vec<ObjRef>, Vec<Dict>) {
    let is_stream = |r: &ObjRef| matches!(&*doc.resolve(&Object::Ref(*r)), Object::Stream(_));
    let mut found: Vec<ObjRef> = Vec::new();
    let mut fonts: Vec<Dict> = Vec::new();
    for (_, x) in res_dict(doc, res, b"XObject").iter() {
        found.extend(x.as_ref().filter(|_| matches!(&*doc.resolve(x), Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Form"))));
    }
    for (_, p) in res_dict(doc, res, b"Pattern").iter() {
        found.extend(p.as_ref().filter(|_| matches!(&*doc.resolve(p), Object::Stream(s) if s.dict.int(b"PatternType") == Some(1))));
    }
    for (_, f) in res_dict(doc, res, b"Font").iter() {
        let font = doc.resolve(f);
        let Some(font) = font.as_dict().filter(|f| f.name(b"Subtype") == Some(b"Type3")) else { continue };
        let procs = font.get(b"CharProcs").map(|c| doc.resolve(c)).and_then(|c| c.as_dict().cloned()).unwrap_or_default();
        found.extend(procs.iter().filter_map(|(_, v)| v.as_ref()).filter(is_stream));
        fonts.extend(font.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()));
    }
    for (_, g) in res_dict(doc, res, b"ExtGState").iter() {
        let gs = doc.resolve(g);
        let mask = gs.as_dict().and_then(|g| g.get(b"SMask")).map(|m| doc.resolve(m));
        found.extend(mask.as_ref().and_then(|m| m.as_dict()).and_then(|m| m.reference(b"G")).filter(is_stream));
    }
    (found, fonts)
}

/// Unlink the XObjects a rewrite dropped or replaced (`doomed`) from every page-tree resource
/// dictionary that still names them. The rewritten page has its own pruned /Resources, but the
/// originals stay reachable, and so stay in a full-rewrite save, when:
/// - the page inherited its /Resources from a /Pages node, which still lists them;
/// - several pages share one resource dictionary, and another page still refers to it;
/// - a form without /Resources drew them through the page's dictionary.
///
/// An entry goes unless a page that draws through that dictionary still draws the name (the same
/// image shown on another page, or again outside a mark). A dictionary that loses an entry is
/// replaced by a private copy on its node, so a dictionary object shared with other nodes is
/// left as it is for them. Retired properties are likewise unlinked only when none of the
/// holder's pages or inheriting forms names them. Fails closed when use cannot be determined.
/// A doomed XObject or retired property list is matched under every generation the document reads
/// it by ([`with_aliases`]).
pub(crate) fn unlink_doomed(doc: &mut Document, doomed: &[ObjRef], retired_properties: &[Object]) -> Result<(), RedactError> {
    crate::type3::unlink_type3(doc)?;
    if doomed.is_empty() && retired_properties.is_empty() {
        return Ok(());
    }
    let doomed = with_aliases(doc, doomed);
    let retired_properties = &with_property_aliases(doc, retired_properties);
    let (holders, _) = resource_holders(doc);
    let index: HashMap<ObjRef, usize> = pdfcraft_model::pages(doc).iter().enumerate().map(|(i, p)| (p.obj, i)).collect();
    let holder_nodes: Vec<ObjRef> = holders.iter().map(|(node, _)| *node).collect();
    for (node, users) in holders {
        let Some(mut res) = doc.get(node).as_dict().and_then(|d| d.get(b"Resources")).and_then(|r| resolve(doc, r).as_dict().cloned()) else {
            continue;
        };
        let mut xo = res_dict(doc, &res, b"XObject");
        let names: Vec<Vec<u8>> =
            xo.iter().filter(|(_, v)| target_ref(doc, v).is_some_and(|r| doomed.contains(&r))).map(|(n, _)| n.to_vec()).collect();
        let properties = res_dict(doc, &res, b"Properties");
        let property_names: Vec<Vec<u8>> =
            properties.iter().filter(|(_, v)| matches_retired(doc, v, retired_properties)).map(|(n, _)| n.to_vec()).collect();
        if names.is_empty() && property_names.is_empty() {
            continue;
        }
        let mut contents = Vec::with_capacity(users.len());
        // Which page each content is, where the page tree lists it.
        let mut numbers = Vec::with_capacity(users.len());
        for user in &users {
            let page = doc.get(*user).as_dict().cloned().unwrap_or_default();
            let at = index.get(user).copied();
            // A page whose content cannot be read may still draw the name: fail closed.
            contents.push(page_streams(doc, &page, at.unwrap_or(0))?.1);
            numbers.push(at.map(|at| at + 1));
        }
        let mut pruned = false;
        // What each page draws through this dictionary, worked out once for all the names.
        let drawn: Vec<_> =
            if names.is_empty() { Vec::new() } else { contents.iter().map(|content| names_content_draws(doc, content, &xo)).collect() };
        for n in names {
            match any_draws(&drawn, &n) {
                Some(true) => {}
                Some(false) => {
                    xo.remove(&n);
                    pruned = true;
                }
                // A page sharing these resources draws through them forms that can't all be read.
                None => {
                    let reason = "a form it draws through resources shared with what was removed can't all be read".to_string();
                    let page = drawn.iter().zip(&numbers).find(|((_, unknown), _)| *unknown).and_then(|(_, page)| *page);
                    return Err(match page {
                        Some(page) => RedactError::PageRefused { page, reason },
                        None => RedactError::Refused(reason),
                    });
                }
            }
        }
        if pruned {
            res.set(b"XObject".to_vec(), Object::Dict(xo));
        }
        pruned |= prune_retired_properties(doc, &mut res, &property_names, &contents, &numbers)?;
        if pruned {
            doc.update_dict(node, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
        }
    }
    // A surviving form can own the same old resource dictionary as a rewritten page. Its
    // unused descriptions and doomed XObjects remain reachable too, even after every page
    // holder is cleaned.
    unlink_from_forms(doc, &holder_nodes, &doomed, retired_properties)?;
    Ok(())
}

/// `refs`, and every other reference that reads the same object: in a repaired file whose
/// cross-reference row and object header give different generations, cos reads the object under
/// either (#1143), so a resource may name it under the one the redaction didn't see. A generation
/// the document doesn't accept for that number reads as null and names nothing, so it isn't added.
fn with_aliases(doc: &Document, refs: &[ObjRef]) -> HashSet<ObjRef> {
    let mut all = HashSet::with_capacity(refs.len());
    for r in refs {
        all.insert(*r);
        let accepted = doc.accepted_generations(r.num);
        if accepted.contains(&r.generation) {
            all.extend(accepted.into_iter().map(|generation| ObjRef::new(r.num, generation)));
        }
    }
    all
}

/// `retired`, and for each reference among them the same reference under every other generation
/// the document reads its object by ([`with_aliases`]), so a resource naming a removed property
/// list under its other generation is matched too.
fn with_property_aliases(doc: &Document, retired: &[Object]) -> Vec<Object> {
    let mut all = retired.to_vec();
    for value in retired {
        if let Object::Ref(r) = value {
            for alias in with_aliases(doc, &[*r]) {
                let alias = Object::Ref(alias);
                if !all.contains(&alias) {
                    all.push(alias);
                }
            }
        }
    }
    all
}

/// Retire only properties removed from a rewritten scope, preserving names still used by any
/// content sharing this holder. Different pages' streams must never be concatenated together.
/// `pages` are the (1-based) pages whose content `contents` are, in order, named when theirs
/// refuses; a form's content has none, nor a page the page tree doesn't list.
fn prune_retired_properties(
    doc: &Document,
    res: &mut Dict,
    names: &[Vec<u8>],
    contents: &[Vec<Vec<u8>>],
    pages: &[Option<usize>],
) -> Result<bool, RedactError> {
    if names.is_empty() {
        return Ok(false);
    }
    let mut used = HashSet::new();
    for (i, content) in contents.iter().enumerate() {
        // Each is one page's content or one form's, with the allowance of a page.
        let ops = resource_ops(doc, &mut DecodeBudget::page(), res, content).map_err(|e| match pages.get(i).copied().flatten() {
            Some(page) => e.on_page(page),
            None => e,
        })?;
        for op in ops {
            if matches!(op.op.as_slice(), b"BDC" | b"DP")
                && let Some(name) = op.last_name()
            {
                used.insert(name.to_vec());
            }
        }
    }
    let mut properties = res_dict(doc, res, b"Properties");
    let mut pruned = false;
    for name in names {
        if !used.contains(name) {
            pruned |= properties.remove(name).is_some();
        }
    }
    if pruned {
        if properties.is_empty() {
            res.remove(b"Properties");
        } else {
            res.set(b"Properties".to_vec(), Object::Dict(properties));
        }
    }
    Ok(pruned)
}

/// Unlink retired properties and `doomed` XObjects from the resources of the forms reachable from
/// the page-tree `holders`, each unless the form's own content (or a form inheriting its
/// resources) still uses the name. Fails closed when that cannot be determined.
fn unlink_from_forms(doc: &mut Document, holders: &[ObjRef], doomed: &HashSet<ObjRef>, retired: &[Object]) -> Result<(), RedactError> {
    if retired.is_empty() && doomed.is_empty() {
        return Ok(());
    }
    let mut pending: Vec<Dict> = holders
        .iter()
        .filter_map(|r| doc.get(*r).as_dict().and_then(|d| d.get(b"Resources")).and_then(|r| resolve(doc, r).as_dict().cloned()))
        .collect();
    let mut seen = HashSet::new();
    while let Some(resources) = pending.pop() {
        for (_, value) in res_dict(doc, &resources, b"XObject").iter() {
            let Some(reference) = target_ref(doc, value) else { continue };
            if !seen.insert(reference) {
                continue;
            }
            if seen.len() > 1_000_000 {
                return Err(RedactError::Refused("the forms the document's resources draw are more than can be followed".into()));
            }
            let object = doc.get(reference);
            let Object::Stream(form) = &*object else { continue };
            if dict_name(doc, &form.dict, b"Subtype").as_deref() != Some(b"Form") {
                continue;
            }
            let Some(mut res) = form.dict.get(b"Resources").and_then(|r| resolve(doc, r).as_dict().cloned()) else { continue };
            let names: Vec<Vec<u8>> = res_dict(doc, &res, b"Properties")
                .iter()
                .filter(|(_, value)| matches_retired(doc, value, retired))
                .map(|(name, _)| name.to_vec())
                .collect();
            let mut xo = res_dict(doc, &res, b"XObject");
            let doomed_names: Vec<Vec<u8>> =
                xo.iter().filter(|(_, v)| target_ref(doc, v).is_some_and(|r| doomed.contains(&r))).map(|(n, _)| n.to_vec()).collect();
            if names.is_empty() && doomed_names.is_empty() {
                pending.push(res);
                continue;
            }
            let data = doc.with_direct_parms(form).decoded()?;
            let mut pruned = prune_doomed_xobjects(doc, std::slice::from_ref(&data), &mut xo, &doomed_names)?;
            if pruned {
                res.set(b"XObject".to_vec(), Object::Dict(xo));
            }
            pruned |= prune_retired_properties(doc, &mut res, &names, &[vec![data]], &[])?;
            if pruned {
                doc.update_dict(reference, |d| d.set(b"Resources".to_vec(), Object::Dict(res.clone())))?;
            }
            pending.push(res);
        }
    }
    Ok(())
}

fn prune_doomed_xobjects(doc: &Document, content: &[Vec<u8>], xo: &mut Dict, doomed_names: &[Vec<u8>]) -> Result<bool, RedactError> {
    let mut pruned = false;
    if doomed_names.is_empty() {
        return Ok(false);
    }
    let drawn = [names_content_draws(doc, content, xo)];
    for name in doomed_names {
        match any_draws(&drawn, name) {
            Some(true) => {}
            Some(false) => pruned |= xo.remove(name).is_some(),
            None => {
                return Err(RedactError::Refused("a form that may still draw what was removed draws forms that can't all be read".into()));
            }
        }
    }
    Ok(pruned)
}

/// The clip that hides everything inside each region: one even-odd clip per region (a big
/// rectangle with the region cut out), in the current user space. Returns `None` when the CTM
/// can't be inverted (nothing is painted then anyway).
pub(super) fn clip_out(rects: &[[f64; 4]], ctm: &Matrix, around: [f64; 4]) -> Option<Vec<Op>> {
    let inv = ctm.invert()?;
    let mut ops = Vec::new();
    let big = [around[0] - 10.0, around[1] - 10.0, around[2] + 10.0, around[3] + 10.0];
    for r in rects.iter().filter(|r| overlaps(**r, around, 0.0)) {
        let outer = [(big[0], big[1]), (big[2], big[1]), (big[2], big[3]), (big[0], big[3])];
        let inner = [(r[0], r[1]), (r[0], r[3]), (r[2], r[3]), (r[2], r[1])];
        for poly in [outer, inner] {
            for (k, (x, y)) in poly.iter().enumerate() {
                let (u, v) = inv.apply(*x, *y);
                ops.push(Op::new(if k == 0 { "m" } else { "l" }, vec![num(u), num(v)]));
            }
            ops.push(Op::new("h", vec![]));
        }
        ops.push(Op::new("W*", vec![]));
        ops.push(Op::new("n", vec![]));
    }
    Some(ops)
}

/// The operators of `content`, and of every form without /Resources of its own that it draws
/// through `res`, nested ones too: what draws with these resources. Each such form is read once,
/// with its `/DecodeParms` given by reference, its decoded bytes charged to `budget`, so the
/// cleanups of one page that walk the same forms spend one allowance between them (all but the
/// fonts' cleanup when no Type 3 font is listed, which has one of its own). An error
/// when that can't all be read: the parser can't read all of `content` or of such a form, the walk
/// passes 2,000,000 operators, or such a form doesn't decode or runs past `budget`. Operators are
/// read one at a time, so the walk stops at one past the limit rather than holding them all.
pub(crate) fn resource_ops(doc: &Document, budget: &mut DecodeBudget, res: &Dict, content: &[Vec<u8>]) -> Result<Vec<Op>, RedactError> {
    const MAX_OPS: usize = 2_000_000;
    let joined = Pieces::join(content);
    let mut read = pdfcraft_content::ops(joined.data());
    let mut ops: Vec<Op> = read.by_ref().take(MAX_OPS + 1).collect();
    // Under the limit the reader ran to the end, so `skipped` counts all of it.
    if read.skipped() > 0 || ops.len() > MAX_OPS {
        return Err(RedactError::Refused(
            "content that draws with its resources has bytes that can't be read, or more than 2,000,000 operators".into(),
        ));
    }
    let xobjects = res_dict(doc, res, b"XObject");
    let mut seen = HashSet::new();
    let mut cursor = 0;
    while let Some(op) = ops.get(cursor) {
        if op.is("Do")
            && let Some(r) = op.last_name().and_then(|n| xobjects.get(n)).and_then(|v| target_ref(doc, v))
            && seen.insert(r)
            && let Object::Stream(s) = &*doc.get(r)
            && dict_name(doc, &s.dict, b"Subtype").as_deref() == Some(b"Form")
            && s.dict.get(b"Resources").is_none_or(|r| resolve(doc, r).as_dict().is_none())
        {
            // Past what the page may read where the budget refused it; a form that doesn't decode
            // says why.
            let refused = budget.refused();
            let data = budget
                .decode(&doc.with_direct_parms(s))
                .map_err(|e| if budget.refused() > refused { RedactError::past_allowance(e) } else { e.into() })?;
            let mut read = pdfcraft_content::ops(&data);
            ops.extend(read.by_ref().take((MAX_OPS + 1).saturating_sub(ops.len())));
            // `seen` gains at most one form for each `Do` in `ops`, so this bounds it too.
            if ops.len() > MAX_OPS || read.skipped() > 0 {
                return Err(RedactError::Refused(
                    "a form without resources of its own has bytes that can't be read, or takes what draws with those resources past 2,000,000 operators".into(),
                ));
            }
        }
        cursor += 1;
    }
    Ok(ops)
}

pub(crate) fn prune_properties(doc: &Document, budget: &mut DecodeBudget, res: &mut Dict, content: &[Vec<u8>]) -> Result<Vec<Object>, RedactError> {
    let mut properties = res_dict(doc, res, b"Properties");
    if properties.is_empty() {
        return Ok(Vec::new());
    }
    let mut retired = Vec::new();
    let ops = resource_ops(doc, budget, res, content)?;
    let names: Vec<Vec<u8>> = properties.iter().map(|(n, _)| n.to_vec()).collect();
    for name in names {
        if !ops.iter().any(|op| matches!(op.op.as_slice(), b"BDC" | b"DP") && op.last_name() == Some(&name))
            && let Some(value) = properties.remove(&name)
        {
            retired.push(value);
        }
    }
    if properties.is_empty() {
        res.remove(b"Properties");
    } else {
        res.set(b"Properties".to_vec(), Object::Dict(properties));
    }
    Ok(retired)
}

pub(super) fn prune_form_resources(doc: &Document, budget: &mut DecodeBudget, res: &mut Dict, content: &[Vec<u8>]) -> Result<(), RedactError> {
    let ops = resource_ops(doc, budget, res, content)?;
    let mut xo = res_dict(doc, res, b"XObject");
    let names: Vec<Vec<u8>> = xo.iter().map(|(n, _)| n.to_vec()).collect();
    for name in names {
        if !ops.iter().any(|op| op.is("Do") && op.last_name() == Some(&name)) {
            xo.remove(&name);
        }
    }
    res.set(b"XObject".to_vec(), Object::Dict(xo));
    Ok(())
}

/// What an ExtGState's `/Font` sets: metrics, vertical writing, size and a Type 3 font matrix's skew and translation.
pub(super) type ExtGStateFont = (Rc<Metrics>, bool, f64, Option<Matrix>);

/// The font, writing direction and size an ExtGState's `/Font [font size]` entry sets, as `Tf`
/// would (ISO 32000-2 §8.4.5); `None` when `name` sets no font. The metrics are cached apart from
/// the fonts `Tf` names, so an ExtGState name can never be taken for a font resource name (a name
/// can hold any byte, `#00` included).
pub(super) fn extgstate_font(
    doc: &Document,
    scope: &mut Scope<'_>,
    ext_gstates: &Dict,
    name: &[u8],
    fallback: &Rc<Metrics>,
) -> Option<ExtGStateFont> {
    let state = doc.resolve(ext_gstates.get(name)?).as_dict().cloned()?;
    let entry = doc.resolve(state.get(b"Font")?).as_array().cloned()?;
    let [font, size] = entry.as_slice() else { return None };
    let size = doc.resolve(size).as_f64()?;
    let (metrics, vertical, _, glyph_shift) = match scope.gs_fonts.get(name) {
        Some(f) => f.clone(),
        None => {
            let font_dict = doc.resolve(font).as_dict().cloned();
            let m = font_dict.as_ref().map(|d| Rc::new(Metrics::from_dict(doc, d))).unwrap_or_else(|| fallback.clone());
            let f = (m, font_dict.as_ref().is_some_and(|d| is_vertical(doc, d)), false, font_dict.as_ref().and_then(|d| type3_glyph_shift(doc, d)));
            scope.gs_fonts.insert(name.to_vec(), f.clone());
            f
        }
    };
    Some((metrics, vertical, size, glyph_shift))
}

/// Drop every `/Pattern` entry this scope saw selected but no surviving painting operator drew
/// with. The `scn` that selected it stays in the content, so the page names a pattern its
/// resources no longer hold; nothing surviving paints with that colour, and
/// `a_page_whose_pruned_pattern_is_still_selected_renders` pins that the page still renders and
/// that operators after the stale selector still draw. A pattern's cell is a content stream of its own which
/// this pass does not enter, so a pattern whose only painting was redacted would otherwise keep
/// its drawing -- text included -- in the saved file (#3647). A pattern some surviving paint
/// still uses, or one the scope never saw, is left alone.
/// `/Pattern` may be an indirect object like any other value, so it is resolved: reading the
/// reference itself as a dictionary found none and pruned nothing, leaving the cell in the file.
/// What is written back is a dictionary of this page's own, so pruning never reaches through a
/// `/Pattern` dictionary another page shares. The pattern objects dropped are added to `pruned`,
/// for [`unlink_pruned_patterns`].
pub(crate) fn prune_patterns(doc: &Document, res: &mut Dict, seen: &[Vec<u8>], painted: &[Vec<u8>], pruned: &mut Vec<ObjRef>) -> usize {
    let Some(mut pat) = res.get(b"Pattern").map(|p| doc.resolve(p)).and_then(|p| p.as_dict().cloned()) else { return 0 };
    let mut dropped = 0;
    for n in seen {
        if !painted.contains(n)
            && let Some(value) = pat.get(n)
        {
            // Every object along the reference chain: a name can lead to a reference-valued
            // object whose value is the cell, and the cell is what must not stay reachable.
            let mut next = value.as_ref();
            for _ in 0..MAX_DEPTH {
                let Some(reference) = next else { break };
                pruned.push(reference);
                next = match &*doc.get(reference) {
                    Object::Ref(r) => Some(*r),
                    _ => None,
                };
            }
            pat.remove(n);
            dropped += 1;
        }
    }
    if dropped > 0 {
        if pat.is_empty() {
            res.remove(b"Pattern");
        } else {
            res.set(b"Pattern".to_vec(), Object::Dict(pat));
        }
    }
    dropped
}

/// Unlink the patterns a page's rewrite pruned (`pruned`) from page-tree nodes whose
/// `/Resources` no page inherits any more: a full save keeps whatever Root still reaches, so a
/// `/Pages` node above the page that still names the cell would keep it in the file. That happens
/// when the page's nearest holder was retired but a holder further up, which it shadowed, still
/// names the pattern. A holder some page still inherits from is left alone; whatever stays
/// reachable is checked by `pattern_guard`, which refuses a retained cell it cannot prove safe.
/// When any node's `/Parent` disagrees with where the `/Kids` tree puts it (or the root has
/// one), which holder a page inherits from is ambiguous and a node may be reached only through
/// `/Parent`, so nothing is unlinked and the guard, which follows `/Parent` too, decides.
pub(crate) fn unlink_pruned_patterns(doc: &mut Document, pruned: &[ObjRef]) -> Result<(), RedactError> {
    if pruned.is_empty() {
        return Ok(());
    }
    let pruned: HashSet<ObjRef> = pruned.iter().copied().collect();
    let Some(top) = doc.root().and_then(|root| doc.get(root).as_dict().and_then(|d| d.reference(b"Pages"))) else { return Ok(()) };
    // Every node with a /Resources of its own, and whether any page inherits from it (it is the
    // nearest holder above a page, or the page itself). Cycles are cut as in `unlink_doomed`.
    let mut holders: Vec<(ObjRef, bool)> = Vec::new();
    let mut seen = HashSet::new();
    let mut consistent = true;
    let mut stack: Vec<(ObjRef, Option<ObjRef>, Option<usize>)> = vec![(top, None, None)];
    seen.insert(top);
    while let Some((node, parent, mut holder)) = stack.pop() {
        let obj = doc.get(node);
        let Some(d) = obj.as_dict() else { continue };
        // Every node's /Parent must be the node /Kids reached it from, and the root has none.
        // A node reached only through a /Parent link is then impossible here; when the links
        // disagree, the guard inspects every node they reach instead. A /Parent that is not a
        // reference (a direct dictionary, written inline by a full save) never agrees.
        let agrees = match d.get(b"Parent") {
            None => parent.is_none(),
            Some(Object::Ref(r)) => Some(*r) == parent,
            Some(_) => false,
        };
        if !agrees {
            consistent = false;
            break;
        }
        if d.contains(b"Resources") {
            holders.push((node, false));
            holder = Some(holders.len() - 1);
        }
        let is_pages = d.name(b"Type") == Some(b"Pages") || (d.contains(b"Kids") && d.name(b"Type") != Some(b"Page"));
        if is_pages {
            // Borrowed, not copied: a /Kids array can be shared by many hostile nodes.
            let kids_object = d.get(b"Kids").map(|k| doc.resolve(k));
            for kid in kids_object.as_deref().and_then(Object::as_array).into_iter().flatten().filter_map(Object::as_ref) {
                // A node reached twice (a shared /Kids entry or a cycle) has a /Parent that agrees
                // with at most one of the nodes above it.
                if !seen.insert(kid) || seen.len() > 1_000_000 {
                    consistent = false;
                    break;
                }
                stack.push((kid, Some(node), holder));
            }
            if !consistent {
                break;
            }
        } else if let Some(h) = holder.and_then(|i| holders.get_mut(i)) {
            h.1 = true;
        }
    }
    if !consistent {
        return Ok(());
    }
    for (node, inherited) in holders {
        if inherited {
            continue;
        }
        let Some(mut res) = doc.get(node).as_dict().and_then(|d| d.get(b"Resources")).and_then(|r| doc.resolve(r).as_dict().cloned()) else {
            continue;
        };
        let mut pat = res_dict(doc, &res, b"Pattern");
        let names: Vec<Vec<u8>> = pat.iter().filter(|(_, v)| v.as_ref().is_some_and(|r| pruned.contains(&r))).map(|(n, _)| n.to_vec()).collect();
        if names.is_empty() {
            continue;
        }
        for n in &names {
            pat.remove(n);
        }
        if pat.is_empty() {
            res.remove(b"Pattern");
        } else {
            res.set(b"Pattern".to_vec(), Object::Dict(pat));
        }
        // A private copy on this node: the dictionary object may be shared with other nodes.
        doc.update_dict(node, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfcraft_cos::Stream;

    fn test_doc() -> Document {
        Document::new_empty()
    }

    #[test]
    fn unlink_doomed_prunes_chained_xobject_refs_and_indirect_types() -> Result<(), Box<dyn std::error::Error>> {
        let mut doc = test_doc();
        let doomed_img = doc.add(Object::Stream(Stream::from_raw(Dict::new(), Vec::new())));
        let doomed_hop = doc.add(Object::Ref(doomed_img));

        let retired_prop = doc.add(Object::Dict(Dict::new()));
        let retired_hop = doc.add(Object::Ref(retired_prop));

        let form_subtype_ref = doc.add(Object::Name(b"Form".to_vec()));
        let mut form_xo = Dict::new();
        form_xo.set(b"ImDoomed".to_vec(), Object::Ref(doomed_hop));
        let mut form_props = Dict::new();
        form_props.set(b"PrRetired".to_vec(), Object::Ref(retired_hop));
        let mut form_res = Dict::new();
        form_res.set(b"XObject".to_vec(), Object::Dict(form_xo));
        form_res.set(b"Properties".to_vec(), Object::Dict(form_props));
        let mut form_dict = Dict::new();
        form_dict.set(b"Subtype".to_vec(), Object::Ref(form_subtype_ref));
        form_dict.set(b"Resources".to_vec(), Object::Dict(form_res));
        let form_ref = doc.add(Object::Stream(Stream::from_raw(form_dict, b"q Q".to_vec())));
        let form_hop = doc.add(Object::Ref(form_ref));

        let mut page_xo = Dict::new();
        page_xo.set(b"ImDoomed".to_vec(), Object::Ref(doomed_hop));
        page_xo.set(b"FmKeep".to_vec(), Object::Ref(form_hop));
        let mut page_props = Dict::new();
        page_props.set(b"PrRetired".to_vec(), Object::Ref(retired_hop));
        let mut page_res = Dict::new();
        page_res.set(b"XObject".to_vec(), Object::Dict(page_xo));
        page_res.set(b"Properties".to_vec(), Object::Dict(page_props));

        let page_type_ref = doc.add(Object::Name(b"Page".to_vec()));
        let contents_ref = doc.add(Object::Stream(Stream::from_raw(Dict::new(), b"/FmKeep Do".to_vec())));
        let pages_ref = doc.root().and_then(|r| doc.get(r).as_dict().and_then(|d| d.reference(b"Pages"))).ok_or("missing pages ref")?;
        let mut page_dict = Dict::new();
        page_dict.set(b"Type".to_vec(), Object::Ref(page_type_ref));
        page_dict.set(b"Parent".to_vec(), Object::Ref(pages_ref));
        page_dict.set(b"Resources".to_vec(), Object::Dict(page_res));
        page_dict.set(b"Contents".to_vec(), Object::Ref(contents_ref));
        let page_ref = doc.add(Object::Dict(page_dict));
        let page_hop = doc.add(Object::Ref(page_ref));

        let pages_type_ref = doc.add(Object::Name(b"Pages".to_vec()));
        doc.update_dict(pages_ref, |d| {
            d.set(b"Type".to_vec(), Object::Ref(pages_type_ref));
            d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(page_hop)]));
            d.set(b"Count".to_vec(), Object::Int(1));
        })?;

        unlink_doomed(&mut doc, &[doomed_img], &[Object::Ref(retired_prop)])?;

        let updated_page = doc.get(page_ref);
        let updated_page_res = updated_page.as_dict().and_then(|d| d.get(b"Resources")).and_then(Object::as_dict).ok_or("missing page res")?;
        let updated_page_xo = updated_page_res.get(b"XObject").and_then(Object::as_dict).ok_or("missing page xo")?;
        assert!(!updated_page_xo.contains(b"ImDoomed"), "chained ref to doomed XObject must be unlinked from page");
        assert!(updated_page_xo.contains(b"FmKeep"));
        assert!(!updated_page_res.contains(b"Properties"), "chained ref to retired property must be unlinked from page");

        let updated_form = doc.get(form_ref);
        let updated_form_res = updated_form.as_dict().and_then(|d| d.get(b"Resources")).and_then(Object::as_dict).ok_or("missing form res")?;
        let updated_form_xo = updated_form_res.get(b"XObject").and_then(Object::as_dict).ok_or("missing form xo")?;
        assert!(!updated_form_xo.contains(b"ImDoomed"), "chained ref to doomed XObject must be unlinked from surviving form");
        assert!(!updated_form_res.contains(b"Properties"), "chained ref to retired property must be unlinked from surviving form");
        Ok(())
    }

    #[test]
    fn resource_ops_follows_inheriting_form_with_indirect_subtype_and_chained_ref() -> Result<(), Box<dyn std::error::Error>> {
        let mut doc = test_doc();
        let form_subtype_ref = doc.add(Object::Name(b"Form".to_vec()));
        let mut form_dict = Dict::new();
        form_dict.set(b"Subtype".to_vec(), Object::Ref(form_subtype_ref));
        let form_ref = doc.add(Object::Stream(Stream::from_raw(form_dict, b"/OC /P1 BDC (inside) Tj EMC".to_vec())));
        let form_hop = doc.add(Object::Ref(form_ref));

        let mut xo = Dict::new();
        xo.set(b"Fm1".to_vec(), Object::Ref(form_hop));
        let mut props = Dict::new();
        props.set(b"P1".to_vec(), Object::Dict(Dict::new()));
        props.set(b"P2".to_vec(), Object::Dict(Dict::new()));
        let mut res = Dict::new();
        res.set(b"XObject".to_vec(), Object::Dict(xo));
        res.set(b"Properties".to_vec(), Object::Dict(props));

        let retired = prune_properties(&doc, &mut DecodeBudget::page(), &mut res, &[b"/Fm1 Do".to_vec()])?;
        assert_eq!(retired.len(), 1);
        let kept_props = res.get(b"Properties").and_then(Object::as_dict).ok_or("missing kept properties")?;
        assert!(kept_props.contains(b"P1"), "property used inside inheriting form must be kept");
        assert!(!kept_props.contains(b"P2"), "unused property must be retired");
        Ok(())
    }

    #[test]
    fn unlink_doomed_terminates_on_cyclic_page_tree_and_form_resources() -> Result<(), Box<dyn std::error::Error>> {
        let mut doc = test_doc();
        let doomed_img = doc.add(Object::Stream(Stream::from_raw(Dict::new(), Vec::new())));
        let pages_ref = doc.root().and_then(|r| doc.get(r).as_dict().and_then(|d| d.reference(b"Pages"))).ok_or("missing pages ref")?;
        doc.update_dict(pages_ref, |d| {
            d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(pages_ref)]));
        })?;
        assert!(unlink_doomed(&mut doc, &[doomed_img], &[]).is_ok());
        Ok(())
    }
}
