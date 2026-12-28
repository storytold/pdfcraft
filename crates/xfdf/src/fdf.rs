use super::common::{MAX_DEPTH, rect_strict, text_of};
use super::xfdf::{add_popup, apply_values, find_on_page, find_other, place};
use super::*;
use craft_xfdf::grammar::fdf_annot_skip_key;

fn pdf_string(s: &str) -> Vec<u8> {
    let mut v = Vec::new();
    pdfcraft_cos::serialize(&Object::String(PdfString::text(s)), &mut v);
    v
}

// Keep aliases as aliases instead of expanding a shared graph once per use. References are
// queued, not followed recursively, so cycles and long indirect chains cost linear work.
pub(crate) const MAX_FDF_OBJECTS: usize = 100_000;

pub(crate) const MAX_FDF_BYTES: usize = 64 * 1024 * 1024;

/// Direct values stay borrowed: `Document::resolve` would deep-clone them. Only
/// indirect values need an owner, and annotation bodies are never retained in discovery.
enum FdfValue<'a> {
    Borrowed(&'a Object),
    Indirect(std::sync::Arc<Object>),
}

impl<'a> FdfValue<'a> {
    fn resolve(doc: &Document, value: &'a Object) -> Self {
        match value {
            Object::Ref(_) => Self::Indirect(doc.resolve(value)),
            _ => Self::Borrowed(value),
        }
    }

    fn object(&self) -> &Object {
        match self {
            Self::Borrowed(value) => value,
            Self::Indirect(value) => value.as_ref(),
        }
    }
}

struct FdfCopy<'a> {
    doc: &'a Document,
    objects: Vec<Object>,
    numbers: HashMap<ObjRef, u32>,
    pending: Vec<(ObjRef, usize)>,
    /// The leaf pages of the source document, by identity: whatever their `/Type` says (or does not).
    source_pages: HashSet<ObjRef>,
    nodes: usize,
    bytes: usize,
}

impl<'a> FdfCopy<'a> {
    fn new(doc: &'a Document) -> Self {
        Self {
            doc,
            objects: Vec::new(),
            numbers: HashMap::new(),
            pending: Vec::new(),
            source_pages: HashSet::new(),
            nodes: MAX_FDF_OBJECTS,
            bytes: MAX_FDF_BYTES,
        }
    }

    fn charge(&mut self, bytes: usize) -> Result<(), DataError> {
        self.bytes = self.bytes.checked_sub(bytes).ok_or(DataError::ExportLimit("64 MiB data"))?;
        Ok(())
    }

    fn slot(&mut self) -> Result<(usize, u32), DataError> {
        if self.objects.len() >= MAX_FDF_OBJECTS {
            return Err(DataError::ExportLimit("100,000 objects"));
        }
        // Object 1 is the FDF root; arena indices start at object 2. The arena is capped above.
        let index = self.objects.len();
        let number = index as u32 + 2;
        self.charge(100)?; // indirect-object and xref overhead
        self.objects.push(Object::Null);
        Ok((index, number))
    }

    fn dict(&mut self, dict: &Dict, depth: usize) -> Result<Dict, DataError> {
        if dict.len() > self.nodes {
            return Err(DataError::ExportLimit("100,000 values"));
        }
        let mut out = Dict::new();
        for (key, value) in dict.iter() {
            self.dict_entry(&mut out, key, value, depth + 1)?;
        }
        Ok(out)
    }

    fn dict_entry(&mut self, out: &mut Dict, key: &[u8], value: &Object, depth: usize) -> Result<(), DataError> {
        self.charge(key.len().saturating_mul(3).saturating_add(2))?;
        let value = self.copy(value, depth)?;
        out.set(key.to_vec(), value);
        Ok(())
    }

    /// Skip source-document links without cloning their values. A stamp's appearance (`/AP`) is
    /// copied with its streams and resources, so the stamp looks the same where it is imported;
    /// other comments carry their formatting entries and leave the appearance out, as XFDF does.
    /// The dictionary and every retained entry are charged before any owned copy is made.
    fn annotation_dict(&mut self, dict: &Dict) -> Result<Dict, DataError> {
        self.charge_value(0)?;
        let stamp = dict.name(b"Subtype") == Some(b"Stamp".as_slice());
        let mut out = Dict::new();
        for (key, value) in dict.iter() {
            if fdf_annot_skip_key(key.as_slice(), stamp) {
                continue;
            }
            self.dict_entry(&mut out, key, value, 1)?;
        }
        Ok(out)
    }

    fn charge_value(&mut self, depth: usize) -> Result<(), DataError> {
        if depth > MAX_DEPTH {
            return Err(DataError::ExportLimit("64 direct nesting levels"));
        }
        self.nodes = self.nodes.checked_sub(1).ok_or(DataError::ExportLimit("100,000 values"))?;
        // Includes delimiters, spacing and even the longest finite f64 in plain decimal form.
        self.charge(330)?;
        Ok(())
    }

