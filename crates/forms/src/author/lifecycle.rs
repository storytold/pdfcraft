use super::look::redraw_field;
use super::tree::{add_to_page, attach, clash, detach, ensure_form, free_name, inherited, list_of, name_parts, top_names};
use super::{
    Dict, Document, Field, FieldKind, FormError, MIN_FIELD_SIDE, NewField, ObjRef, Object, PdfString, Widget, appearance, fields, flags, invalid,
    page_refs, rgb,
};

fn widget_dict(page: ObjRef, rect: [f64; 4]) -> Dict {
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("Annot"));
    d.set(b"Subtype".to_vec(), Object::name("Widget"));
    d.set(b"Rect".to_vec(), Object::Array(rect.iter().map(|v| Object::Real(*v)).collect()));
    d.set(b"P".to_vec(), Object::Ref(page));
    d.set(b"F".to_vec(), Object::Int(4));
    let mut mk = Dict::new();
    mk.set(b"BC".to_vec(), rgb([0.55, 0.55, 0.55]));
    mk.set(b"BG".to_vec(), rgb([1.0, 1.0, 1.0]));
    d.set(b"MK".to_vec(), Object::Dict(mk));
    let mut bs = Dict::new();
    bs.set(b"W".to_vec(), Object::Int(1));
    bs.set(b"S".to_vec(), Object::name("S"));
    d.set(b"BS".to_vec(), Object::Dict(bs));
    d
}

/// The `/Opt` of the check box or radio group `f` with `added` more buttons of the on state `state`
/// at the end of its `/Kids`. `/Opt` holds one export value per button (ISO 32000-2 Table 230), and
/// one with fewer is not read, so the export values set before would be lost. A new button exports
/// what the others of its state do, or else its state. `None` when `f` has no such `/Opt`.
fn opt_with_added(f: &Field, state: &str, added: usize) -> Option<Object> {
    let exports = f.button_exports()?;
    let same = f.widgets.iter().position(|w| w.on_state.as_deref() == Some(state));
    let export = same.and_then(|i| f.export_of(i)).unwrap_or(state);
    let all = exports.iter().map(|(e, _)| e.as_str()).chain(std::iter::repeat_n(export, added));
    Some(Object::Array(all.map(|e| Object::String(PdfString::text(e))).collect()))
}

/// Whether a new button of the on state `state` would export what another choice of `f` does: `f`
/// has an export value per button, none of its buttons has that state (so the new one exports its
/// state name, see [`opt_with_added`]), and that name is already a button's export value.
fn export_clashes(f: &Field, state: &str) -> bool {
    let Some(exports) = f.button_exports() else { return false };
    !f.widgets.iter().any(|w| w.on_state.as_deref() == Some(state)) && exports.iter().any(|(e, _)| e == state)
}

/// The `/Kids` of `field` with the widgets `added` at the end, after every one of its `widgets`: an
/// indirect array is read, and a widget found only through its `/Parent` is listed too. The added
/// ones would otherwise come before it, out of step with [`opt_with_added`].
fn kids_with_added(doc: &Document, field: ObjRef, widgets: &[Widget], added: &[ObjRef]) -> Object {
    let mut kids = list_of(doc, field, b"Kids");
    let listed: std::collections::HashSet<ObjRef> = kids.iter().filter_map(Object::as_ref).collect();
    let unlisted = widgets.iter().map(|w| w.obj).filter(|w| *w != field && !listed.contains(w));
    kids.extend(unlisted.chain(added.iter().copied()).map(Object::Ref));
    Object::Array(kids)
}

