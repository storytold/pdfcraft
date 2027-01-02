#[cfg(test)]
use super::core::inspect;
use super::core::{Inspector, load_options};
use super::model::{Attachment, AttachmentSource, FontInfo, Layer, LayerItem, LayerRow, PageTransition, TransitionStyle};
use super::navigation::{NameTreeSeen, text_string};
use super::{AssertUnwindSafe, Dictionary, DocInfo, Document, HashMap, HashSet, Object, ObjectId, catch_unwind};

/// Decoded bytes read from an XFA form's configuration packet (or a whole-XDP `/XFA` stream) to
/// find `dynamicRender`. Designer's packets are a few kilobytes; a whole XDP can hold the template.
const MAX_XFA_CONFIG_BYTES: usize = 16 << 20;

/// Maximum bytes extracted for one attachment (filtered or unfiltered), to defuse decompression
/// bombs.
const MAX_ATTACHMENT_BYTES: usize = 1 << 30;

/// The `/DecodeParms` keys that `lopdf`'s Flate/LZW decoders actually read. Resolving only these
/// keys keeps per-filter work O(1) even if a crafted PDF supplies a huge `/DecodeParms` dictionary
/// repeated across many filters.
const DECODE_PARMS_KEYS: [&[u8]; 5] = [b"Predictor", b"Colors", b"Columns", b"BitsPerComponent", b"EarlyChange"];

/// At most this many layers are read from all of `/RBGroups` together.
const MAX_LAYER_GROUP_ENTRIES: usize = 4096;

/// The configuration's auto state (`/AS`): at most this many usage application dictionaries,
/// `/OCGs` entries across them, and `/Category` names in each are read. The renderer's
/// (vendored hayro-interpret patch (103)) have the same values.
const MAX_AUTO_STATE_APPLICATIONS: usize = 256;
const MAX_AUTO_STATE_GROUPS: usize = 4096;
const MAX_AUTO_STATE_CATEGORIES: usize = 16;

/// The Layers panel's rows from `/Order`: at most this many rows, nested at most this deep, and
/// a label keeps at most this many characters.
pub(super) const MAX_LAYER_ORDER_ROWS: usize = 4096;
const MAX_LAYER_ORDER_DEPTH: usize = 32;
pub(super) const MAX_LAYER_LABEL_CHARS: usize = 256;

