//! The file of a file attachment comment (`/FS`, ISO 32000-2 §12.5.6.15) in XFDF and FDF.
//!
//! XFDF 3.0 (ISO 19444-1, "fileattachment") names the file in the comment's attributes and holds
//! its bytes in a `<data>` element, in the encodings an appearance's streams use too: `raw` data
//! still has its `filter`, `filtered` data has none left; either is `hex` or `ascii` text.
//!
//! Both directions are bounded. A comment whose file is left out, or can't be read, still travels:
//! the import records it, so it is not silent.

use pdfcraft_cos::{DecodeBudget, Stream};

use super::appearance::{attr, bytes_of_hex, hex_of};
use super::common::{el_text, esc, text_of};
use super::{Dict, Document, Object, PdfString};

/// At most this much attached file data in one export, and in one import, over all comments.
pub(crate) const MAX_FILE_BYTES: usize = 32 << 20;

/// The file specification of comment `d` and the reference to the embedded file it holds (`/UF` or
/// `/F` of its `/EF`); `None` when it holds none, such as a specification that only names a path.
fn embedded(doc: &Document, d: &Dict) -> Option<(Dict, Object)> {
    let spec = doc.resolve(d.get(b"FS")?).as_dict()?.clone();
    let files = doc.resolve(spec.get(b"EF")?);
    let files = files.as_dict()?;
    let file = [b"UF".as_slice(), b"F"].iter().filter_map(|k| files.get(k)).find(|f| matches!(&*doc.resolve(f), Object::Stream(_)))?.clone();
    Some((spec, file))
}

/// Why comment `d`, as an FDF import copied it, has no file to open, and whether what it holds is
/// of no use. Only Flate data that gives nothing is called unreadable: data past the allowance, and
/// data in an encoding this reader doesn't know, is kept as the file gave it.
pub(crate) fn unusable(doc: &Document, d: &Dict, budget: &mut DecodeBudget) -> Option<(&'static str, bool)> {
    let Some((_, file)) = embedded(doc, d) else { return Some((NOT_HELD, false)) };
    let file = doc.resolve(&file);
    let Object::Stream(stream) = &*file else { return Some((NOT_HELD, false)) };
    let flate = match stream.dict.get(b"Filter") {
        Some(Object::Name(n)) => n.as_slice() == b"FlateDecode",
        Some(Object::Array(a)) => !a.is_empty() && a.iter().all(|f| f.as_name() == Some(b"FlateDecode".as_slice())),
        _ => false,
    };
    if !flate {
        return None;
    }
    let nothing = match budget.decode_with_damage(doc, stream, usize::MAX) {
        Ok((data, damaged)) => damaged && data.is_empty(),
        Err(_) => true,
    };
    (nothing && budget.remaining() > 0).then_some(("its data can't be read", true))
}

const NOT_HELD: &str = "the data file doesn't hold it";

/// The name of the file comment `d` stands for.
pub(crate) fn file_name(doc: &Document, d: &Dict) -> Option<String> {
    let spec = doc.resolve(d.get(b"FS")?);
    let spec = spec.as_dict()?;
    text_of(doc, spec, b"UF").or_else(|| text_of(doc, spec, b"F"))
}

/// One entry of `Report::files_missing`: the comment, the file when its name is known, and why.
pub(crate) fn missing(comment: &str, file: Option<&str>, why: &str) -> String {
    match file {
        Some(file) => format!("{comment}: {file}: {why}"),
        None => format!("{comment}: {why}"),
    }
}

/// The size a file has before it is decoded, as far as it is known: its stored bytes, or the
/// `/Params /Size` it declares when that is more. A file past the allowance by this is left out
/// without spending any of it, so the smaller files after it still travel.
fn known_size(doc: &Document, stream: &Stream) -> usize {
    let declared = stream.dict.get(b"Params").map(|p| doc.resolve(p)).and_then(|p| p.as_dict().and_then(|p| p.int(b"Size")));
    stream.raw.len().max(declared.and_then(|n| usize::try_from(n).ok()).unwrap_or(0))
}

/// The attributes and the `<data>` element for the file of comment `d`; `None` when it has none.
/// When the file is past what is left of `budget`, or damaged, or when the document was opened
/// without the password its attached files need, only its name and type are written.
pub(crate) fn write(doc: &Document, d: &Dict, budget: &mut DecodeBudget) -> Option<(String, String)> {
    let (_, file) = embedded(doc, d)?;
    let file = doc.resolve(&file);
    let Object::Stream(stream) = &*file else { return None };
    let fits = !doc.embedded_files_locked() && known_size(doc, stream) <= budget.remaining();
    let data = if fits { budget.decode_strict(doc, stream).ok() } else { None };
    let mut attrs = String::new();
    let put = |attrs: &mut String, name: &str, value: Option<String>| {
        if let Some(v) = value {
            attrs.push_str(&format!(" {name}=\"{}\"", esc(&v)));
        }
    };
    put(&mut attrs, "file", file_name(doc, d));
    put(&mut attrs, "mimetype", text_of(doc, &stream.dict, b"Subtype"));
    let Some(data) = data else { return Some((attrs, String::new())) };
    put(&mut attrs, "size", Some(data.len().to_string()));
    if let Some(params) = stream.dict.get(b"Params").map(|p| doc.resolve(p))
        && let Some(params) = params.as_dict()
    {
        put(&mut attrs, "creation", text_of(doc, params, b"CreationDate"));
        put(&mut attrs, "modification", text_of(doc, params, b"ModDate"));
    }
    let packed = Stream::flate(Dict::new(), &data);
    let element =
        format!("<data mode=\"raw\" encoding=\"hex\" length=\"{}\" filter=\"FlateDecode\">{}</data>", packed.raw.len(), hex_of(&packed.raw, true));
    Some((attrs, element))
}