    fn is_source_page(&self, dict: &Dict) -> Result<bool, DataError> {
        let Some(value) = dict.get(b"Type") else { return Ok(false) };
        let mut value = FdfValue::Borrowed(value);
        let mut seen = HashSet::new();
        for hops in 0..=MAX_DEPTH {
            match value.object() {
                Object::Name(name) => return Ok(matches!(name.as_slice(), b"Page" | b"Pages")),
                Object::Ref(reference) => {
                    if self.doc.generation(reference.num) != reference.generation || !seen.insert(*reference) {
                        return Ok(false);
                    }
                    if hops == MAX_DEPTH {
                        return Err(DataError::ExportLimit("64 Type reference levels"));
                    }
                    value = FdfValue::Indirect(self.doc.get(*reference));
                }
                _ => return Ok(false),
            }
        }
        Err(DataError::ExportLimit("64 Type reference levels"))
    }

    fn copy(&mut self, value: &Object, depth: usize) -> Result<Object, DataError> {
        self.charge_value(depth)?;
        Ok(match value {
            Object::Ref(source) => {
                let number = if let Some(number) = self.numbers.get(source) {
                    *number
                } else {
                    let (index, number) = self.slot()?;
                    self.numbers.insert(*source, number);
                    self.pending.push((*source, index));
                    number
                };
                Object::Ref(ObjRef::new(number, 0))
            }
            Object::Array(values) => {
                if values.len() > self.nodes {
                    return Err(DataError::ExportLimit("100,000 values"));
                }
                let mut out = Vec::new();
                for value in values {
                    out.push(self.copy(value, depth + 1)?);
                }
                Object::Array(out)
            }
            // Source page links must not drag page contents or the page tree into an FDF.
            Object::Dict(dict) if self.is_source_page(dict)? => Object::Null,
            Object::Dict(dict) => Object::Dict(self.dict(dict, depth)?),
            Object::String(s) => {
                self.charge(s.bytes.len().saturating_mul(4))?;
                value.clone()
            }
            Object::Name(name) => {
                self.charge(name.len().saturating_mul(3))?;
                value.clone()
            }
            // A PDF stream can only be an indirect object, never a dictionary/array value.
            Object::Stream(_) => return Err(DataError::Malformed("FDF export encountered a direct stream".into())),
            other => other.clone(),
        })
    }

    fn finish(&mut self, doc: &Document) -> Result<(), DataError> {
        let mut cursor = 0;
        while let Some((source, index)) = self.pending.get(cursor).copied() {
            // ISO 32000-2 §7.3.10: an absent or stale reference denotes null. Keep reader
            // errors distinct so damaged objects cannot be silently lost during export.
            let value = if doc.generation(source.num) != source.generation || self.source_pages.contains(&source) {
                std::sync::Arc::new(Object::Null)
            } else {
                match doc.try_get(source.num) {
                    Ok(value) => value,
                    Err(pdfcraft_cos::CosError::MissingObject(_)) => std::sync::Arc::new(Object::Null),
                    Err(error) => return Err(error.into()),
                }
            };
            let copied = match &*value {
                Object::Stream(stream) => {
                    self.charge(stream.raw.len())?;
                    Object::Stream(pdfcraft_cos::Stream { dict: self.dict(&stream.dict, 0)?, raw: stream.raw.clone() })
                }
                other => self.copy(other, 0)?,
            };
            let slot = self.objects.get_mut(index).ok_or_else(|| DataError::Malformed("FDF object slot is missing".into()))?;
            *slot = copied;
            cursor += 1;
        }
        Ok(())
    }
}

