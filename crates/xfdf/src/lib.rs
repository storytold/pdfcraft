//! Comment and form data exchange (execution plan M5.6, M6.7). Layer L4.
//!
//! - **XFDF** (ISO 19444-1, Acrobat's "Export all to data file" / "Import comments", and form
//!   data): comments with their geometry, colours, flags, authors, dates, replies, pop-ups,
//!   ink, quadrilaterals, line ends, callouts, formatting (rich text, default style, border
//!   style and dashes, rotation, justification, fringe, line leaders) and a stamp's appearance;
//!   field values, nested by name.
//! - **FDF** (ISO 32000-2 §12.7.8): fields and comments in PDF syntax, with their appearances.
//! - Form data as **XML**, **CSV** and **tab-delimited text** (Acrobat's Export data formats).
//!
//! Import merges: a comment whose name (`/NM`) already exists on its page replaces it; field
//! values go through the form's own checks (formats, validation) and recalculate.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Write as _;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString};
use pdfcraft_forms::{FieldKind, FieldValue};

mod appearance;
mod common;
mod fdf;
mod xfdf;

#[cfg(test)]
use common::{MAX_DEPTH, MAX_XML_DEPTH, arr, nums_of, parse_hex, text_of, xml_nesting_depth};
use common::{check_form_xml_depth, el_text, esc, parse_form_xml, xml_name};
use craft_xfdf::grammar::SUBTYPES;
pub use craft_xfdf::grammar::is_xfdf_comments;
pub use fdf::export_fdf;
use fdf::{ImportBudget, fdf_body, import_fdf, walk_fdf};
#[cfg(test)]
use fdf::{MAX_FDF_BYTES, MAX_FDF_OBJECTS};
#[cfg(test)]
use xfdf::{LOCKED, find_by_name};
pub use xfdf::{
    Outline, comment_count, comment_outlines, comment_pages, comment_rects, comments_bounds, export_xfdf, export_xfdf_comments, import_comments,
};
use xfdf::{apply_values, import_xfdf};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_format;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum DataError {
    #[error("this file isn't XFDF, FDF, XML or text form data")]
    UnknownFormat,
    #[error("the file can't be read: {0}")]
    Malformed(String),
    #[error("nothing in the file matches this document")]
    NothingImported,
    /// Every value the file gave for this document's fields was refused ([`Report::rejected`]):
    /// the names, as the caller wants them said.
    #[error("the form refused every value in the file, so nothing was imported: {0}")]
    Refused(String),
    #[error("FDF export exceeds the {0} limit; no data was exported")]
    ExportLimit(&'static str),
    #[error(transparent)]
    Cos(#[from] pdfcraft_cos::CosError),
}

/// What export writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Xfdf,
    Fdf,
    Xml,
    Csv,
    Txt,
    /// An XFA form's data as an XML Data Package (the engine writes it; for a form without
    /// XFA packets it is the XML format).
    Xdp,
}

impl Format {
    pub fn from_extension(ext: &str) -> Option<Format> {
        Some(match ext.to_ascii_lowercase().as_str() {
            "xfdf" => Format::Xfdf,
            "fdf" => Format::Fdf,
            "xml" => Format::Xml,
            "xdp" => Format::Xdp,
            "csv" => Format::Csv,
            "txt" | "tab" | "tsv" => Format::Txt,
            _ => return None,
        })
    }
}

/// What import did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub comments: usize,
    pub fields: usize,
    /// Field values the form refused (format, validation, unknown options).
    pub rejected: Vec<String>,
    /// What the import left out of a comment it did import, each as "name: why" (an appearance
    /// it could not read: the comment is drawn from its other entries instead).
    pub skipped: Vec<String>,
    /// Comments whose action (/A or /AA) was not imported: an action can run code or open a file,
    /// so none is carried in. The comment itself is imported; each entry is its name.
    pub actions_dropped: Vec<String>,
}