/// Add a field on `page` (0-based) in `rect` (user space). Returns its full name.
pub fn add_field(doc: &mut Document, page: usize, rect: [f64; 4], kind: &NewField, name: Option<&str>) -> Result<String, FormError> {
    let pages = page_refs(doc);
    let page_ref = *pages.get(page).ok_or_else(|| FormError::Invalid(format!("page {} does not exist", page + 1)))?;
    let rect = [rect[0].min(rect[2]), rect[1].min(rect[3]), rect[0].max(rect[2]), rect[1].max(rect[3])];
    if !rect.iter().all(|v| v.is_finite()) || rect[2] - rect[0] < MIN_FIELD_SIDE || rect[3] - rect[1] < MIN_FIELD_SIDE {
        return invalid("the field is too small");
    }
    let existing = fields(doc);
    // A radio button names its group: a new group takes that name.
    let name = match (name, kind) {
        (None, NewField::Radio { group: Some(g), .. }) => Some(g.as_str()),
        _ => name,
    };
    let name = match name.map(str::trim) {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => free_name(&existing, &top_names(doc), kind.base_name()),
    };
    let parts = name_parts(&name)?;
    let radio_group = match kind {
        NewField::Radio { group, .. } => existing.iter().find(|f| f.kind == FieldKind::Radio && Some(&f.name) == group.as_ref()).cloned(),
        _ => None,
    };
    if radio_group.is_none()
        && let Some(why) = existing.iter().find_map(|f| clash(&name, &f.name))
    {
        return invalid(why);
    }
    if let (Some(g), NewField::Radio { export, .. }) = (&radio_group, kind)
        && export_clashes(g, export)
    {
        return invalid("export value conflicts with another button choice");
    }
    let af = ensure_form(doc)?;
    let mut w = widget_dict(page_ref, rect);
    let field_name = match kind {
        NewField::Radio { group: Some(g), .. } if radio_group.is_some() => g.clone(),
        _ => name.clone(),
    };
    match kind {
        NewField::Text { multiline } => {
            w.set(b"FT".to_vec(), Object::name("Tx"));
            // Auto size (0): a fixed 12 pt is clipped in a box shorter than that (#1888).
            w.set(b"DA".to_vec(), PdfString::literal(b"/Helv 0 Tf 0 g".to_vec()));
            if *multiline {
                w.set(b"Ff".to_vec(), Object::Int(flags::MULTILINE as i64));
            }
        }
        NewField::Date => {
            w.set(b"FT".to_vec(), Object::name("Tx"));
            w.set(b"DA".to_vec(), PdfString::literal(b"/Helv 0 Tf 0 g".to_vec()));
            // Acrobat's format and keystroke actions for mm/dd/yyyy (run by its JavaScript engine).
            let js = |s: &str| {
                let mut a = Dict::new();
                a.set(b"S".to_vec(), Object::name("JavaScript"));
                a.set(b"JS".to_vec(), PdfString::literal(s.as_bytes().to_vec()));
                Object::Dict(a)
            };
            let mut aa = Dict::new();
            aa.set(b"F".to_vec(), js("AFDate_FormatEx(\"mm/dd/yyyy\");"));
            aa.set(b"K".to_vec(), js("AFDate_KeystrokeEx(\"mm/dd/yyyy\");"));
            w.set(b"AA".to_vec(), Object::Dict(aa));
        }
        NewField::CheckBox => {
            w.set(b"FT".to_vec(), Object::name("Btn"));
            w.set(b"V".to_vec(), Object::name("Off"));
            w.set(b"AS".to_vec(), Object::name("Off"));
            w.set(b"DA".to_vec(), PdfString::literal(b"/ZaDb 0 Tf 0 g".to_vec()));
        }
        NewField::Radio { export, .. } => {
            w.set(b"AS".to_vec(), Object::name("Off"));
            if export.trim().is_empty() || export == "Off" {
                return invalid("a radio button needs an export value other than Off");
            }
        }
        NewField::Combo { options, editable } | NewField::List { options, multi: editable } => {
            w.set(b"FT".to_vec(), Object::name("Ch"));
            w.set(b"DA".to_vec(), PdfString::literal(b"/Helv 12 Tf 0 g".to_vec()));
            let combo = matches!(kind, NewField::Combo { .. });
            let mut ff = 0;
            if combo {
                ff |= flags::COMBO;
                if *editable {
                    ff |= flags::EDIT;
                }
            } else if *editable {
                ff |= flags::MULTI_SELECT;
            }
            w.set(b"Ff".to_vec(), Object::Int(ff as i64));
            w.set(b"Opt".to_vec(), Object::Array(options.iter().map(|o| Object::String(PdfString::text(o))).collect()));
        }
        NewField::Button { caption } => {
            w.set(b"FT".to_vec(), Object::name("Btn"));
            w.set(b"Ff".to_vec(), Object::Int(flags::PUSH_BUTTON as i64));
            w.set(b"DA".to_vec(), PdfString::literal(b"/Helv 0 Tf 0 g".to_vec()));
            let mut mk = w.get(b"MK").and_then(|m| m.as_dict()).cloned().unwrap_or_default();
            mk.set(b"BG".to_vec(), rgb([0.86, 0.86, 0.86]));
            mk.set(b"CA".to_vec(), PdfString::text(caption));
            w.set(b"MK".to_vec(), Object::Dict(mk));
        }
        NewField::Image => {
            w.set(b"FT".to_vec(), Object::name("Btn"));
            w.set(b"Ff".to_vec(), Object::Int(flags::PUSH_BUTTON as i64));
            w.set(b"DA".to_vec(), PdfString::literal(b"/Helv 0 Tf 0 g".to_vec()));
            let mut mk = w.get(b"MK").and_then(|m| m.as_dict()).cloned().unwrap_or_default();
            // Icon only, no border or fill: the picture is the field.
            mk.remove(b"BC");
            mk.remove(b"BG");
            mk.set(b"TP".to_vec(), Object::Int(1));
            w.set(b"MK".to_vec(), Object::Dict(mk));
            let mut a = Dict::new();
            a.set(b"S".to_vec(), Object::name("JavaScript"));
            a.set(b"JS".to_vec(), PdfString::literal(b"event.target.buttonImportIcon();".to_vec()));
            w.set(b"A".to_vec(), Object::Dict(a));
        }
        NewField::Signature => {
            w.set(b"FT".to_vec(), Object::name("Sig"));
        }
    }
    let widget = doc.add(Object::Dict(w));
    match kind {
        NewField::Radio { export, .. } => {
            let group = match &radio_group {
                Some(g) => {
                    // A group of one can be its button too: that button becomes a kid, or it would
                    // no longer count as one of the group's.
                    if let [only] = g.widgets.as_slice()
                        && only.obj == g.obj
                    {
                        split_merged(doc, g, only)?;
                    }
                    g.obj
                }
                None => {
                    let mut g = Dict::new();
                    g.set(b"FT".to_vec(), Object::name("Btn"));
                    g.set(b"Ff".to_vec(), Object::Int((flags::RADIO | flags::NO_TOGGLE_TO_OFF) as i64));
                    g.set(b"V".to_vec(), Object::name("Off"));
                    g.set(b"DA".to_vec(), PdfString::literal(b"/ZaDb 0 Tf 0 g".to_vec()));
                    g.set(b"Kids".to_vec(), Object::Array(Vec::new()));
                    let g = doc.add(Object::Dict(g));
                    attach(doc, af, g, &parts)?;
                    g
                }
            };
            doc.update_dict(widget, |d| d.set(b"Parent".to_vec(), Object::Ref(group)))?;
            let opt = radio_group.as_ref().and_then(|g| opt_with_added(g, export, 1));
            let kids = kids_with_added(doc, group, radio_group.as_ref().map_or(&[][..], |g| g.widgets.as_slice()), &[widget]);
            doc.update_dict(group, |d| {
                d.set(b"Kids".to_vec(), kids);
                if let Some(opt) = opt {
                    d.set(b"Opt".to_vec(), opt);
                }
            })?;
            let w = Widget {
                obj: widget,
                page: Some(page),
                rect,
                on_state: Some(export.clone()),
                state: Some("Off".into()),
                tab: usize::MAX,
                locked: false,
                hidden: false,
                read_only: false,
                rotation: 0,
                caption: None,
                mouse_up_script: None,
                mouse_down: false,
                list: None,
                round: true,
            };
            let ap = appearance::check_box_states(doc, &w, FieldKind::Radio, export, "/ZaDb 0 Tf 0 g");
            doc.update_dict(widget, |d| d.set(b"AP".to_vec(), Object::Dict(ap)))?;
        }
        _ => attach(doc, af, widget, &parts)?,
    }
    add_to_page(doc, page_ref, widget)?;
    redraw_field(doc, &field_name)?;
    Ok(field_name)
}