#[cfg(test)]
thread_local! {
    /// Layer labels decoded by [`Inspector::layer_order`] on this thread.
    pub(super) static LABEL_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// What tells listed fonts apart: name, type and whether the program is embedded.
type FontKey = (String, String, bool);

impl<'a> Inspector<'a> {
    // ── object helpers ──────────────────────────────────────────────────────────────────────

    /// `/Trans` and `/Dur` of every page (ISO 32000-2 §12.4.4), in page order. Lenient: a value
    /// outside the spec's choices takes that entry's default, and a page with neither entry is
    /// not listed. Bounded by the page count.
    pub(super) fn transitions(&self, info: &mut DocInfo) {
        for (page, &pid) in self.page_ids.iter().enumerate() {
            let Ok(d) = self.doc.get_dictionary(pid) else { continue };
            let display = d.get(b"Dur").ok().and_then(|o| self.resolve(o).as_float().ok()).filter(|s| s.is_finite() && *s >= 0.0);
            let trans = d.get(b"Trans").ok().and_then(|o| self.dict(o));
            if trans.is_none() && display.is_none() {
                continue;
            }
            let mut t = PageTransition {
                page,
                style: None,
                duration: 1.0,
                horizontal: true,
                inward: true,
                direction: Some(0),
                scale: 1.0,
                opaque: false,
                display,
            };
            if let Some(tr) = trans {
                t.style = Some(self.name(tr, b"S").map_or(TransitionStyle::Replace, |n| TransitionStyle::from_name(&n)));
                let num = |key: &[u8]| tr.get(key).ok().and_then(|o| self.resolve(o).as_float().ok()).filter(|v| v.is_finite());
                t.duration = num(b"D").filter(|d| *d >= 0.0).unwrap_or(1.0);
                t.horizontal = self.name(tr, b"Dm").as_deref() != Some("V");
                t.inward = self.name(tr, b"M").as_deref() != Some("O");
                t.direction = match tr.get(b"Di").map(|o| self.resolve(o)) {
                    Ok(Object::Name(n)) if n.as_slice() == b"None" => None,
                    Ok(o) => match o.as_i64().ok() {
                        Some(0) => Some(0),
                        Some(90) => Some(90),
                        Some(180) => Some(180),
                        Some(270) => Some(270),
                        Some(315) => Some(315),
                        _ => Some(0),
                    },
                    Err(_) => Some(0),
                };
                t.scale = num(b"SS").filter(|s| *s > 0.0).unwrap_or(1.0);
                t.opaque = matches!(tr.get(b"B").map(|o| self.resolve(o)), Ok(Object::Boolean(true)));
            }
            info.transitions.push(t);
        }
    }

    /// The value of `dynamicRender` in an XFA form's configuration packet (`config`, under
    /// `acrobat/acrobat7`): `required` for a dynamic form, `forbidden` for a static one. `/XFA` is
    /// either one stream holding the whole XDP or an array of packet names and streams (ISO
    /// 32000-1 §12.7.8). Lenient: `None` when the packet is missing, unreadable or over
    /// `MAX_XFA_CONFIG_BYTES` decoded, or has no such element.
    pub(super) fn xfa_dynamic_render(&self, xfa: &'a Object) -> Option<String> {
        let stream = match self.resolve(xfa) {
            Object::Array(items) => {
                let at = items.iter().position(|o| matches!(self.resolve(o), Object::String(name, _) if name.as_slice() == b"config"))?;
                self.resolve(items.get(at.checked_add(1)?)?)
            }
            whole => whole,
        };
        let stream = stream.as_stream().ok()?;
        let bytes = if self.is_filtered(stream) {
            self.decode_stream_with_limit(stream, MAX_XFA_CONFIG_BYTES).ok()?
        } else {
            stream.content.get(..stream.content.len().min(MAX_XFA_CONFIG_BYTES))?.to_vec()
        };
        xfa_config_dynamic_render(&xfa_packet_text(&bytes))
    }

    // ── optional content ────────────────────────────────────────────────────────────────────

    pub(super) fn layers(&self, catalog: &Dictionary, out: &mut Vec<Layer>) {
        let Some(props) = catalog.get(b"OCProperties").ok().and_then(|o| self.dict(o)) else { return };
        let config = props.get(b"D").ok().and_then(|o| self.dict(o));
        let off: HashSet<ObjectId> = config
            .and_then(|c| c.get(b"OFF").ok())
            .and_then(|o| self.resolve(o).as_array().ok())
            .map(|a| a.iter().filter_map(|x| x.as_reference().ok()).collect())
            .unwrap_or_default();
        let base_off = config.and_then(|c| self.name(c, b"BaseState")).as_deref() == Some("OFF");
        let on: HashSet<ObjectId> = config
            .and_then(|c| c.get(b"ON").ok())
            .and_then(|o| self.resolve(o).as_array().ok())
            .map(|a| a.iter().filter_map(|x| x.as_reference().ok()).collect())
            .unwrap_or_default();
        let auto = config.map(|c| self.view_auto_state(c)).unwrap_or_default();
        let Ok(Object::Array(ocgs)) = props.get(b"OCGs").map(|o| self.resolve(o)) else { return };
        let mut seen = HashSet::new();
        for g in ocgs {
            let Some(d) = self.dict(g) else { continue };
            let id = g.as_reference().ok();
            // A group listed twice is one layer (and its name is read once).
            if id.is_some_and(|id| !seen.insert(id)) {
                continue;
            }
            // The View auto state, when it manages the group, then the configuration.
            let visible = match id {
                Some(id) if let Some(&state) = auto.get(&id) => state,
                Some(id) if off.contains(&id) => false,
                Some(id) if on.contains(&id) => true,
                _ => !base_off,
            };
            let Some(id) = id else { continue };
            out.push(Layer { id, name: self.field_text(d, b"Name").unwrap_or_else(|| "Layer".into()), visible, initial: visible });
        }
    }

    /// The state the configuration's auto state (`/AS`) gives each group it manages for the View
    /// event (ISO 32000-2 §8.11.4.4, Table 101), which overrides `/BaseState`, `/ON` and `/OFF`
    /// as the document opens. Keep in step with the renderer's (vendored hayro-interpret patch
    /// (103), `apply_view_auto_state`): each usage application with `/Event /View` and `/View` in
    /// its `/Category` recommends the `/ViewState` of each group in its `/OCGs` whose `/Usage`
    /// gives one; a group is on only if all its recommendations are. Groups with none are absent.
    /// Other categories (`/Zoom`, `/User`, `/Language`) give no recommendation here.
    fn view_auto_state(&self, config: &Dictionary) -> HashMap<ObjectId, bool> {
        let mut out: HashMap<ObjectId, bool> = HashMap::new();
        let Some(applications) = config.get(b"AS").ok().and_then(|o| self.resolve(o).as_array().ok()) else { return out };
        let mut groups_left = MAX_AUTO_STATE_GROUPS;
        for application in applications.iter().take(MAX_AUTO_STATE_APPLICATIONS) {
            let Some(application) = self.dict(application) else { continue };
            if self.name(application, b"Event").as_deref() != Some("View") {
                continue;
            }
            let views = application.get(b"Category").ok().and_then(|o| self.resolve(o).as_array().ok()).is_some_and(|categories| {
                categories.iter().take(MAX_AUTO_STATE_CATEGORIES).any(|c| matches!(c, Object::Name(n) if n.as_slice() == b"View"))
            });
            if !views {
                continue;
            }
            let Some(groups) = application.get(b"OCGs").ok().and_then(|o| self.resolve(o).as_array().ok()) else { continue };
            for g in groups {
                if groups_left == 0 {
                    return out;
                }
                groups_left -= 1;
                let Ok(id) = g.as_reference() else { continue };
                let state = self
                    .dict(g)
                    .and_then(|d| d.get(b"Usage").ok())
                    .and_then(|o| self.dict(o))
                    .and_then(|u| u.get(b"View").ok())
                    .and_then(|o| self.dict(o))
                    .and_then(|v| self.name(v, b"ViewState"));
                let on = match state.as_deref() {
                    Some("ON") => true,
                    Some("OFF") => false,
                    _ => continue,
                };
                let entry = out.entry(id).or_insert(true);
                *entry &= on;
            }
        }
        out
    }

    /// The Layers panel's rows: the default configuration's `/Order` (ISO 32000-2 Table 99). Its
    /// entries are groups, shown by name, and nested arrays, shown as a tree one level deeper;
    /// a nested array may start with a text string, a label that is not a group. Groups not
    /// listed aren't presented, and `/Order` defaults to the empty array in the default
    /// configuration, so a document without one presents no layers. An entry that is neither a
    /// group in `/OCGs` nor an array is skipped. Bounded by `MAX_LAYER_ORDER_*`, an indirect
    /// array is read once, so a cycle ends, and an indirect label is decoded once, however many
    /// arrays it heads.
    pub(super) fn layer_order(&self, catalog: &Dictionary, layers: &[Layer]) -> Vec<LayerRow> {
        let mut out = Vec::new();
        let Some(config) = catalog.get(b"OCProperties").ok().and_then(|o| self.dict(o)).and_then(|p| p.get(b"D").ok()).and_then(|o| self.dict(o))
        else {
            return out;
        };
        let Some(order) = config.get(b"Order").ok() else { return out };
        let index: HashMap<ObjectId, usize> = layers.iter().enumerate().map(|(i, l)| ((l.id.0, l.id.1), i)).collect();
        let mut seen = HashSet::new();
        if let Object::Reference(id) = order {
            seen.insert(*id);
        }
        if let Ok(items) = self.resolve(order).as_array() {
            self.layer_order_rows(items, 0, &index, &mut seen, &mut HashMap::new(), &mut out);
        }
        out
    }

    /// `labels` holds each indirect label already decoded: one string object can head any
    /// number of direct arrays, and each decode costs its full length before the cut.
    fn layer_order_rows(
        &self,
        items: &'a [Object],
        depth: usize,
        index: &HashMap<ObjectId, usize>,
        seen: &mut HashSet<ObjectId>,
        labels: &mut HashMap<ObjectId, String>,
        out: &mut Vec<LayerRow>,
    ) {
        if depth > MAX_LAYER_ORDER_DEPTH {
            return;
        }
        for item in items {
            if out.len() >= MAX_LAYER_ORDER_ROWS {
                return;
            }
            if let Object::Reference(id) = item {
                if let Some(&layer) = index.get(id) {
                    out.push(LayerRow { depth, item: LayerItem::Layer(layer) });
                    continue;
                }
                // An indirect nested array, read once.
                if !seen.insert(*id) {
                    continue;
                }
            }
            let Ok(nested) = self.resolve(item).as_array() else { continue };
            let rest = match nested.split_first() {
                Some((first, rest)) if let Object::String(bytes, _) = self.resolve(first) => {
                    let decode = || {
                        #[cfg(test)]
                        LABEL_DECODES.with(|n| n.set(n.get().saturating_add(1)));
                        text_string(bytes).chars().take(MAX_LAYER_LABEL_CHARS).collect::<String>()
                    };
                    let label = match first {
                        Object::Reference(id) => labels.entry(*id).or_insert_with(decode).clone(),
                        _ => decode(),
                    };
                    out.push(LayerRow { depth, item: LayerItem::Label(label) });
                    rest
                }
                _ => nested.as_slice(),
            };
            self.layer_order_rows(rest, depth.saturating_add(1), index, seen, labels, out);
        }
    }

    /// The default configuration's radio-button groups (`/RBGroups`) of two or more layers.
    pub(super) fn layer_groups(&self, catalog: &Dictionary) -> Vec<Vec<ObjectId>> {
        let groups = catalog
            .get(b"OCProperties")
            .ok()
            .and_then(|o| self.dict(o))
            .and_then(|p| p.get(b"D").ok())
            .and_then(|o| self.dict(o))
            .and_then(|c| c.get(b"RBGroups").ok())
            .and_then(|o| self.resolve(o).as_array().ok());
        let mut left = MAX_LAYER_GROUP_ENTRIES;
        let mut out = Vec::new();
        for g in groups.into_iter().flatten() {
            let Ok(members) = self.resolve(g).as_array() else { continue };
            let group: Vec<ObjectId> = members.iter().filter_map(|x| x.as_reference().ok()).take(left).collect();
            left = left.saturating_sub(group.len());
            if group.len() > 1 {
                out.push(group);
            }
            if left == 0 {
                break;
            }
        }
        out
    }

    /// The fonts the pages' resources name. Those of form XObjects are left to
    /// [`Self::form_fonts`], which the inspection of an opened or edited file does not run.
    pub(super) fn fonts(&self, out: &mut Vec<FontInfo>) {
        let mut seen = HashSet::new();
        for &pid in &self.page_ids {
            let Ok(fonts) = self.doc.get_page_fonts(pid) else { continue };
            for (_, f) in fonts {
                self.list_font(f, &mut seen, out);
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
    }

    /// Adds to `out` the fonts of the form XObjects the pages' resources name, and of the forms
    /// inside those: a page placed whole on another keeps its text, and the fonts that draw it, in
    /// a form. Each page tree node, form, font and shared dictionary is read once.
    pub(super) fn form_fonts(&self, out: &mut Vec<FontInfo>) {
        let mut seen = out.iter().map(|f| (f.name.clone(), f.kind.clone(), f.embedded)).collect();
        // The page tree's resources are kept apart from `read`: a form can name the same ones, and a
        // font of theirs that a page hides behind its own of that name is not listed yet.
        let (mut nodes, mut page_resources, mut read, mut pending) = (HashSet::new(), HashSet::new(), HashSet::new(), Vec::new());
        for &pid in &self.page_ids {
            // Resources are inherited, so the nodes above the page are read too.
            let mut node = Some(pid);
            while let Some(id) = node.filter(|id| nodes.insert(*id)) {
                let Ok(dict) = self.doc.get_dictionary(id) else { break };
                if let Some(resources) = self.unread(dict, b"Resources", &mut page_resources) {
                    self.push_xobjects(resources, &mut read, &mut pending);
                }
                node = dict.get(b"Parent").and_then(Object::as_reference).ok();
            }
        }
        let mut forms = HashSet::new();
        while let Some(id) = pending.pop() {
            if !forms.insert(id) {
                continue;
            }
            let Some(form) = self.doc.form_dict(id) else { continue };
            let Some(resources) = self.unread(&form, b"Resources", &mut read) else { continue };
            if let Some(fonts) = self.unread(resources, b"Font", &mut read) {
                for (name, _) in fonts.iter() {
                    if let Some(f) = self.unread(fonts, name, &mut read) {
                        self.list_font(f, &mut seen, out);
                    }
                }
            }
            self.push_xobjects(resources, &mut read, &mut pending);
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
    }

    /// Queue the XObjects `resources` names. They are not resolved here: most are images.
    fn push_xobjects(&self, resources: &'a Dictionary, read: &mut HashSet<ObjectId>, pending: &mut Vec<ObjectId>) {
        if let Some(xobjects) = self.unread(resources, b"XObject", read) {
            pending.extend(xobjects.iter().filter_map(|(_, x)| x.as_reference().ok()));
        }
    }

    /// The dictionary under `key` in `holder`, unless it is an object of its own already in `read`.
    fn unread(&self, holder: &'a Dictionary, key: &[u8], read: &mut HashSet<ObjectId>) -> Option<&'a Dictionary> {
        let value = holder.get(key).ok()?;
        if value.as_reference().is_ok_and(|id| !read.insert(id)) {
            return None;
        }
        self.dict(value)
    }

    /// Add font `f` to `out`, once per name, type and embedding.
    fn list_font(&self, f: &'a Dictionary, seen: &mut HashSet<FontKey>, out: &mut Vec<FontInfo>) {
        let base = self.name(f, b"BaseFont").unwrap_or_else(|| "(unnamed)".into());
        let kind = self.name(f, b"Subtype").unwrap_or_default();
        let encoding = match f.get(b"Encoding").map(|o| self.resolve(o)) {
            Ok(Object::Name(n)) => Some(String::from_utf8_lossy(n).into_owned()),
            Ok(Object::Dictionary(_)) => Some("Custom".into()),
            Ok(Object::Stream(_)) => Some("Embedded CMap".into()),
            _ => None,
        };
        // Embedded: FontFile/2/3 in the descriptor (for Type0, in the descendant font).
        let descriptor_of = |d: &'a Dictionary| d.get(b"FontDescriptor").ok().and_then(|o| self.dict(o));
        let descendant =
            f.get(b"DescendantFonts").ok().and_then(|o| self.resolve(o).as_array().ok()).and_then(|a| a.first()).and_then(|o| self.dict(o));
        let desc = descriptor_of(f).or_else(|| descendant.and_then(descriptor_of));
        let embedded =
            kind == "Type3" || desc.is_some_and(|d| d.get(b"FontFile").is_ok() || d.get(b"FontFile2").is_ok() || d.get(b"FontFile3").is_ok());
        // What the substitution chain needs beyond the name: the descriptor flags, and for
        // a composite font the script its descendant declares (ISO 32000-2 9.7.3).
        let flags =
            desc.and_then(|d| d.get(b"Flags").ok()).and_then(|o| self.resolve(o).as_i64().ok()).and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
        let ordering = descendant.and_then(|d| d.get(b"CIDSystemInfo").ok()).and_then(|o| self.dict(o)).and_then(|c| self.text(c, b"Ordering"));
        let subset = base.len() > 7 && base.as_bytes()[6] == b'+' && base[..6].bytes().all(|b| b.is_ascii_uppercase());
        let name = if subset { base[7..].to_string() } else { base };
        let chosen = pdfcraft_fonts::fallback::substitute(&pdfcraft_fonts::fallback::Request {
            base_font: &name,
            embedded,
            flags,
            ordering: ordering.as_deref(),
        });
        let info = FontInfo {
            name,
            kind,
            embedded,
            subset,
            encoding,
            substitute: chosen.face_name(),
            substitution: (!chosen.why.is_faithful()).then(|| chosen.why.note().to_owned()),
        };
        if seen.insert((info.name.clone(), info.kind.clone(), info.embedded)) {
            out.push(info);
        }
    }

    /// The attachment's name is the file specification's, else `fallback`'s, else a generic one.
    pub(super) fn attachment(
        &self,
        spec: &Object,
        source: AttachmentSource,
        text_budget: &mut usize,
        fallback: impl FnOnce(&mut usize) -> Option<String>,
    ) -> Attachment {
        let d = self.dict(spec);
        let (size, declared_size) = d
            .and_then(|d| d.get(b"EF").ok())
            .and_then(|o| self.dict(o))
            .and_then(|ef| self.embedded_file_stream(ef))
            .map(|s| self.embedded_size(s))
            .unwrap_or_default();
        let display = d
            .and_then(|d| self.budgeted_text(d, b"UF", text_budget).or_else(|| self.budgeted_text(d, b"F", text_budget)))
            .or_else(|| fallback(text_budget))
            .unwrap_or_else(|| "attachment".into());
        let has_description = d.is_some_and(|d| d.get(b"Desc").is_ok());
        Attachment {
            name: display,
            description: d.and_then(|d| self.budgeted_text(d, b"Desc", text_budget)),
            has_description,
            size,
            declared_size,
            source,
        }
    }

    /// The embedded file stream from a file specification's `/EF` dictionary (ISO 32000-1
    /// §7.11.3): `/UF` takes precedence over `/F`, falling back to `/F` when `/UF` is absent or
    /// does not resolve to a stream (such as `null`).
    fn embedded_file_stream<'o>(&self, ef: &'o Dictionary) -> Option<&'o lopdf::Stream>
    where
        'a: 'o,
    {
        ef.get(b"UF").ok().and_then(|o| self.resolve(o).as_stream().ok()).or_else(|| ef.get(b"F").ok().and_then(|o| self.resolve(o).as_stream().ok()))
    }

    /// Whether `s` has any stream filter applied: an absent `/Filter`, `null` (direct or
    /// indirect), or an empty filter array `[]` means the stream bytes are stored unfiltered.
    fn is_filtered(&self, s: &lopdf::Stream) -> bool {
        match s.dict.get(b"Filter").ok().map(|f| self.resolve(f)) {
            None | Some(Object::Null) => false,
            Some(Object::Array(filters)) => !filters.is_empty(),
            Some(_) => true,
        }
    }

    /// Decodes `stream` with a hard `max_bytes` cap on both filtered and unfiltered payloads,
    /// validating `/Filter` and resolving indirect `/Filter` and `/DecodeParms` references
    /// (including array-form `/DecodeParms` for multi-filter chains) before delegating to `lopdf`
    /// (whose `Stream::filters` does not follow indirect objects and treats malformed `/Filter` as
    /// unfiltered).
    pub(super) fn decode_stream_with_limit(&self, stream: &lopdf::Stream, max_bytes: usize) -> lopdf::Result<Vec<u8>> {
        if !self.is_filtered(stream) {
            if stream.content.len() > max_bytes {
                return Err(lopdf::DecompressError::MemoryLimitExceeded { limit: max_bytes }.into());
            }
            return Ok(stream.content.clone());
        }
        let raw_filter = stream.dict.get(b"Filter")?;
        let (filters, filter_is_direct) = self.resolved_filter_names(raw_filter)?;
        let raw_parms = stream.dict.get(b"DecodeParms").ok();
        let parms_is_direct = match raw_parms {
            Some(Object::Reference(_) | Object::Array(_)) => false,
            Some(Object::Dictionary(d)) => !DECODE_PARMS_KEYS.iter().any(|k| matches!(d.get(k), Ok(Object::Reference(_)))),
            _ => true,
        };
        if filter_is_direct && parms_is_direct {
            return stream.decompressed_content_with_limit(max_bytes);
        }
        let resolved_parms = raw_parms.map(|p| self.resolve(p));
        let mut data = stream.content.clone();
        for (i, &filter) in filters.iter().enumerate() {
            let mut dict = Dictionary::new();
            dict.set("Filter", Self::bounded_filter_name(filter));
            if let Some(parms) = resolved_parms.and_then(|p| self.decode_parms_at(p, i)) {
                dict.set("DecodeParms", Object::Dictionary(parms));
            }
            data = lopdf::Stream::new(dict, data).decompressed_content_with_limit(max_bytes)?;
        }
        Ok(data)
    }

    /// Validates `/Filter` after following references and returns `(filter_names, is_direct)`.
    /// Rejects non-`Name`, cyclic, or dangling `/Filter` entries instead of letting `lopdf`
    /// silently fall back to raw stream bytes.
    fn resolved_filter_names<'o>(&self, raw_filter: &'o Object) -> lopdf::Result<(Vec<&'o [u8]>, bool)>
    where
        'a: 'o,
    {
        let mut direct = !matches!(raw_filter, Object::Reference(_));
        match self.resolve(raw_filter) {
            Object::Name(name) => Ok((vec![name.as_slice()], direct)),
            Object::Array(items) => {
                let mut names = Vec::with_capacity(items.len());
                for item in items {
                    if matches!(item, Object::Reference(_)) {
                        direct = false;
                    }
                    match self.resolve(item) {
                        Object::Name(name) => names.push(name.as_slice()),
                        other => return Err(lopdf::Error::ObjectType { expected: "Name", found: other.enum_variant() }),
                    }
                }
                Ok((names, direct))
            }
            other => Err(lopdf::Error::ObjectType { expected: "Name or Array of Name", found: other.enum_variant() }),
        }
    }

    fn bounded_filter_name(name: &[u8]) -> Object {
        // Every filter lopdf decodes has a short standard name; capping unknown names keeps a
        // hostile indirect filter array from amplifying a huge name while still failing as
        // unsupported.
        if name.len() <= 64 { Object::Name(name.to_vec()) } else { Object::Name(b"Unsupported".to_vec()) }
    }

    /// Resolves only the `/DecodeParms` keys that `lopdf`'s stream decoders read for filter
    /// `index` (supporting both single-dict and per-filter array forms, with indirect dictionary
    /// and numeric entries), keeping per-filter work O(1) regardless of extra dictionary entries.
    fn decode_parms_at(&self, resolved_parms: &Object, index: usize) -> Option<Dictionary> {
        let dict = match resolved_parms {
            Object::Dictionary(d) => d,
            Object::Array(items) => self.resolve(items.get(index)?).as_dict().ok()?,
            _ => return None,
        };
        let mut resolved = Dictionary::new();
        for key in DECODE_PARMS_KEYS {
            if let Ok(n) = dict.get(key).and_then(|v| self.resolve(v).as_i64()) {
                resolved.set(key.to_vec(), Object::Integer(n));
            }
        }
        Some(resolved)
    }

    /// An embedded file's size and, when it disagrees, the `/Params /Size` it declares. An
    /// unfiltered stream's bytes are the file, so they are counted; a filtered one would have to
    /// be decoded, so its declared size is taken as it stands. A size that is not a
    /// non-negative integer is not one.
    fn embedded_size(&self, s: &lopdf::Stream) -> (Option<usize>, Option<usize>) {
        let declared = s
            .dict
            .get(b"Params")
            .ok()
            .and_then(|p| self.dict(p))
            .and_then(|p| p.get(b"Size").ok())
            .and_then(|o| self.resolve(o).as_i64().ok())
            .and_then(|n| usize::try_from(n).ok());
        if self.is_filtered(s) {
            return (declared.or(Some(s.content.len())), None);
        }
        let counted = s.content.len();
        (Some(counted), declared.filter(|&n| n != counted))
    }
}

/// Whether `bytes` (an attachment's, from [`attachment_data`]) are a PDF file: the `%PDF-`
/// header (ISO 32000-2 §7.5.2) within their first 1024 bytes. Embedded go-to actions open only
/// these (§12.6.4.4).
pub fn looks_like_pdf(bytes: &[u8]) -> bool {
    bytes.get(..bytes.len().min(1024)).is_some_and(|head| head.windows(5).any(|w| w == b"%PDF-"))
}

/// Fetch an attachment's bytes (decoded). Capped at 1 GiB to defuse decompression bombs. A
/// document opened without the password its embedded files need (`/AuthEvent /EFOpen`, ISO
/// 32000-2 §7.6.6) holds them encrypted: asking for one is an error, never its encrypted bytes.
pub fn attachment_data(bytes: &[u8], password: Option<&str>, att: &Attachment) -> Result<Vec<u8>, String> {
    let run = || -> Result<Vec<u8>, String> {
        // Read through lopdf, which can't read a document opened without its key at all.
        if pdfcraft_cos::Document::open_with_password(std::sync::Arc::new(bytes.to_vec()), password).is_ok_and(|d| d.embedded_files_locked()) {
            return Err("the attachment is encrypted: open the document with its password to read it".into());
        }
        let options = load_options(password);
        let doc = Document::load_mem_with_options(bytes, options).map_err(|e| e.to_string())?;
        let insp = Inspector::new(&doc);
        let spec: &Object = match &att.source {
            AttachmentSource::Document { key } => {
                let names = doc.catalog().ok().and_then(|c| c.get(b"Names").ok()).and_then(|o| insp.dict(o)).ok_or("no /Names")?;
                let ef = names.get(b"EmbeddedFiles").ok().and_then(|o| insp.dict(o)).ok_or("no /EmbeddedFiles")?;
                insp.name_tree_find(ef, key, &mut NameTreeSeen::default(), 0).ok_or("attachment not found")?
            }
            AttachmentSource::Annotation { page, index } => {
                let (&pid, _) = insp.page_index.iter().find(|(_, i)| **i == *page).ok_or("page not found")?;
                let annots = doc.get_dictionary(pid).map_err(|e| e.to_string())?.get(b"Annots").map_err(|e| e.to_string())?;
                let a = insp.resolve(annots).as_array().map_err(|e| e.to_string())?.get(*index).ok_or("annotation not found")?;
                insp.dict(a).and_then(|d| d.get(b"FS").ok()).ok_or("annotation has no file")?
            }
        };
        let fs = insp.dict(spec).ok_or("bad file specification")?;
        let ef = fs.get(b"EF").ok().and_then(|o| insp.dict(o)).ok_or("the file is not embedded (external reference)")?;
        let stream = insp.embedded_file_stream(ef).ok_or("no embedded stream")?;
        insp.decode_stream_with_limit(stream, MAX_ATTACHMENT_BYTES).map_err(|e| e.to_string())
    };
    catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|p| Err(format!("reading the attachment crashed: {}", crate::raster::panic_message(&p))))
}

/// An XFA packet's bytes as text: UTF-16 (little- or big-endian, told by a byte order mark or by
/// how `<` is written) or UTF-8, as `pdfcraft_xfa::packets::decode` reads them. Lossy: only one
/// element is looked for.
pub(super) fn xfa_packet_text(bytes: &[u8]) -> String {
    let utf16 = |b: &[u8], from: fn([u8; 2]) -> u16| {
        let units = b.as_chunks::<2>().0.iter().map(|c| from(*c));
        char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect::<String>()
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [b'<', 0, ..] => utf16(bytes, u16::from_le_bytes),
        [0, b'<', ..] => utf16(bytes, u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// One markup tag found by [`next_tag`]: where it starts (`<`) and ends (after `>`), whether it
/// closes (`</x>`) or closes itself (`<x/>`), and its name without a namespace prefix.
struct Tag<'a> {
    start: usize,
    end: usize,
    close: bool,
    empty: bool,
    local: &'a str,
}

/// The next element tag in `xml` at or after `from`, skipping comments, CDATA sections,
/// processing instructions and declarations. A byte scan, not an XML parser: enough to find one
/// known element in an XFA packet, whose tags Designer writes with a line break before each `>`.
fn next_tag(xml: &str, mut from: usize) -> Option<Tag<'_>> {
    loop {
        let lt = from + xml.get(from..)?.find('<')?;
        let rest = xml.get(lt..)?;
        let skip_to = |end: &str| rest.find(end).map(|i| lt + i + end.len());
        if rest.starts_with("<!--") {
            from = skip_to("-->")?;
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            from = skip_to("]]>")?;
            continue;
        }
        if rest.starts_with("<?") || rest.starts_with("<!") {
            from = skip_to(">")?;
            continue;
        }
        let gt = lt + rest.find('>')?;
        let inner = xml.get(lt + 1..gt)?;
        let (close, inner) = match inner.strip_prefix('/') {
            Some(i) => (true, i),
            None => (false, inner),
        };
        let empty = !close && inner.ends_with('/');
        let name = inner.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or_default();
        let local = name.rsplit(':').next().unwrap_or(name);
        return Some(Tag { start: lt, end: gt + 1, close, empty, local });
    }
}

/// What `<name>…</name>` holds: the content of the first top-level element of `xml` called `name`
/// (any prefix). Elements nested in other elements are not looked at. `None` when there is none,
/// it closes itself, or it is never closed.
fn xml_child_body<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let mut at = 0;
    // The elements open around `at`, innermost last: a closing tag must name the innermost one,
    // or the markup is malformed and has no value.
    let mut open_tags: Vec<&str> = Vec::new();
    // Where the wanted element's content starts, once its opening tag is seen at the top level.
    let mut open = None;
    loop {
        let tag = next_tag(xml, at)?;
        at = tag.end;
        if tag.close {
            if open_tags.pop()? != tag.local {
                return None;
            }
            if open_tags.is_empty()
                && let Some(start) = open
            {
                return xml.get(start..tag.start);
            }
        } else if !tag.empty {
            if open_tags.is_empty() && tag.local == name {
                open = Some(tag.end);
            }
            open_tags.push(tag.local);
        } else if open_tags.is_empty() && tag.local == name {
            return None;
        }
    }
}

/// The trimmed text at `path` (element names from the outside in, any prefix, each a child of the
/// one before) in `xml`, if it is plain text.
fn xml_path_text(xml: &str, path: &[&str]) -> Option<String> {
    let body = path.iter().try_fold(xml, |within, name| xml_child_body(within, name))?;
    let text = body.trim();
    (!text.is_empty() && !text.contains('<')).then(|| text.to_owned())
}

/// `dynamicRender` at `config/acrobat/acrobat7` in the configuration packet: the `config` child
/// of the `xdp` root in a whole-XDP stream, or the `config` packet itself. The same names inside
/// the form data or the template are not the configuration.
pub(super) fn xfa_config_dynamic_render(packet: &str) -> Option<String> {
    const IN_CONFIG: [&str; 4] = ["config", "acrobat", "acrobat7", "dynamicRender"];
    xml_path_text(packet, &["xdp", IN_CONFIG[0], IN_CONFIG[1], IN_CONFIG[2], IN_CONFIG[3]]).or_else(|| xml_path_text(packet, &IN_CONFIG))
}

#[cfg(test)]
mod substitution_tests {
    use std::sync::Arc;

    use super::{FontInfo, inspect};

    /// One page naming four fonts the document does not embed: a Chinese CID font (Adobe-GB1), a
    /// Japanese one (Adobe-Japan1), an unknown serif-flagged simple font, and an aliased
    /// standard-14 name.
    const NOT_EMBEDDED: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 4 0 R /F2 6 0 R /F3 8 0 R /F4 9 0 R /F5 11 0 R >> >> >> endobj
4 0 obj << /Type /Font /Subtype /Type0 /BaseFont /STSong-Light /Encoding /UniGB-UCS2-H /DescendantFonts [5 0 R] >> endobj
5 0 obj << /Type /Font /Subtype /CIDFontType0 /BaseFont /STSong-Light /CIDSystemInfo << /Registry (Adobe) /Ordering (GB1) /Supplement 2 >> >> endobj
6 0 obj << /Type /Font /Subtype /Type0 /BaseFont /KozMinPro-Regular /Encoding /UniJIS-UCS2-H /DescendantFonts [7 0 R] >> endobj
7 0 obj << /Type /Font /Subtype /CIDFontType0 /BaseFont /KozMinPro-Regular /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 4 >> >> endobj
8 0 obj << /Type /Font /Subtype /TrueType /BaseFont /SomeHouseSerif /FontDescriptor 10 0 R >> endobj
9 0 obj << /Type /Font /Subtype /TrueType /BaseFont /ArialMT >> endobj
10 0 obj << /Type /FontDescriptor /FontName /SomeHouseSerif /Flags 34 >> endobj
11 0 obj << /Type /Font /Subtype /TrueType /BaseFont /HouseGrotesk /FontDescriptor 12 0 R >> endobj
12 0 obj << /Type /FontDescriptor /FontName /HouseGrotesk /Flags 33 >> endobj
trailer << /Size 13 /Root 1 0 R >>
%%EOF";

    fn font<'a>(fonts: &'a [FontInfo], name: &str) -> &'a FontInfo {
        fonts.iter().find(|f| f.name == name).unwrap_or_else(|| panic!("{name} listed; got {:?}", fonts.iter().map(|f| &f.name).collect::<Vec<_>>()))
    }

    #[test]
    fn doc_info_says_which_face_stands_in_and_why() {
        let info = inspect(Arc::new(NOT_EMBEDDED.to_vec()), None).expect("opens");

        // The one that matters most to a user: a Chinese PDF that draws nothing. Before this,
        // doc_info said only `embedded: false` and left them to guess.
        let cjk = font(&info.fonts, "STSong-Light");
        assert!(!cjk.embedded);
        assert_eq!(cjk.substitute, None, "no licensed Chinese face, so nothing stands in");
        let why = cjk.substitution.as_deref().unwrap_or_default();
        assert!(why.contains("no licensed face") && why.contains("rather than the wrong glyphs"), "{why}");

        // An aliased standard-14 name resolves to the real face, whose metrics are exact.
        let arial = font(&info.fonts, "ArialMT");
        assert_eq!(arial.substitute.as_deref(), Some("Helvetica"));
        assert!(arial.substitution.as_deref().unwrap_or_default().contains("standard 14"));

        // A house font whose name merely contains "Serif" gets Times -- reported as the guess it
        // is, not as a standard-14 name, which would be untrue of a font nobody has heard of.
        let serif = font(&info.fonts, "SomeHouseSerif");
        assert_eq!(serif.substitute.as_deref(), Some("Times-Roman"));
        assert!(serif.substitution.as_deref().unwrap_or_default().contains("hints at one"), "{serif:?}");

        // No hint in the name at all, so the descriptor flags decide: 33 = fixed pitch + nonsymbolic.
        let grotesk = font(&info.fonts, "HouseGrotesk");
        assert_eq!(grotesk.substitute.as_deref(), Some("Courier"));
        assert!(grotesk.substitution.as_deref().unwrap_or_default().contains("descriptor flags"), "{grotesk:?}");

        // Japanese depends on the optional craft-fonts build input; either way it is reported,
        // and never as a Latin face.
        let jpan = font(&info.fonts, "KozMinPro-Regular");
        assert!(jpan.substitution.is_some(), "a substitution is always explained");
        match &jpan.substitute {
            Some(face) => {
                assert!(!face.starts_with("Helvetica") && !face.starts_with("Times"), "a Latin face is never a Japanese substitute: {face}")
            }
            None => assert!(jpan.substitution.as_deref().unwrap_or_default().contains("no licensed face")),
        }

        // Nothing claims to be embedded, so every font here carries a reason.
        assert!(info.fonts.iter().all(|f| !f.embedded && f.substitution.is_some()), "{:?}", info.fonts);
    }

    /// An embedded font is reported as faithful: nothing stands in, and there is nothing to explain.
    const EMBEDDED: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 4 0 R >> >> >> endobj
4 0 obj << /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+SomeHouseSans /FontDescriptor 5 0 R >> endobj
5 0 obj << /Type /FontDescriptor /FontName /ABCDEF+SomeHouseSans /Flags 32 /FontFile2 6 0 R >> endobj
6 0 obj << /Length 4 >> stream
test
endstream endobj
trailer << /Size 7 /Root 1 0 R >>
%%EOF";

    #[test]
    fn an_embedded_font_reports_no_substitution_at_all() {
        let info = inspect(Arc::new(EMBEDDED.to_vec()), None).expect("opens");
        let f = font(&info.fonts, "SomeHouseSans");
        assert!(f.embedded && f.subset, "{f:?}");
        assert_eq!((f.substitute.as_deref(), f.substitution.as_deref()), (None, None), "the document's own glyphs are shown");
    }
}