/// Form data as XML, CSV or tab-delimited text (Acrobat's Export data formats).
pub fn export_data(doc: &Document, format: Format) -> String {
    let fields: Vec<(String, String)> = pdfcraft_forms::fields(doc)
        .into_iter()
        .filter(|f| !matches!(f.kind, FieldKind::PushButton | FieldKind::Signature))
        .map(|f| {
            let v = match f.kind {
                FieldKind::CheckBox | FieldKind::Radio if f.value.is_empty() => "Off".to_string(),
                _ => f.export_values().join(", "),
            };
            (f.name, v)
        })
        .collect();
    match format {
        Format::Xml | Format::Xdp => {
            let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<fields xmlns:xfdf=\"http://ns.adobe.com/xfdf-transition/\">\n");
            for (k, v) in &fields {
                let tag = xml_name(k);
                let orig = if tag == *k { String::new() } else { format!(" xfdf:original=\"{}\"", esc(k)) };
                let _ = writeln!(out, "<{tag}{orig}>{}</{tag}>", esc(v));
            }
            out.push_str("</fields>\n");
            out
        }
        Format::Csv => {
            // A formula-like cell gets a leading `'`, as in `merge_csv`; import takes it off again.
            let q = |s: &str| {
                let s = if csv_guarded(s) { format!("'{s}") } else { s.to_string() };
                if s.is_empty() || s.contains('\t') {
                    format!("\"{}\"", s.replace('"', "\"\""))
                } else {
                    let mut out = String::new();
                    craft_csv::push_field(&mut out, &s, ',');
                    out
                }
            };
            format!(
                "{}\n{}\n",
                fields.iter().map(|f| q(&f.0)).collect::<Vec<_>>().join(","),
                fields.iter().map(|f| q(&f.1)).collect::<Vec<_>>().join(",")
            )
        }
        _ => {
            // A formula-like cell gets a leading `'`, as in CSV; `tab_delimited` takes it off.
            let clean = |s: &str| {
                let s = if csv_guarded(s) { format!("'{s}") } else { s.to_string() };
                s.replace(['\t', '\n', '\r'], " ")
            };
            format!(
                "{}\n{}\n",
                fields.iter().map(|f| clean(&f.0)).collect::<Vec<_>>().join("\t"),
                fields.iter().map(|f| clean(&f.1)).collect::<Vec<_>>().join("\t")
            )
        }
    }
}

/// The field values in a form data file (FDF or XFDF) or a filled-in PDF form, in file order.
pub fn data_values(bytes: &[u8]) -> Result<Vec<(String, Vec<String>)>, DataError> {
    if bytes.starts_with(b"%FDF") {
        let fdf = Document::open(std::sync::Arc::new(bytes.to_vec())).map_err(|e| DataError::Malformed(e.to_string()))?;
        let body = fdf_body(&fdf)?;
        let mut values = Vec::new();
        let mut budget = ImportBudget::new();
        if let Some(list) = body.get(b"Fields").map(|f| fdf.resolve(f)).and_then(|f| f.as_array().cloned()) {
            walk_fdf(&fdf, &list, "", &mut values, 0, &mut Vec::new(), &mut budget)?;
        }
        return Ok(values);
    }
    if bytes.starts_with(b"%PDF") || bytes.windows(5).take(1024).any(|w| w == b"%PDF-") {
        let doc = Document::open(std::sync::Arc::new(bytes.to_vec())).map_err(|e| DataError::Malformed(e.to_string()))?;
        return Ok(pdfcraft_forms::fields(&doc)
            .into_iter()
            .filter(|f| !matches!(f.kind, FieldKind::PushButton | FieldKind::Signature))
            .map(|f| {
                let v = if matches!(f.kind, FieldKind::CheckBox | FieldKind::Radio) && f.value.is_empty() {
                    vec!["Off".to_string()]
                } else {
                    f.export_values()
                };
                (f.name, v)
            })
            .collect());
    }
    craft_xfdf::read_fields(bytes).map_err(|error| match error {
        craft_xfdf::Error::UnknownFormat => DataError::UnknownFormat,
        craft_xfdf::Error::Malformed(message) => DataError::Malformed(message),
    })
}

/// Merge Data Files into Spreadsheet: one CSV row per file, one column per field name (in the
/// order they first appear).
///
/// The names and values come from other people's files, and spreadsheet programs evaluate a cell
/// that starts with `=`, `+`, `-` or `@` (after any leading whitespace) as a formula. Such a cell
/// is written with a leading `'`, which keeps it text; a plain number such as `-12.5` is not.
pub fn merge_csv(files: &[Vec<(String, Vec<String>)>]) -> String {
    merge_csv_with_columns(files).0
}