/// Delete a field: its widgets leave their pages and the field leaves the form.
pub fn delete_field(doc: &mut Document, name: &str) -> Result<(), FormError> {
    let f = fields(doc).into_iter().find(|f| f.name == name).ok_or_else(|| FormError::NoSuchField(name.into()))?;
    delete_found_field(doc, f)
}

/// [`delete_field`] for the field object `obj`, when separate fields share one name.
pub fn delete_field_object(doc: &mut Document, obj: ObjRef) -> Result<(), FormError> {
    let f = fields(doc).into_iter().find(|f| f.obj == obj).ok_or_else(|| FormError::NoSuchField(format!("{obj:?}")))?;
    delete_found_field(doc, f)
}

/// Delete widget `widget` (an index into the field's widgets) of the field `name`, keeping the
/// field and its other widgets: one radio button of a group, or one copy of a duplicated field,
/// as Acrobat's Prepare Form deletes the selected one (#4609). A field with one widget is deleted
/// whole. A per-widget `/Opt` entry goes with its widget, and a check box or radio group that was
/// on through the deleted widget alone turns off.
pub fn delete_widget(doc: &mut Document, name: &str, widget: usize) -> Result<(), FormError> {
    let f = fields(doc).into_iter().find(|f| f.name == name).ok_or_else(|| FormError::NoSuchField(name.into()))?;
    let Some(w) = f.widgets.get(widget).cloned() else {
        return invalid(format!("{name} has no widget {}", widget.saturating_add(1)));
    };
    // A field merged with its widget is that widget's only one.
    if f.widgets.len() < 2 || w.obj == f.obj {
        return delete_found_field(doc, f);
    }
    let per_widget_opt = matches!(f.kind, FieldKind::CheckBox | FieldKind::Radio) && f.options.len() == f.widgets.len();
    // Turn the group off when no button left *shows* the deleted one's state: a twin with the same
    // on-state name that is currently off does not keep the choice visible.
    let on_only_here = w.on_state.as_deref().is_some_and(|on| {
        f.value.iter().any(|v| v == on) && !f.widgets.iter().enumerate().any(|(i, o)| i != widget && o.state.as_deref() == Some(on))
    });
    drop_from_pages(doc, &std::iter::once(w.obj).collect())?;
    detach(doc, w.obj)?;
    drop_from_calculation_order(doc, |r| r == w.obj)?;
    let mut d = doc.get(f.obj).as_dict().cloned().unwrap_or_default();
    let mut changed = false;
    // The field's own `/Kids` is what made the widget its: `detach` follows the widget's
    // `/Parent`, which a damaged file can leave out or point elsewhere, so the field would keep
    // a widget no page shows.
    if let Some(kids) = d.get(b"Kids").map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned())
        && kids.iter().any(|k| k.as_ref() == Some(w.obj))
    {
        d.set(b"Kids".to_vec(), Object::Array(kids.into_iter().filter(|k| k.as_ref() != Some(w.obj)).collect()));
        changed = true;
    }
    if per_widget_opt
        && let Some(opt) = d.get(b"Opt").map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned())
        && opt.len() == f.widgets.len()
    {
        let kept: Vec<Object> = opt.into_iter().enumerate().filter(|(i, _)| *i != widget).map(|(_, o)| o).collect();
        d.set(b"Opt".to_vec(), Object::Array(kept));
        changed = true;
    }
    if on_only_here && d.get(b"V").is_some() {
        d.set(b"V".to_vec(), Object::name("Off"));
        changed = true;
    }
    // The default (`/DV`, what Reset puts back) can't name a state no button has any more.
    let dv_only_here = w.on_state.as_deref().is_some_and(|on| {
        d.get(b"DV").map(|v| doc.resolve(v)).and_then(|v| v.as_name().map(<[u8]>::to_vec)).is_some_and(|dv| dv == on.as_bytes())
            && !f.widgets.iter().enumerate().any(|(i, o)| i != widget && o.on_state.as_deref() == Some(on))
    });
    if dv_only_here {
        d.set(b"DV".to_vec(), Object::name("Off"));
        changed = true;
    }
    if changed {
        doc.set(f.obj, Object::Dict(d));
    }
    Ok(())
}