/// The file specification for the file that `<fileattachment>` element `node` holds, its bytes an
/// object of `doc`. The reason is given when there is none to read.
pub(crate) fn read(doc: &mut Document, node: &craft_xml::El, budget: &mut DecodeBudget) -> Result<Object, String> {
    let data = node.child(craft_xml::Local("data")).ok_or(NOT_HELD)?;
    let text = el_text(data);
    let too_large = || format!("the attached files are larger than {} MiB", MAX_FILE_BYTES >> 20);
    // Refused by its length, or the size it declares, before any of the allowance is spent, so the
    // files after it are still read. Hexadecimal is two characters a byte, and line breaks.
    let declared = node.attr("size").and_then(|s| s.trim().parse::<usize>().ok()).unwrap_or(0);
    if declared > budget.remaining() || text.len() / 2 > budget.remaining().saturating_add(budget.remaining() / 40) {
        return Err(too_large());
    }
    let raw = match attr(data, "encoding").map(str::to_ascii_lowercase).as_deref() {
        Some("hex") => bytes_of_hex(&text).ok_or("its data is not hexadecimal")?,
        Some("ascii") | None => text.into_bytes(),
        Some(other) => return Err(format!("its data has an unknown encoding, {other}")),
    };
    // `filtered` data is already decoded: a filter named beside it no longer applies.
    let filtered = attr(data, "mode").is_some_and(|m| m.eq_ignore_ascii_case("filtered"));
    let mut coded = Dict::new();
    if let Some(filter) = attr(data, "filter").filter(|_| !filtered) {
        let names: Vec<Object> = filter.split_whitespace().map(|f| Object::name(f.trim_start_matches('/'))).collect();
        if !names.is_empty() {
            coded.set(b"Filter".to_vec(), Object::Array(names));
        }
    }
    let data = budget
        .decode_strict(doc, &Stream::from_raw(coded, raw))
        .map_err(|e| if budget.remaining() == 0 { too_large() } else { format!("its data can't be read: {e}") })?;

    let name = node.attr("file").map(str::trim).filter(|n| !n.is_empty()).unwrap_or("attachment");
    let mut params = Dict::new();
    // The size it has, not the one the file gives.
    params.set(b"Size".to_vec(), Object::Int(data.len() as i64));
    for (from, key) in [("creation", b"CreationDate".as_slice()), ("modification", b"ModDate")] {
        if let Some(date) = node.attr(from) {
            params.set(key.to_vec(), PdfString::text(date));
        }
    }
    let mut file = Dict::new();
    file.set(b"Type".to_vec(), Object::name("EmbeddedFile"));
    if let Some(mime) = node.attr("mimetype").filter(|m| !m.is_empty()).or_else(|| pdfcraft_model::mime_for_name(name)) {
        file.set(b"Subtype".to_vec(), Object::name(mime));
    }
    file.set(b"Params".to_vec(), Object::Dict(params));
    let file = doc.add(Object::Stream(Stream::flate(file, &data)));
    let mut files = Dict::new();
    files.set(b"F".to_vec(), Object::Ref(file));
    files.set(b"UF".to_vec(), Object::Ref(file));
    let mut spec = Dict::new();
    spec.set(b"Type".to_vec(), Object::name("Filespec"));
    spec.set(b"F".to_vec(), PdfString::text(name));
    spec.set(b"UF".to_vec(), PdfString::text(name));
    spec.set(b"EF".to_vec(), Object::Dict(files));
    Ok(Object::Ref(doc.add(Object::Dict(spec))))
}

/// The file specification of comment `d` as FDF carries it: its names, description and embedded
/// file. Other entries stay behind (related files, paths for one system). `left` is what this
/// export may still hold of attached files; without room, or without the password the attached
/// files need, the specification only names the file.
pub(crate) fn fdf_spec(doc: &Document, d: &Dict, left: &mut usize) -> Option<Dict> {
    let (spec, file) = embedded(doc, d)?;
    let mut out = Dict::new();
    out.set(b"Type".to_vec(), Object::name("Filespec"));
    for key in [b"F".as_slice(), b"UF", b"Desc"] {
        if let Some(v) = spec.get(key) {
            out.set(key.to_vec(), v.clone());
        }
    }
    let stored = match &*doc.resolve(&file) {
        Object::Stream(stream) => stream.raw.len(),
        _ => return None,
    };
    if !doc.embedded_files_locked()
        && let Some(rest) = left.checked_sub(stored)
    {
        *left = rest;
        let mut files = Dict::new();
        files.set(b"F".to_vec(), file.clone());
        files.set(b"UF".to_vec(), file);
        out.set(b"EF".to_vec(), Object::Dict(files));
    }
    Some(out)
}