/// FDF with field values and/or comments, a stamp with its appearance. Each comment is an
/// indirect object of the FDF, so a reply's `/IRT` can point at its parent's object there
/// (§12.7.8.3.1). Nested values are copied and renumbered, including shared or cyclic graphs.
/// Source `/Page` and `/Pages` dictionaries become null at every copy depth.
/// Refuses exports above the object, value, direct-depth or data budget instead of losing data.
pub fn export_fdf(doc: &Document, comments: bool, fields: bool, file: &str) -> Result<Vec<u8>, DataError> {
    let mut copy = FdfCopy::new(doc);
    copy.charge(file.len().saturating_mul(8))?;
    let mut body: Vec<u8> = b"<< /FDF << ".to_vec();
    // Comment dictionaries, written after the root as objects 2, 3, …
    if fields {
        body.extend_from_slice(b"/Fields [");
        for f in pdfcraft_forms::fields(doc) {
            if matches!(f.kind, FieldKind::PushButton | FieldKind::Signature) {
                continue;
            }
            // Field dictionary, /T string and /V scalar/array, plus every emitted list
            // entry. Other field kinds emit only their first value (or a default).
            let field_nodes = if matches!(f.kind, FieldKind::List) && f.value.len() > 1 { f.value.len().saturating_add(3) } else { 3 };
            copy.nodes = copy.nodes.checked_sub(field_nodes).ok_or(DataError::ExportLimit("100,000 values"))?;
            copy.charge(f.name.len().saturating_mul(8).saturating_add(100))?;
            for value in &f.value {
                copy.charge(value.len().saturating_mul(8).saturating_add(100))?;
            }
            body.extend_from_slice(b"<< /T ");
            body.extend(pdf_string(&f.name));
            body.extend_from_slice(b" /V ");
            match f.kind {
                FieldKind::CheckBox | FieldKind::Radio => {
                    let v = f.export_values().first().cloned().unwrap_or_else(|| "Off".into());
                    pdfcraft_cos::serialize(&Object::Name(pdfcraft_forms::name_bytes(&v)), &mut body);
                }
                FieldKind::List if f.value.len() > 1 => {
                    pdfcraft_cos::serialize(&Object::Array(f.value.iter().map(|v| Object::String(PdfString::text(v))).collect()), &mut body);
                }
                _ => body.extend(pdf_string(f.value.first().map(String::as_str).unwrap_or(""))),
            }
            body.extend_from_slice(b" >> ");
        }
        body.extend_from_slice(b"] ");
    }
    if comments {
        // Keep the page/array owners once. Handles retain positions, never annotation
        // bodies: the document cache can evict and reparse even a repeated source reference.
        let pages = pdfcraft_model::pages(doc);
        // Page discovery accepts a leaf with no /Type: the export keeps these out by reference too.
        copy.source_pages = pages.iter().map(|p| p.obj).collect();
        let mut arrays = Vec::new();
        let mut picked: Vec<(Option<ObjRef>, usize, usize)> = Vec::new();
        for (pi, page) in pages.iter().enumerate() {
            let owner = page.dict.get(b"Annots").map(|value| FdfValue::resolve(doc, value));
            let before = picked.len();
            if let Some(values) = owner.as_ref().and_then(|owner| owner.object().as_array()) {
                for (ai, a) in values.iter().enumerate() {
                    let value = FdfValue::resolve(doc, a);
                    let Some(d) = value.object().as_dict() else { continue };
                    if d.name(b"Subtype").is_some_and(|sub| SUBTYPES.iter().any(|(s, _)| s.as_bytes() == sub)) {
                        if picked.len() >= MAX_FDF_OBJECTS {
                            return Err(DataError::ExportLimit("100,000 comments"));
                        }
                        picked.push((a.as_ref(), pi, ai));
                    }
                }
            }
            // Empty/unselected arrays need no owner. Resolve subsequent pages only after
            // this page passes the cap, rather than loading them all before discovery.
            arrays.push(if picked.len() > before { owner } else { None });
        }
        let mut numbers = HashMap::new();
        for (source, _, _) in &picked {
            let (_, number) = copy.slot()?;
            if let Some(source) = source {
                numbers.insert(*source, number);
            }
        }
        copy.numbers = numbers.clone();
        let count = picked.len();
        for (index, (_, pi, ai)) in picked.into_iter().enumerate() {
            let annotation = arrays
                .get(pi)
                .and_then(Option::as_ref)
                .and_then(|owner| owner.object().as_array())
                .and_then(|values| values.get(ai))
                .ok_or_else(|| DataError::Malformed("FDF annotation slot is missing".into()))?;
            let value = FdfValue::resolve(doc, annotation);
            let d = value.object().as_dict().ok_or_else(|| DataError::Malformed("FDF comment is not a dictionary".into()))?;
            // A reply points at its parent's object in this FDF; a parent that isn't exported
            // leaves the reply unthreaded.
            let irt = d.get(b"IRT").and_then(Object::as_ref).and_then(|r| numbers.get(&r)).copied();
            let mut d = copy.annotation_dict(d)?;
            if let Some(num) = irt {
                d.set(b"IRT".to_vec(), Object::Ref(ObjRef::new(num, 0)));
            }
            d.set(b"Page".to_vec(), Object::Int(pi as i64));
            let slot = copy.objects.get_mut(index).ok_or_else(|| DataError::Malformed("FDF comment slot is missing".into()))?;
            *slot = Object::Dict(d);
        }
        body.extend_from_slice(b"/Annots [");
        for i in 0..count {
            let _ = write!(body, "{} 0 R ", i + 2);
        }
        body.extend_from_slice(b"] ");
    }
    body.extend_from_slice(b"/F ");
    body.extend(pdf_string(file));
    body.extend_from_slice(b" >> >>");
    copy.finish(doc)?;
    let mut out = b"%FDF-1.2\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::with_capacity(copy.objects.len() + 1);
    offsets.push(out.len());
    out.extend_from_slice(b"1 0 obj\n");
    out.extend(body);
    out.extend_from_slice(b"\nendobj\n");
    for (i, object) in copy.objects.into_iter().enumerate() {
        offsets.push(out.len());
        let _ = writeln!(out, "{} 0 obj", i + 2);
        pdfcraft_cos::serialize(&object, &mut out);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    let _ = write!(out, "xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1);
    for o in offsets {
        let _ = writeln!(out, "{o:010} 00000 n ");
    }
    let _ = write!(out, "trailer\n<< /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n");
    Ok(out)
}

/// What one FDF import may copy out of the file. A field tree or comment that repeats a reference
/// level after level would otherwise expand a small file into millions of values.
const MAX_FDF_IMPORT_VALUES: usize = 1_000_000;

pub(crate) struct ImportBudget {
    values: usize,
    bytes: usize,
    /// What the import may still decode to measure embedded files (the data is dropped as soon
    /// as it is counted), over all of its comments. Each file is measured once: the report names
    /// a file once over the whole import ([`CopiedFiles`]).
    measure: usize,
}

/// At most this much embedded-file data is decoded, over a whole import, to say how big a file is.
pub(crate) const MAX_MEASURED_BYTES: usize = 16 * 1024 * 1024;

/// Whether measuring may decode `stream`: every filter it names is a general-purpose one (ISO
/// 32000-2 §7.4.1, Table 6). An image codec, a name it doesn't know, or a `/Filter` that is not a
/// name or an array of names is not decoded, so it spends none of the allowance.
fn measurable(stream: &pdfcraft_cos::Stream) -> bool {
    let general = |n: &[u8]| {
        matches!(
            n,
            b"FlateDecode"
                | b"Fl"
                | b"LZWDecode"
                | b"LZW"
                | b"ASCIIHexDecode"
                | b"AHx"
                | b"ASCII85Decode"
                | b"A85"
                | b"RunLengthDecode"
                | b"RL"
                | b"Crypt"
        )
    };
    match stream.dict.get(b"Filter") {
        None | Some(Object::Null) => true,
        Some(Object::Name(n)) => general(n),
        Some(Object::Array(a)) => a.iter().all(|f| f.as_name().is_some_and(general)),
        Some(_) => false,
    }
}

impl ImportBudget {
    /// The decoded length of `stream`, measured within what is left of the allowance (the data is
    /// dropped at once), or `None` when it can't be: a filter measuring doesn't decode
    /// ([`measurable`], or a chain longer than the decoder takes; nothing is spent), damaged data,
    /// or too much for the allowance. The allowance pays for the stream's stored length first, so
    /// the input is bounded as well as the output (a stream too long for what is left is not
    /// decoded). Then it pays for every byte each filter stage decodes, all the stages together
    /// held to what is left ([`pdfcraft_filters::decode_counted`]), so a chain whose middle stages
    /// make megabytes that the last one shrinks costs those megabytes. A decoding that fails
    /// spends what its stages decoded before it stopped.
    fn measure(&mut self, stream: &pdfcraft_cos::Stream) -> Option<usize> {
        let chain = stream.filters();
        if !measurable(stream) || chain.len() > pdfcraft_filters::MAX_CHAIN {
            return None;
        }
        let left = self.measure.checked_sub(stream.raw.len()).filter(|left| *left > 0)?;
        let (size, spent) = match pdfcraft_filters::decode_counted(&chain, &stream.raw, left) {
            Ok((data, spent)) => (Some(data.len()), spent),
            Err((_, spent)) => (None, spent),
        };
        self.measure = left.saturating_sub(spent);
        size
    }

    pub(crate) fn new() -> Self {
        Self { values: MAX_FDF_IMPORT_VALUES, bytes: MAX_FDF_BYTES, measure: MAX_MEASURED_BYTES }
    }

    fn spend(&mut self, values: usize, bytes: usize) -> Result<(), DataError> {
        match (self.values.checked_sub(values), self.bytes.checked_sub(bytes)) {
            (Some(v), Some(b)) => {
                (self.values, self.bytes) = (v, b);
                Ok(())
            }
            _ => Err(DataError::Malformed(format!(
                "the file expands to more than {MAX_FDF_IMPORT_VALUES} values or {} MiB of text",
                MAX_FDF_BYTES >> 20
            ))),
        }
    }
}

/// Where [`deep`] copies to: the document, and the streams already copied into it (by their
/// reference in the FDF), so a stream two comments share is copied once. `files` notes the
/// embedded files the copy brought in, for the report.
struct DeepTarget<'a> {
    doc: &'a mut Document,
    streams: HashMap<ObjRef, ObjRef>,
    files: CopiedFiles,
}

/// The embedded files the import's copies brought into the document, each a stream `deep` copied
/// (by its reference in the document). The current comment's files are `pending` until it is
/// placed ([`CopiedFiles::commit`]) or left out ([`CopiedFiles::discard`]). A file is reported
/// once over the whole import, with the first placed comment that holds it, and only the first
/// [`MAX_LISTED_FILES`] of the import keep their names (cut to [`MAX_NAME_CHARS`]): the rest are
/// counted. Only that is kept, not the file specifications, so what the report holds stays small
/// whatever inline data a comment carries and however often the file repeats a comment.
#[derive(Default)]
struct CopiedFiles {
    /// The current comment's files not reported yet, each with its name while the import's list
    /// has room.
    pending: Vec<(ObjRef, Option<String>)>,
    pending_seen: HashSet<ObjRef>,
    pending_named: usize,
    /// Every file reported so far.
    reported: HashSet<ObjRef>,
    /// How many of them were listed by name.
    listed: usize,
}

impl CopiedFiles {
    fn note(&mut self, stream: ObjRef, name: impl FnOnce() -> String) {
        if self.reported.contains(&stream) || !self.pending_seen.insert(stream) {
            return;
        }
        let name = (self.listed + self.pending_named < MAX_LISTED_FILES).then(|| cut_name(name()));
        self.pending_named += usize::from(name.is_some());
        self.pending.push((stream, name));
    }

    /// The current comment was placed: its files are reported. Gives those listed by name, and
    /// how many more there are.
    fn commit(&mut self) -> (Vec<(String, ObjRef)>, usize) {
        let mut named = Vec::new();
        let mut unlisted = 0;
        for (stream, name) in self.pending.drain(..) {
            self.reported.insert(stream);
            match name {
                Some(name) => named.push((name, stream)),
                None => unlisted += 1,
            }
        }
        self.listed += named.len();
        self.pending_seen.clear();
        self.pending_named = 0;
        (named, unlisted)
    }

    /// The current comment was left out: none of its files is reported for it.
    fn discard(&mut self) {
        self.pending.clear();
        self.pending_seen.clear();
        self.pending_named = 0;
    }

    /// Note the embedded files of `spec`, a dictionary as [`deep`] copied it: the streams of its
    /// `/EF` (named by the specification's `/UF` or `/F`) and of its related-files arrays (`/RF`,
    /// each stream named by the string before it, ISO 32000-2 §7.11.4.2). In a copy, a reference
    /// is always a stream that was copied (other objects are copied in place, and a page or a
    /// cycle becomes null), so an entry `deep` dropped is not reported; the names are read as
    /// held, since a reference in the copy points into the document, not the FDF.
    fn note_spec(&mut self, spec: &Dict) {
        let text = |o: &Object| match o {
            Object::String(s) => Some(s.to_text()),
            Object::Name(n) => Some(pdfcraft_forms::name_text(n)),
            _ => None,
        };
        let spec_name = || spec.get(b"UF").and_then(text).or_else(|| spec.get(b"F").and_then(text)).unwrap_or_else(|| "unnamed file".to_string());
        if let Some(Object::Dict(ef)) = spec.get(b"EF") {
            for (_, entry) in ef.iter() {
                if let Object::Ref(r) = entry {
                    self.note(*r, spec_name);
                }
            }
        }
        if let Some(Object::Dict(rf)) = spec.get(b"RF") {
            for (_, related) in rf.iter() {
                let Object::Array(related) = related else { continue };
                for pair in related.chunks(2) {
                    if let [name, Object::Ref(r)] = pair {
                        self.note(*r, || text(name).unwrap_or_else(spec_name));
                    }
                }
            }
        }
    }
}

/// A comment or file name for the report, cut to [`MAX_NAME_CHARS`] characters.
fn cut_name(t: String) -> String {
    t.chars().take(MAX_NAME_CHARS).collect()
}

/// How deeply [`deep`] follows a comment's objects, references included. A form that draws a form
/// costs four levels (the reference, the stream's dictionary, `/Resources`, `/XObject`), and
/// export writes a chain of them however long, so this leaves room for one sixty forms deep.
const MAX_COPY_DEPTH: usize = 4 * MAX_DEPTH;

/// Copy an object out of another document, resolving references. A reference back to an object
/// being copied becomes null. A stream (an appearance and the images and forms it draws) becomes
/// an object of `dst`, its data charged to the budget. Objects nested past [`MAX_COPY_DEPTH`] are
/// an error, not a partial copy: the comment would arrive with part of its appearance missing.
fn deep(
    src: &Document,
    dst: &mut DeepTarget,
    o: &Object,
    depth: usize,
    path: &mut Vec<ObjRef>,
    budget: &mut ImportBudget,
) -> Result<Object, DataError> {
    budget.spend(1, 0)?;
    if depth > MAX_COPY_DEPTH {
        return Err(DataError::Malformed(format!("a comment's objects nest more than {MAX_COPY_DEPTH} levels deep")));
    }
    Ok(match o {
        Object::Ref(r) => {
            if path.contains(r) {
                return Ok(Object::Null);
            }
            if let Some(copied) = dst.streams.get(r) {
                return Ok(Object::Ref(*copied));
            }
            let target = src.get(*r);
            if let Object::Stream(stream) = target.as_ref() {
                budget.spend(0, stream.raw.len())?;
                path.push(*r);
                let dict = deep(src, dst, &Object::Dict(stream.dict.clone()), depth + 1, path, budget);
                path.pop();
                let Object::Dict(mut dict) = dict? else { return Ok(Object::Null) };
                dict.remove(b"Length");
                let copied = dst.doc.add(Object::Stream(pdfcraft_cos::Stream { dict, raw: stream.raw.clone() }));
                dst.streams.insert(*r, copied);
                return Ok(Object::Ref(copied));
            }
            path.push(*r);
            let copy = deep(src, dst, &target, depth + 1, path, budget);
            path.pop();
            copy?
        }
        Object::Array(a) => Object::Array(a.iter().map(|x| deep(src, dst, x, depth + 1, path, budget)).collect::<Result<_, _>>()?),
        // A page or page tree the comment reaches is the file's, not the comment's: copied in, it
        // would bring its contents along (as export, which nulls them; `resolve` bounds the hops
        // of an indirect /Type).
        Object::Dict(d) if d.get(b"Type").is_some_and(|t| matches!(src.resolve(t).as_name(), Some(b"Page" | b"Pages"))) => Object::Null,
        Object::Dict(d) => {
            let copy: Dict = d.iter().map(|(k, v)| Ok((k.clone(), deep(src, dst, v, depth + 1, path, budget)?))).collect::<Result<_, DataError>>()?;
            // A file specification with embedded files brings them into the document under
            // whatever key holds it (`/FS`, `/AF` or any other) on whatever kind of comment: the
            // streams its copy holds are noted here, so the report misses none and lists only
            // what was copied.
            dst.files.note_spec(&copy);
            Object::Dict(copy)
        }
        // A stream is always an indirect object (ISO 32000-2 §7.3.8); one held directly is not
        // read.
        Object::Stream(_) => Object::Null,
        Object::String(s) => {
            budget.spend(0, s.bytes.len())?;
            o.clone()
        }
        Object::Name(n) => {
            budget.spend(0, n.len())?;
            o.clone()
        }
        other => other.clone(),
    })
}

/// Read an FDF field tree. A field listed again beneath itself is skipped.
pub(crate) fn walk_fdf(
    fdf: &Document,
    list: &[Object],
    prefix: &str,
    out: &mut Vec<(String, Vec<String>)>,
    depth: usize,
    path: &mut Vec<ObjRef>,
    budget: &mut ImportBudget,
) -> Result<(), DataError> {
    if depth > 32 {
        return Ok(());
    }
    for f in list {
        budget.spend(1, 0)?;
        let held;
        let field = match f {
            Object::Ref(r) if path.contains(r) => continue,
            Object::Ref(r) => {
                held = fdf.get(*r);
                &*held
            }
            direct => direct,
        };
        let Some(d) = field.as_dict() else { continue };
        let Some(t) = d.get(b"T").and_then(|t| fdf.resolve(t).as_string().map(|s| s.to_text())) else { continue };
        let full = if prefix.is_empty() { t } else { format!("{prefix}.{t}") };
        budget.spend(0, full.len())?;
        if let Some(v) = d.get(b"V").map(|v| fdf.resolve(v)) {
            // Each value is charged as it is decoded, before the next: an array of references to
            // one long string is not decoded whole and then refused.
            let mut vals: Vec<String> = Vec::new();
            let keep = |vals: &mut Vec<String>, s: String, budget: &mut ImportBudget| -> Result<(), DataError> {
                budget.spend(1, s.len())?;
                vals.push(s);
                Ok(())
            };
            match &*v {
                Object::String(s) => keep(&mut vals, s.to_text(), budget)?,
                Object::Name(n) => keep(&mut vals, pdfcraft_forms::name_text(n), budget)?,
                Object::Array(a) => {
                    budget.spend(a.len(), 0)?;
                    for x in a {
                        if let Some(s) = fdf.resolve(x).as_string() {
                            keep(&mut vals, s.to_text(), budget)?;
                        }
                    }
                }
                _ => {}
            }
            out.push((full.clone(), vals));
        }
        if let Some(kids) = d.get(b"Kids").map(|k| fdf.resolve(k))
            && let Some(kids) = kids.as_array()
        {
            let entered = f.as_ref().map(|r| path.push(r)).is_some();
            let walked = walk_fdf(fdf, kids, &full, out, depth + 1, path, budget);
            if entered {
                path.pop();
            }
            walked?;
        }
    }
    Ok(())
}

pub(crate) fn fdf_body(fdf: &Document) -> Result<Dict, DataError> {
    let root = fdf.root().ok_or_else(|| DataError::Malformed("no /Root".into()))?;
    fdf.get(root)
        .as_dict()
        .and_then(|d| d.get(b"FDF").cloned())
        .map(|f| fdf.resolve(&f))
        .and_then(|f| f.as_dict().cloned())
        .ok_or(DataError::UnknownFormat)
}

/// At most this many embedded files of one import are listed by name in the report; the rest are
/// counted.
const MAX_LISTED_FILES: usize = 16;
/// A comment or file name in the report is cut to this many characters.
const MAX_NAME_CHARS: usize = 200;

/// The files the comment named `comment` brought in, as [`CopiedFiles::commit`] listed them (from
/// a `FileAttachment` comment's `/FS`, and any other file specification on any kind of comment),
/// one per stream copied into `doc`. The size is what the data really is: the stream's length when
/// it has no filter, else its decoded length (measured within [`MAX_MEASURED_BYTES`] for the whole
/// import, the data dropped at once), else the stored length (`stored`: the data couldn't be
/// decoded within that allowance). The file's own `/Params /Size` is never taken as the size; when
/// it says something else it is kept as `declared`.
fn attachments_of(doc: &Document, comment: &str, files: &[(String, ObjRef)], budget: &mut ImportBudget) -> Vec<Attachment> {
    let name = cut_name(comment.to_string());
    let mut out = Vec::new();
    for (file, r) in files {
        let stream = doc.get(*r);
        let Object::Stream(stream) = &*stream else { continue };
        let declared = stream
            .dict
            .get(b"Params")
            .and_then(|p| p.as_dict().and_then(|p| p.get(b"Size")).and_then(Object::as_int))
            .and_then(|n| usize::try_from(n).ok());
        // Unfiltered data is the file as it is; anything else is measured decoded, or not at all.
        let measured = if stream.filters().is_empty() && measurable(stream) { Some(stream.raw.len()) } else { budget.measure(stream) };
        let (size, stored) = match measured {
            Some(n) => (n, false),
            None => (stream.raw.len(), true),
        };
        let declared = declared.filter(|d| *d != size);
        out.push(Attachment { comment: name.clone(), file: file.clone(), size, stored, declared });
    }
    out
}

pub(crate) fn import_fdf(doc: &mut Document, bytes: &[u8]) -> Result<Report, DataError> {
    let fdf = Document::open(std::sync::Arc::new(bytes.to_vec())).map_err(|e| DataError::Malformed(e.to_string()))?;
    let body = fdf_body(&fdf)?;
    let mut report = Report::default();
    let mut budget = ImportBudget::new();
    // Fields (with /Kids for hierarchical names).
    let mut values = Vec::new();
    if let Some(list) = body.get(b"Fields").map(|f| fdf.resolve(f)).and_then(|f| f.as_array().cloned()) {
        walk_fdf(&fdf, &list, "", &mut values, 0, &mut Vec::new(), &mut budget)?;
    }
    // Comments: parents first, then replies (whose /IRT needs the parent's new reference).
    let pages: Vec<ObjRef> = pdfcraft_model::pages(doc).iter().map(|p| p.obj).collect();
    let mut placed: HashMap<ObjRef, ObjRef> = HashMap::new();
    let mut later: HashMap<ObjRef, (ObjRef, Option<ObjRef>, Option<String>)> = HashMap::new();
    let mut copied_streams: HashMap<ObjRef, ObjRef> = HashMap::new();
    let mut copied_files = CopiedFiles::default();
    for a in body.get(b"Annots").map(|a| fdf.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default() {
        let Some(mut src) = fdf.resolve(&a).as_dict().cloned() else { continue };
        // Only a comment of a known type on a page of this document is copied in: its streams
        // become objects of the document.
        let on_page = src.get(b"Page").and_then(|p| fdf.resolve(p).as_int()).and_then(|p| usize::try_from(p).ok()).is_some_and(|p| p < pages.len());
        let known =
            src.get(b"Subtype").map(|s| fdf.resolve(s)).is_some_and(|s| s.as_name().is_some_and(|s| SUBTYPES.iter().any(|(x, _)| x.as_bytes() == s)));
        if !on_page || !known {
            continue;
        }
        // The parent is another comment: link it below rather than copying it in.
        let irt = src.get(b"IRT").cloned();
        src.remove(b"IRT");
        // The pop-up is an annotation of its own (/Popup shall be an indirect reference, ISO
        // 32000-2 Table 172): copied in, it would become a direct dictionary. A new one is
        // placed on the page below, as the XFDF import does.
        let popup = src.get(b"Popup").map(|p| fdf.resolve(p)).and_then(|p| p.as_dict().cloned());
        src.remove(b"Popup");
        // The comment's page is `/Page` here (§12.7.8.3.4, Table 254); a `/P` the file holds
        // anyway points into the file and is replaced below, so it is not copied (nor what it
        // reaches).
        src.remove(b"P");
        // An action (/A) or additional-actions dictionary (/AA) is code or a launch target from an
        // untrusted file, and the XFDF import never carries one: neither is copied. The drop is
        // recorded so it is not silent.
        let mut had_action = false;
        for key in [b"A".as_slice(), b"AA".as_slice()] {
            had_action |= src.remove(key).is_some();
        }
        if had_action {
            report.actions_dropped.push(text_of(&fdf, &src, b"NM").unwrap_or_else(|| "comment".to_string()));
        }
        // PdfCraft's own mark for an appearance it drew with `?` says something about this
        // document's drawing, not the file's: carried in, it would make the edit report text drawn
        // with `?` that PdfCraft never drew, a notice the interface shows before the others.
        pdfcraft_fonts::set_undrawn_mark(&mut src, None);
        // A redaction mark is always drawn by PdfCraft (see `place`): its appearance is not copied.
        if src.get(b"Subtype").is_some_and(|s| fdf.resolve(s).as_name() == Some(b"Redact".as_slice())) {
            src.remove(b"AP");
        }
        let mut path: Vec<ObjRef> = a.as_ref().into_iter().collect();
        // What an earlier comment that was left out noted is not reported for this one.
        copied_files.discard();
        let mut target = DeepTarget { doc: &mut *doc, streams: std::mem::take(&mut copied_streams), files: std::mem::take(&mut copied_files) };
        let copy = deep(&fdf, &mut target, &Object::Dict(src), 0, &mut path, &mut budget);
        copied_streams = target.streams;
        copied_files = target.files;
        let Object::Dict(mut d) = copy? else { continue };
        let Some(page) = d.get(b"Page").and_then(Object::as_int).and_then(|p| usize::try_from(p).ok()).and_then(|p| pages.get(p).copied()) else {
            continue;
        };
        if !d.name(b"Subtype").is_some_and(|s| SUBTYPES.iter().any(|(x, _)| x.as_bytes() == s)) {
            continue;
        }
        d.remove(b"Page");
        d.set(b"P".to_vec(), Object::Ref(page));
        let r = place(doc, page, d)?;
        later.remove(&r);
        if let Some(rect) = popup.as_ref().and_then(|p| rect_strict(&fdf, p.get(b"Rect"))) {
            let open = popup.as_ref().and_then(|p| p.get(b"Open")).is_some_and(|o| matches!(&*fdf.resolve(o), Object::Bool(true)));
            add_popup(doc, page, r, &rect, open)?;
        }
        if let Some(fr) = a.as_ref() {
            placed.insert(fr, r);
        }
        if let Some(irt) = irt {
            let parent_name = fdf.resolve(&irt).as_dict().and_then(|p| text_of(&fdf, p, b"NM"));
            later.insert(r, (page, irt.as_ref(), parent_name));
        }
        report.comments += 1;
        // The embedded files of every file specification the copy brought in (a file attachment's
        // file is its content; any other comment's too) are kept but said in the report, not
        // slipped in: each once over the import, a bounded number by name.
        let (listed, unlisted) = copied_files.commit();
        // The name the placed comment has: one that clashed with a protected comment's was dropped
        // (see `place`), and naming the file by it would point at that other comment.
        let name = doc.get(r).as_dict().and_then(|d| text_of(doc, d, b"NM")).unwrap_or_else(|| "comment".to_string());
        report.attachments.extend(attachments_of(doc, &name, &listed, &mut budget));
        report.attachments_unlisted += unlisted;
    }
    for (r, (page, parent_obj, parent_name)) in later {
        // The parent imported from this file, else one already in the document with its name: on
        // the reply's page first, as names repeat across pages. The reply may bear that name
        // too, and is passed over.
        let named = |nm: String| find_on_page(doc, page, &nm, Some(r)).or_else(|| find_other(doc, &nm, Some(r)));
        let parent = parent_obj.and_then(|p| placed.get(&p).copied()).or_else(|| parent_name.and_then(named));
        if let Some(parent) = parent.filter(|p| *p != r) {
            doc.update_dict(r, |d| d.set(b"IRT".to_vec(), Object::Ref(parent)))?;
        }
    }
    apply_values(doc, &values, &mut report);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// File specifications nested in one comment over a long inline name, the outer ones with
    /// nothing embedded (`/EF null`): what the copy keeps for the report is the one stream it
    /// copied, named within [`MAX_NAME_CHARS`], not each specification with the inline data
    /// beneath it.
    #[test]
    fn the_copy_keeps_only_the_copied_streams_and_short_names_for_the_report() {
        let long = "N".repeat(1 << 20);
        let mut fs = format!("<< /UF ({long}) /EF << /F 2 0 R >> >>");
        for _ in 0..8 {
            fs = format!("<< /UF ({long}) /EF << /F 2 0 R >> /X {fs} >>");
        }
        for _ in 0..40 {
            fs = format!("<< /EF null /X {fs} >>");
        }
        let bytes = format!(
            "%FDF-1.2\n1 0 obj\n<< /FDF << /Annots [<< /Subtype /Text /NM (t1) /Page 0 /Rect [10 10 30 30] /FS {fs} >>] >> >>\nendobj\n\
             2 0 obj\n<< /Length 5 >>\nstream\nhello\nendstream\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n"
        );
        let open = || Document::open(std::sync::Arc::new(bytes.clone().into_bytes())).unwrap();
        let fdf = open();
        let mut doc = open();
        let annots = fdf_body(&fdf).unwrap().get(b"Annots").unwrap().as_array().unwrap().clone();
        let mut target = DeepTarget { doc: &mut doc, streams: HashMap::new(), files: CopiedFiles::default() };
        deep(&fdf, &mut target, &annots[0], 0, &mut Vec::new(), &mut ImportBudget::new()).unwrap();
        let files = target.files;
        assert_eq!(files.pending.len(), 1, "one stream was copied: {:?}", files.pending.len());
        let kept: usize = files.pending.iter().filter_map(|(_, name)| name.as_ref()).map(String::len).sum();
        assert!(kept < long.len(), "the report keeps {kept} bytes of names for one file");
    }
}