fn delete_found_field(doc: &mut Document, f: Field) -> Result<(), FormError> {
    let widgets: std::collections::HashSet<ObjRef> = f.widgets.iter().map(|w| w.obj).collect();
    drop_from_pages(doc, &widgets)?;
    let mut parent = doc.get(f.obj).as_dict().and_then(|d| d.reference(b"Parent"));
    detach(doc, f.obj)?;
    // Out of the calculation order too: a `/CO` entry would keep the field, its value and its
    // widgets reachable for a full save.
    drop_from_calculation_order(doc, |r| r == f.obj || widgets.contains(&r))?;
    // An ancestor left with no kids would become a field of its own, and keep the `/V` and `/DV`
    // the deleted field inherited from it: it goes too, up the chain.
    let mut gone = std::collections::HashSet::new();
    while let Some(p) = parent.filter(|p| gone.len() < 64 && !gone.contains(p)) {
        let Some(d) = doc.get(p).as_dict().cloned() else { break };
        let empty = d.get(b"Kids").map(|o| doc.resolve(o)).and_then(|o| o.as_array().map(Vec::is_empty)) == Some(true);
        if !empty {
            break;
        }
        parent = d.reference(b"Parent");
        gone.insert(p);
        drop_from_pages(doc, &std::iter::once(p).collect())?;
        detach(doc, p)?;
    }
    drop_from_calculation_order(doc, |r| gone.contains(&r))
}

/// Take the annotations `widgets` off every page's `/Annots`, held directly or by reference.
fn drop_from_pages(doc: &mut Document, widgets: &std::collections::HashSet<ObjRef>) -> Result<(), FormError> {
    for p in page_refs(doc) {
        let Some(a) = doc.get(p).as_dict().and_then(|d| d.get(b"Annots").cloned()) else { continue };
        let list = doc.resolve(&a).as_array().cloned().unwrap_or_default();
        let kept: Vec<Object> = list.iter().filter(|o| !o.as_ref().is_some_and(|r| widgets.contains(&r))).cloned().collect();
        if kept.len() != list.len() {
            match a.as_ref() {
                Some(r) if doc.get(r).as_array().is_some() => doc.set(r, Object::Array(kept)),
                _ => doc.update_dict(p, |d| d.set(b"Annots".to_vec(), Object::Array(kept)))?,
            }
        }
    }
    Ok(())
}