/// Merge to CSV and report the number of distinct fields used to write the header.
pub fn merge_csv_with_columns(files: &[Vec<(String, Vec<String>)>]) -> (String, usize) {
    let mut columns: Vec<&str> = Vec::new();
    let mut known: HashSet<&str> = HashSet::new();
    for f in files {
        for (k, _) in f {
            if known.insert(k.as_str()) {
                columns.push(k);
            }
        }
    }
    let literal = |s: &str| if runs_as_formula(s) { format!("'{s}") } else { s.to_string() };
    let q = |s: &str| {
        let s = literal(s);
        if s.contains('\t') {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            let mut out = String::new();
            craft_csv::push_field(&mut out, &s, ',');
            out
        }
    };
    let mut out = columns.iter().map(|c| q(c)).collect::<Vec<_>>().join(",");
    out.push('\n');
    for f in files {
        // The first value of a name repeated in one file wins, as the scan it replaces found it.
        let mut by_name: HashMap<&str, &Vec<String>> = HashMap::new();
        for (k, v) in f {
            by_name.entry(k.as_str()).or_insert(v);
        }
        let row: Vec<String> = columns.iter().map(|c| by_name.get(c).map_or(String::new(), |v| q(&v.join(", ")))).collect();
        out.push_str(&row.join(","));
        out.push('\n');
    }
    (out, columns.len())
}

/// Whether a spreadsheet program runs CSV cell `s` as a formula: after any leading whitespace it
/// starts with `=` or `@`, or with `+` or `-` and is not a plain number.
fn runs_as_formula(s: &str) -> bool {
    let t = s.trim_start();
    match t.chars().next() {
        Some('=' | '@') => true,
        Some('+' | '-') => !t.parse::<f64>().is_ok_and(f64::is_finite),
        _ => false,
    }
}

/// Whether Export Data writes CSV cell `s` with a leading `'`: it runs as a formula, or it already
/// starts with `'` in front of one. That second case gets one more `'`, so [`csv_text`] can take
/// exactly one off on import and every value comes back unchanged.
fn csv_guarded(s: &str) -> bool {
    runs_as_formula(s.trim_start_matches('\''))
}

/// A CSV cell's text without the `'` that Export Data added (see [`csv_guarded`]).
fn csv_text(cell: String) -> String {
    match cell.strip_prefix('\'') {
        Some(rest) if csv_guarded(rest) => rest.to_string(),
        _ => cell,
    }
}

// Inspect the first logical record: tabs within quoted CSV cells are data. A quote
// in the middle of an unquoted TSV name stays literal, as in the TSV reader. `delimiters` are the
// characters a quoted CSV cell can start after.
fn has_tab_delimiter(text: &str, delimiters: &[char]) -> bool {
    let mut quoted = false;
    let mut cell_start = true;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
            }
            '"' if quoted || cell_start => {
                quoted = !quoted;
                cell_start = false;
            }
            '\t' if !quoted => return true,
            '\r' | '\n' if !quoted => return false,
            c if !quoted && delimiters.contains(&c) => cell_start = true,
            _ => cell_start = false,
        }
    }
    // An unclosed quote can be a literal TSV field-name character.
    quoted && text.lines().next().is_some_and(|line| line.contains('\t'))
}

/// Whether `text` is tab-delimited. A tab in quotes that start after a semicolon is data of a CSV
/// cell, unless the tabs give one of the form's field names: a field name can hold `;"` itself.
fn is_tab_delimited(doc: &Document, text: &str) -> bool {
    if has_tab_delimiter(text, &[',', ';']) {
        return true;
    }
    has_tab_delimiter(text, &[','])
        && text.lines().next().is_some_and(|head| {
            let names: HashSet<String> = head.split('\t').map(|name| csv_text(name.to_string())).collect();
            pdfcraft_forms::fields(doc).iter().any(|f| names.contains(&f.name))
        })
}

/// The character between the cells of CSV `text`: a comma when every name it gives in the first
/// record is one of the form's fields, else a semicolon if that finds more of them. Spreadsheet
/// programs set up for a decimal comma write CSV with semicolons.
fn csv_delimiter(doc: &Document, text: &str) -> char {
    let fields = pdfcraft_forms::fields(doc);
    let known: HashSet<&str> = fields.iter().map(|f| f.name.as_str()).collect();
    let found = |delimiter: char| {
        let (mut count, mut all) = (0, 0);
        craft_csv::parse_records(text, delimiter, '"', usize::MAX, |head| {
            let blank = matches!(head.as_slice(), [only] if only.is_empty());
            all = head.len();
            count = head.into_iter().filter(|name| known.contains(csv_text(name.clone()).as_str())).count();
            blank
        });
        (count, all)
    };
    let (commas, all) = found(',');
    if commas < all && found(';').0 > commas { ';' } else { ',' }
}