/// Remove the `/CO` entries `gone` matches, whether the form and the array are held directly or
/// by reference.
pub(super) fn drop_from_calculation_order(doc: &mut Document, gone: impl Fn(ObjRef) -> bool) -> Result<(), FormError> {
    let Some(root) = doc.root() else { return Ok(()) };
    let Some(af_obj) = doc.get(root).as_dict().and_then(|d| d.get(b"AcroForm").cloned()) else { return Ok(()) };
    let Some(mut af) = doc.resolve(&af_obj).as_dict().cloned() else { return Ok(()) };
    let Some(co_obj) = af.get(b"CO").cloned() else { return Ok(()) };
    let co = doc.resolve(&co_obj).as_array().cloned().unwrap_or_default();
    let kept: Vec<Object> = co.iter().filter(|o| !o.as_ref().is_some_and(&gone)).cloned().collect();
    if kept.len() == co.len() {
        return Ok(());
    }
    match (co_obj.as_ref(), af_obj.as_ref()) {
        (Some(r), _) if doc.get(r).as_array().is_some() => doc.set(r, Object::Array(kept)),
        (_, Some(af_ref)) => doc.update_dict(af_ref, |d| d.set(b"CO".to_vec(), Object::Array(kept)))?,
        (_, None) => {
            af.set(b"CO".to_vec(), Object::Array(kept));
            doc.update_dict(root, |d| d.set(b"AcroForm".to_vec(), Object::Dict(af)))?;
        }
    }
    Ok(())
}

/// Widget-only keys: they stay with each widget when a merged field is split.
pub(super) const WIDGET_KEYS: [&[u8]; 13] =
    [b"Type", b"Subtype", b"Rect", b"P", b"AP", b"AS", b"MK", b"F", b"BS", b"Border", b"H", b"StructParent", b"A"];

/// The `/AA` triggers of a widget annotation (ISO 32000-2 §12.6.3, Table 197). The rest (`K`,
/// `F`, `V`, `C`, Table 199) belong to the field.
const WIDGET_TRIGGERS: [&[u8]; 10] = [b"E", b"X", b"D", b"U", b"Fo", b"Bl", b"PO", b"PC", b"PV", b"PI"];

/// Split additional-actions dictionary `aa` into the widget's triggers and the field's.
/// An empty half is `None`.
pub(super) fn split_triggers(aa: &Dict) -> (Option<Dict>, Option<Dict>) {
    let (mut widget, mut field) = (Dict::new(), Dict::new());
    for (k, v) in aa.iter() {
        let to = if WIDGET_TRIGGERS.contains(&k.as_slice()) { &mut widget } else { &mut field };
        to.set(k.clone(), v.clone());
    }
    let some = |d: Dict| (!d.is_empty()).then_some(d);
    (some(widget), some(field))
}

/// Keys a grid copy never takes from its source: what ties a field into the tree, names it, or
/// binds it to an XFA template node (a new layout would replace or drop a field carrying them).
const COPY_DROPS: [&[u8]; 8] = [b"Kids", b"Parent", b"T", b"NM", b"StructParent", b"PCSom", b"PCXfaNode", b"PCItems"];

/// Copy one widget into a new, independently named field on a page.
///
/// The field's current value and properties are copied, but the new field has its own value and
/// its own appearance streams. Radio groups and signature fields require special handling and are
/// not supported here.
pub fn copy_field(doc: &mut Document, name: &str, widget: usize, page: usize, rect: [f64; 4], new_name: &str) -> Result<(), FormError> {
    let all = fields(doc);
    let f = all.iter().find(|f| f.name == name).ok_or_else(|| FormError::NoSuchField(name.into()))?;
    let w = copyable_widget(f, widget)?;
    let page_ref = *page_refs(doc).get(page).ok_or_else(|| FormError::Invalid(format!("page {} does not exist", page.saturating_add(1))))?;
    let width = rect[2] - rect[0];
    let height = rect[3] - rect[1];
    if !rect.iter().all(|v| v.is_finite()) || !width.is_finite() || !height.is_finite() || width < MIN_FIELD_SIDE || height < MIN_FIELD_SIDE {
        return invalid("the field is too small");
    }
    let parts = name_parts(new_name)?;
    if let Some(why) = all.iter().find_map(|other| clash(new_name, &other.name)) {
        return invalid(why);
    }
    let mut field = copy_source(doc, f, w)?;
    for key in COPY_DROPS {
        field.remove(key);
    }
    // A check box's `/Opt` holds an export value per widget when it has one entry per widget
    // (else the on state is the export value); the copy has one widget, this one.
    if f.kind == FieldKind::CheckBox && field.contains(b"Opt") {
        match f.options.get(widget).filter(|_| f.options.len() == f.widgets.len()) {
            Some((export, _)) => field.set(b"Opt".to_vec(), Object::Array(vec![Object::String(PdfString::text(export))])),
            None => {
                field.remove(b"Opt");
            }
        }
    }
    // The appearance editor updates indirect /MK and /BS dictionaries in place. Make these
    // per-widget dictionaries direct so editing a copy cannot restyle the source or its siblings.
    for key in [&b"MK"[..], b"BS"] {
        if let Some(value) = field.get(key).filter(|v| Object::as_ref(v).is_some())
            && let Some(dict) = doc.resolve(value).as_dict().cloned()
        {
            field.set(key.to_vec(), Object::Dict(dict));
        }
    }
    own_appearance(doc, &mut field);
    field.set(b"P".to_vec(), Object::Ref(page_ref));
    field.set(b"Rect".to_vec(), Object::Array(rect.iter().map(|v| Object::Real(*v)).collect()));
    // Keep a custom appearance rather than replacing it with a generated approximation.
    // A viewer scales its appearance stream to the new widget rectangle.
    let has_appearance = field.get(b"AP").is_some_and(|o| matches!(&*doc.resolve(o), Object::Dict(d) if d.contains(b"N")));
    let af = ensure_form(doc)?;
    let copied = doc.add(Object::Dict(field));
    attach(doc, af, copied, &parts)?;
    add_to_page(doc, page_ref, copied)?;
    if !has_appearance {
        redraw_field(doc, new_name)?;
    }
    Ok(())
}

/// The widget `widget` of `f`, when [`copy_field`] can copy it: a text field, or a check box
/// whose widgets all have one on state and one export value. A widget without an on state
/// counts as a different value.
pub fn copyable_widget(f: &Field, widget: usize) -> Result<&Widget, FormError> {
    if !matches!(f.kind, FieldKind::Text | FieldKind::CheckBox) {
        return invalid("only text fields and check boxes can be copied into a grid");
    }
    if f.kind == FieldKind::CheckBox && f.widgets.len() > 1 {
        let on = f.widgets.first().and_then(|w| w.on_state.as_deref());
        let export = f.export_of(0);
        let one = on.is_some() && f.widgets.iter().enumerate().all(|(i, w)| w.on_state.as_deref() == on && f.export_of(i) == export);
        if !one {
            return invalid("a check box whose widgets export different values cannot yet be copied into a grid");
        }
    }
    f.widgets.get(widget).ok_or_else(|| FormError::Invalid(format!("{} has no widget {}", f.name, widget.saturating_add(1))))
}

/// The field dictionary of `f` with what it inherits and, when the widget `w` is separate, the
/// widget's own entries merged in: one merged field/widget dictionary for the copy.
fn copy_source(doc: &Document, f: &Field, w: &Widget) -> Result<Dict, FormError> {
    let mut field = doc.get(f.obj).as_dict().cloned().ok_or_else(|| FormError::Invalid("field is not a dictionary".into()))?;
    let widget_dict = doc.get(w.obj).as_dict().cloned().ok_or_else(|| FormError::Invalid("widget is not a dictionary".into()))?;
    for (k, v) in inherited(doc, f.obj).iter() {
        field.set(k.to_vec(), v.clone());
    }
    if w.obj == f.obj {
        return Ok(field);
    }
    // Preserve widget entries that aren't in the field dictionary, including unfamiliar
    // annotation keys, while the field's own attributes keep their precedence. A widget's /Ff
    // is skipped: its radio or push-button bit would change the copy's kind, and its read-only
    // bit is carried below.
    for (key, value) in widget_dict.iter() {
        if !field.contains(key) && !matches!(key.as_slice(), b"AA" | b"Ff") && !COPY_DROPS.contains(&key.as_slice()) {
            field.set(key.clone(), value.clone());
        }
    }
    for key in WIDGET_KEYS.iter().copied().chain([&b"DA"[..]]) {
        if let Some(value) = widget_dict.get(key) {
            field.set(key.to_vec(), value.clone());
        }
    }
    // A widget can be read-only on its own (`/Ff` in the widget); the copy's one dictionary keeps it.
    if w.read_only {
        let ff = field.get(b"Ff").and_then(|v| doc.resolve(v).as_int()).unwrap_or(0);
        field.set(b"Ff".to_vec(), Object::Int(ff | i64::from(flags::READ_ONLY)));
    }
    // Keep both field and widget event dictionaries when they were separate.
    let mut aa = field.get(b"AA").and_then(|a| doc.resolve(a).as_dict().cloned()).unwrap_or_default();
    if let Some(widget_aa) = widget_dict.get(b"AA").and_then(|a| doc.resolve(a).as_dict().cloned()) {
        for (k, v) in widget_aa.iter() {
            aa.set(k.to_vec(), v.clone());
        }
    }
    if !aa.is_empty() {
        field.set(b"AA".to_vec(), Object::Dict(aa));
    }
    Ok(field)
}

/// Give `field` appearance streams of its own: every stream its `/AP` reaches (`/N`, `/D`, `/R`,
/// directly or per state) is added again as a new object, so redrawing the copy, as a password
/// or value change does, can't rewrite the source's look. Resources the streams use stay shared.
fn own_appearance(doc: &mut Document, field: &mut Dict) {
    let Some(ap) = field.get(b"AP").and_then(|o| doc.resolve(o).as_dict().cloned()) else { return };
    let mut fresh = Dict::new();
    for (key, look) in ap.iter() {
        let owned = match &*doc.resolve(look) {
            Object::Stream(_) => own_stream(doc, look),
            Object::Dict(states) => {
                let mut mine = Dict::new();
                for (state, stream) in states.iter() {
                    let value = own_stream(doc, stream);
                    mine.set(state.clone(), value);
                }
                Object::Dict(mine)
            }
            _ => look.clone(),
        };
        fresh.set(key.clone(), owned);
    }
    field.set(b"AP".to_vec(), Object::Dict(fresh));
}