/// Form data from XML, CSV or tab-delimited text. `utf8` is false when the file isn't UTF-8 and
/// `text` has U+FFFD for what couldn't be read.
fn import_table(doc: &mut Document, text: &str, utf8: bool) -> Result<Report, DataError> {
    let mut report = Report::default();
    let t = text.trim_start_matches('\u{feff}');
    let values: Vec<(String, Vec<String>)> = if t.trim_start().starts_with('<') {
        check_form_xml_depth(t)?;
        let root = parse_form_xml(t).map_err(|e| DataError::Malformed(e.to_string()))?;
        root.elements()
            .map(|c| {
                let name = c.attr_local("original").map(str::to_owned).unwrap_or_else(|| c.local().to_string());
                // Comments and processing instructions do not end a field's character data.
                (name, vec![el_text(c)])
            })
            .collect()
    } else if is_tab_delimited(doc, t) {
        tab_delimited(t)?
    } else {
        let delimiter = csv_delimiter(doc, t);
        // Spreadsheet programs that write semicolons often save in the system's legacy code page.
        if delimiter == ';' && !utf8 {
            return Err(DataError::Malformed("it isn't UTF-8 text; save it again as CSV UTF-8".into()));
        }
        // CSV with quotes: a quoted value may hold delimiters, doubled quotes and line breaks.
        let mut records: Vec<(Vec<String>, bool)> = Vec::new();
        let mut record = Vec::new();
        let mut cur = String::new();
        let mut quoted = false;
        let mut has_quotes = false;
        let mut chars = t.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '"' if quoted && chars.peek() == Some(&'"') => {
                    cur.push('"');
                    chars.next();
                }
                '"' => {
                    quoted = !quoted;
                    has_quotes = true;
                }
                c if c == delimiter && !quoted => record.push(std::mem::take(&mut cur)),
                '\r' if !quoted && chars.peek() == Some(&'\n') => {}
                '\n' if !quoted => {
                    record.push(std::mem::take(&mut cur));
                    records.push((std::mem::take(&mut record), std::mem::take(&mut has_quotes)));
                }
                c => cur.push(c),
            }
        }
        record.push(cur);
        records.push((record, has_quotes));
        // Blank lines (such as the one a trailing line break leaves) are not records, but a
        // quoted empty value is a record that clears a field.
        let mut records =
            records.into_iter().filter(|(r, has_quotes)| *has_quotes || !matches!(r.as_slice(), [only] if only.is_empty())).map(|(r, _)| r);
        let (Some(head), Some(row)) = (records.next(), records.next()) else { return Err(DataError::UnknownFormat) };
        // Text exported from a one-field form has no tab to show for it (#1321). CSV quotes a
        // value with a comma, so one name over several unquoted cells is that text, not CSV.
        if head.len() == 1 && row.len() > 1 {
            tab_delimited(t)?
        } else {
            head.into_iter().zip(row).map(|(k, v)| (csv_text(k), vec![csv_text(v)])).collect()
        }
    };
    apply_values(doc, &values, &mut report);
    Ok(report)
}

/// Tab-delimited text: a row of names, a row of values.
fn tab_delimited(t: &str) -> Result<Vec<(String, Vec<String>)>, DataError> {
    let mut lines = t.lines();
    let (Some(head), Some(row)) = (lines.next(), lines.next()) else { return Err(DataError::UnknownFormat) };
    Ok(head.split('\t').map(|k| csv_text(k.to_string())).zip(row.split('\t')).map(|(k, v)| (k, vec![csv_text(v.to_string())])).collect())
}

/// Import comments and/or field values from XFDF, FDF, XML, CSV or tab-delimited text
/// (detected from the content). All or nothing: on an error `doc` is left as it was.
pub fn import(doc: &mut Document, bytes: &[u8]) -> Result<Report, DataError> {
    let mut work = doc.clone();
    let report = import_into(&mut work, bytes)?;
    *doc = work;
    Ok(report)
}

fn import_into(doc: &mut Document, bytes: &[u8]) -> Result<Report, DataError> {
    let report = if bytes.starts_with(b"%FDF") {
        import_fdf(doc, bytes)?
    } else {
        let text = String::from_utf8_lossy(bytes);
        let utf8 = matches!(text, std::borrow::Cow::Borrowed(_));
        let t = text.trim_start_matches('\u{feff}').trim_start();
        if t.starts_with("<?xml") || t.starts_with("<xfdf") || t.starts_with('<') {
            match import_xfdf(doc, t) {
                Err(DataError::UnknownFormat) => import_table(doc, t, utf8)?,
                other => other?,
            }
        } else {
            import_table(doc, &text, utf8)?
        }
    };
    if report.comments == 0 && report.fields == 0 && report.rejected.is_empty() {
        return Err(DataError::NothingImported);
    }
    Ok(report)
}