/// A new object holding the stream `look` refers to; anything else as it is.
fn own_stream(doc: &mut Document, look: &Object) -> Object {
    match Object::as_ref(look) {
        Some(r) if matches!(&*doc.get(r), Object::Stream(_)) => {
            let stream = (*doc.get(r)).clone();
            Object::Ref(doc.add(stream))
        }
        _ => look.clone(),
    }
}

/// Duplicate a field onto other pages (Acrobat: right-click a field ▸ Duplicate): each page
/// gets a widget at the same place, belonging to the same field, so they share one value.
/// A field that is its own widget is first split into a field and a widget kid. Returns how
/// many widgets were added (pages that already have one are skipped).
pub fn duplicate_field(doc: &mut Document, name: &str, pages: &[usize]) -> Result<usize, FormError> {
    let f = fields(doc).into_iter().find(|f| f.name == name).ok_or_else(|| FormError::NoSuchField(name.into()))?;
    let model = f.widgets.first().cloned().ok_or_else(|| FormError::Invalid(format!("{name} has no widget")))?;
    let refs = page_refs(doc);
    for p in pages {
        if *p >= refs.len() {
            return invalid(format!("page {} does not exist", p + 1));
        }
    }
    let have: std::collections::HashSet<usize> = f.widgets.iter().filter_map(|w| w.page).collect();
    let targets: Vec<usize> = pages.iter().copied().filter(|p| !have.contains(p)).collect();
    if targets.is_empty() {
        return Ok(0);
    }
    // A merged field/widget becomes a field with one widget kid.
    let model_ref = if model.obj == f.obj { split_merged(doc, &f, &model)? } else { model.obj };
    let template = doc.get(model_ref).as_dict().cloned().unwrap_or_default();
    let mut added = Vec::new();
    for p in &targets {
        let pr = refs[*p];
        let mut w = template.clone();
        w.set(b"P".to_vec(), Object::Ref(pr));
        w.set(b"Parent".to_vec(), Object::Ref(f.obj));
        w.remove(b"StructParent");
        let wr = doc.add(Object::Dict(w));
        let annots = doc.get(pr).as_dict().and_then(|d| d.get(b"Annots").cloned());
        match annots {
            Some(Object::Ref(ar)) => {
                let mut a = doc.get(ar).as_array().cloned().unwrap_or_default();
                a.push(Object::Ref(wr));
                doc.set(ar, Object::Array(a));
            }
            other => {
                let mut a = other.and_then(|o| o.as_array().cloned()).unwrap_or_default();
                a.push(Object::Ref(wr));
                doc.update_dict(pr, |d| d.set(b"Annots".to_vec(), Object::Array(a)))?;
            }
        }
        added.push(wr);
    }
    let opt = model.on_state.as_deref().and_then(|state| opt_with_added(&f, state, added.len()));
    let kids = kids_with_added(doc, f.obj, &f.widgets, &added);
    doc.update_dict(f.obj, |d| {
        d.set(b"Kids".to_vec(), kids);
        if let Some(opt) = opt {
            d.set(b"Opt".to_vec(), opt);
        }
    })?;
    redraw_field(doc, name)?;
    Ok(added.len())
}

/// Split field `f`, which is also its only widget `model`, into a field and one widget kid that
/// takes the widget's keys and its place in the page's `/Annots`. Returns the kid.
pub(super) fn split_merged(doc: &mut Document, f: &Field, model: &Widget) -> Result<ObjRef, FormError> {
    let refs = page_refs(doc);
    let d = doc.get(f.obj).as_dict().cloned().unwrap_or_default();
    let mut kid = Dict::new();
    for k in WIDGET_KEYS {
        if let Some(v) = d.get(k) {
            kid.set(k.to_vec(), v.clone());
        }
    }
    // The widget's own triggers go with it; the field's stay.
    let aa = d.get(b"AA").and_then(|a| doc.resolve(a).as_dict().cloned());
    let (widget_aa, field_aa) = aa.as_ref().map(split_triggers).unwrap_or_default();
    if let Some(w) = widget_aa {
        kid.set(b"AA".to_vec(), Object::Dict(w));
    }
    kid.set(b"Parent".to_vec(), Object::Ref(f.obj));
    let kr = doc.add(Object::Dict(kid));
    doc.update_dict(f.obj, |d| {
        for k in WIDGET_KEYS {
            d.remove(k);
        }
        if aa.is_some() {
            match field_aa {
                Some(fa) => d.set(b"AA".to_vec(), Object::Dict(fa)),
                None => {
                    d.remove(b"AA");
                }
            }
        }
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(kr)]));
    })?;
    // The page lists the widget now, not the field.
    if let Some(&pr) = model.page.and_then(|p| refs.get(p)) {
        let annots = doc.get(pr).as_dict().and_then(|d| d.get(b"Annots").cloned());
        let swap = |a: Vec<Object>| -> Vec<Object> { a.into_iter().map(|o| if o.as_ref() == Some(f.obj) { Object::Ref(kr) } else { o }).collect() };
        match annots {
            Some(Object::Ref(ar)) => {
                let a = doc.get(ar).as_array().cloned().unwrap_or_default();
                doc.set(ar, Object::Array(swap(a)));
            }
            Some(Object::Array(a)) => doc.update_dict(pr, |d| d.set(b"Annots".to_vec(), Object::Array(swap(a))))?,
            _ => {}
        }
    }
    retarget_tag(doc, f.obj, kr)?;
    Ok(kr)
}

/// The most structure-tree objects [`retarget_tag`] reads.
const MAX_TAG_OBJECTS: usize = 1_000_000;

/// `o` with every object reference (`/Type /OBJR`) to `from` that is written in place in it, or in
/// the `/K` of an element written in place, made one to `to`. `None` when it has none.
fn retarget_direct(o: &Object, from: ObjRef, to: ObjRef) -> Option<Object> {
    match o {
        Object::Array(a) => {
            let new: Vec<Option<Object>> = a.iter().map(|x| retarget_direct(x, from, to)).collect();
            new.iter().any(Option::is_some).then(|| Object::Array(a.iter().zip(new).map(|(x, n)| n.unwrap_or_else(|| x.clone())).collect()))
        }
        Object::Dict(d) if d.name(b"Type") == Some(b"OBJR") => (d.get(b"Obj").and_then(Object::as_ref) == Some(from)).then(|| {
            let mut n = d.clone();
            n.set(b"Obj".to_vec(), Object::Ref(to));
            Object::Dict(n)
        }),
        Object::Dict(d) => {
            let k = retarget_direct(d.get(b"K")?, from, to)?;
            let mut n = d.clone();
            n.set(b"K".to_vec(), k);
            Some(Object::Dict(n))
        }
        _ => None,
    }
}

/// The references in `o` and in the `/K` of the elements written in place in it.
fn refs_within(o: &Object, out: &mut Vec<ObjRef>) {
    match o {
        Object::Ref(r) => out.push(*r),
        Object::Array(a) => a.iter().for_each(|x| refs_within(x, out)),
        Object::Dict(d) => d.get(b"K").into_iter().for_each(|k| refs_within(k, out)),
        _ => {}
    }
}

/// A widget that was split off its field (`from`) is what the structure tree tags: its object
/// reference (`/OBJR /Obj`) names `from`, which is no annotation any more (no `/Subtype`, no
/// `/Rect`), so it is made to name the widget `to`. The tree is read from its root's `/K`; a tree
/// of more than [`MAX_TAG_OBJECTS`] objects is read as far as that.
fn retarget_tag(doc: &mut Document, from: ObjRef, to: ObjRef) -> Result<(), FormError> {
    let Some(root) = doc
        .root()
        .and_then(|r| doc.get(r).as_dict().cloned())
        .and_then(|c| c.get(b"StructTreeRoot").map(|s| doc.resolve(s)).and_then(|s| s.as_dict().cloned()))
    else {
        return Ok(());
    };
    let mut todo = Vec::new();
    if let Some(k) = root.get(b"K") {
        refs_within(k, &mut todo);
    }
    let mut seen = std::collections::HashSet::new();
    while let Some(r) = todo.pop() {
        if seen.len() >= MAX_TAG_OBJECTS {
            break;
        }
        if !seen.insert(r) {
            continue;
        }
        let Some(d) = doc.get(r).as_dict().cloned() else { continue };
        if d.name(b"Type") == Some(b"OBJR") {
            if d.get(b"Obj").and_then(Object::as_ref) == Some(from) {
                doc.update_dict(r, |o| o.set(b"Obj".to_vec(), Object::Ref(to)))?;
            }
            continue;
        }
        let Some(k) = d.get(b"K") else { continue };
        // The kids are an array of their own, or the one kid.
        let held = k.as_ref();
        let value: Object = (*doc.resolve(k)).clone();
        if held.is_some() && !matches!(value, Object::Array(_)) {
            // The one kid is an object of its own: read it in turn.
            todo.extend(held);
            continue;
        }
        refs_within(&value, &mut todo);
        if let Some(new) = retarget_direct(&value, from, to) {
            match held {
                Some(ar) => doc.set(ar, new),
                None => doc.update_dict(r, |o| o.set(b"K".to_vec(), new))?,
            }
        }
    }
    Ok(())
}
