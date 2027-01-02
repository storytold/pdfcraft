//! What each printer was last printed with (#2001): its paper, page sizing, two-sided choice and
//! whether it prints the pages in reverse, kept across restarts, so a label printer keeps 4 × 6 in
//! at Actual size while an office printer keeps A4 at Fit, and a printer that stacks its output
//! face up keeps Reverse pages. The printer printed to last is preselected the next time Print
//! opens.
//!
//! Copies, the pages to print (odd or even ones included), orientation and the Multiple /
//! Booklet / Poster layouts stay one job's choices, as before.

use super::{CUSTOM_SCALE, SizeMode, print::names, spool::Duplex};
use crate::print_paper::is_paper_name;

/// At most this many printers are remembered, the most recently printed to first (settings are
/// untrusted, and a long-gone queue shouldn't stay forever).
pub const MAX_PRINTERS: usize = 32;
/// A longer printer name in the settings file is refused (CUPS and Windows queue names are far
/// shorter).
pub(super) const MAX_NAME_BYTES: usize = 1024;

/// The paper, sizing, two-sided and page order choices a printer was last printed with.
#[derive(Clone, Debug, PartialEq)]
pub struct PrinterSetup {
    /// The paper's name: a standard size's canonical name, or a custom paper's (print.page-setup).
    pub paper: String,
    pub size: SizeMode,
    /// The percent `SizeMode::Custom` prints at.
    pub custom_scale: f64,
    /// `None` = the printer's own default.
    pub duplex: Option<Duplex>,
    /// Reverse pages: last page first, for a printer that stacks its output face up.
    pub reverse: bool,
}

/// Canonical case-insensitive key for comparing printer queue names across Windows and CUPS
/// (handles Unicode casing while callers preserve the original name for display/storage).
pub fn printer_name_key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Whether two printer queue names refer to the same queue, ignoring leading/trailing
/// whitespace and Unicode letter case.
pub fn printer_name_eq(a: &str, b: &str) -> bool {
    printer_name_key(a) == printer_name_key(b)
}

/// Keep at most [`MAX_PRINTERS`] unique, non-empty printer names within [`MAX_NAME_BYTES`]
/// for the per-printer `Print as image` compatibility list (#8527).
pub fn sanitize_compat_printers(printers: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in printers {
        if out.len() >= MAX_PRINTERS {
            break;
        }
        if name.trim().is_empty() || name.len() > MAX_NAME_BYTES || out.iter().any(|existing| printer_name_eq(existing, name)) {
            continue;
        }
        out.push(name.clone());
    }
    out
}

/// Put `setup` first for `printer`, replacing what it had, and drop the oldest past
/// [`MAX_PRINTERS`].
pub fn record(setups: &mut Vec<(String, PrinterSetup)>, printer: &str, setup: PrinterSetup) {
    setups.retain(|(name, _)| name != printer);
    setups.insert(0, (printer.to_string(), setup));
    setups.truncate(MAX_PRINTERS);
}

/// The setups for the settings file: the paper by its name (as `print_paper`), sizing and
/// two-sided by the names `doc_print` and the `print` setting use ([`names`]).
pub fn to_json(setups: &[(String, PrinterSetup)]) -> serde_json::Value {
    setups
        .iter()
        .map(|(printer, s)| {
            serde_json::json!({
                "printer": printer,
                "paper": s.paper,
                "size": names::size_mode(s.size),
                "custom_scale": s.custom_scale,
                "duplex": names::duplex(s.duplex),
                "reverse": s.reverse,
            })
        })
        .collect()
}

/// The setups read back from the settings file; `None` when it holds no list, so the caller
/// keeps what it has. An entry with an unknown or malformed value is skipped whole (a half-read
/// setup would print the label at the wrong size), as is a repeated printer.
pub fn from_json(v: &serde_json::Value) -> Option<Vec<(String, PrinterSetup)>> {
    let mut out: Vec<(String, PrinterSetup)> = Vec::new();
    for entry in v.as_array()?.iter() {
        if out.len() >= MAX_PRINTERS {
            break;
        }
        let Some(read) = read_entry(entry) else { continue };
        if out.iter().all(|(name, _)| *name != read.0) {
            out.push(read);
        }
    }
    Some(out)
}

fn read_entry(entry: &serde_json::Value) -> Option<(String, PrinterSetup)> {
    let printer = entry.get("printer")?.as_str().filter(|p| !p.is_empty() && p.len() <= MAX_NAME_BYTES)?;
    // A custom paper's name is kept even when the paper isn't on this list: it may be added again.
    let paper = entry.get("paper")?.as_str().filter(|name| is_paper_name(name))?.to_string();
    let custom_scale = entry.get("custom_scale")?.as_f64().filter(|s| CUSTOM_SCALE.contains(s))?;
    let size = names::parse_size_mode(entry.get("size")?.as_str()?, custom_scale)?;
    let duplex = names::parse_duplex(entry.get("duplex")?.as_str()?)?;
    // A file written before this was remembered has none: pages in order, as they printed then.
    let reverse = match entry.get("reverse") {
        None => false,
        Some(v) => v.as_bool()?,
    };
    Some((printer.to_string(), PrinterSetup { paper, size, custom_scale, duplex, reverse }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(paper: usize, size: SizeMode, duplex: Option<Duplex>) -> PrinterSetup {
        PrinterSetup { paper: pdfcraft_engine::print::PAPERS[paper].0.to_string(), size, custom_scale: 62.5, duplex, reverse: false }
    }

    #[test]
    fn setups_round_trip_through_the_settings_file() {
        let mut setups = Vec::new();
        // A printer that stacks its output face up keeps Reverse pages; the others don't.
        record(&mut setups, "Office", PrinterSetup { reverse: true, ..setup(4, SizeMode::Fit, Some(Duplex::LongEdge)) });
        record(&mut setups, "Label", setup(super::super::print::LABEL_PAPER, SizeMode::Actual, Some(Duplex::Off)));
        record(&mut setups, "Plotter", setup(0, SizeMode::Custom(62.5), None));
        record(&mut setups, "Shrinker", setup(1, SizeMode::Shrink, Some(Duplex::ShortEdge)));
        // A custom paper goes by the name it was given (print.page-setup).
        record(&mut setups, "Labeller", PrinterSetup { paper: "Label 4×6".into(), ..setup(0, SizeMode::Actual, None) });
        assert_eq!(from_json(&to_json(&setups)), Some(setups));
    }

    /// Settings saved before Reverse pages was remembered keep every printer's setup, with the pages
    /// in order as they printed then; a value that isn't a yes or no is no setup at all.
    #[test]
    fn a_file_from_before_reverse_was_remembered_still_reads() {
        let old = serde_json::json!({"printer": "Label", "paper": "A4", "size": "actual", "custom_scale": 100.0, "duplex": "off"});
        let read = from_json(&serde_json::json!([old])).unwrap();
        assert_eq!(read.len(), 1, "the setup is kept");
        assert!(!read[0].1.reverse);
        assert_eq!(read[0].1.size, SizeMode::Actual);
        for bad in [serde_json::json!("yes"), serde_json::json!(1), serde_json::Value::Null] {
            let mut entry = old.clone();
            entry["reverse"] = bad;
            assert_eq!(from_json(&serde_json::json!([entry])), Some(Vec::new()), "{entry}");
        }
    }

    #[test]
    fn sanitize_compat_printers_filters_and_bounds_entries() {
        let oversized = "x".repeat(MAX_NAME_BYTES + 1);
        let mut input = vec!["".to_string(), "Shared".into(), oversized, "Shared".into(), "Local".into()];
        input.extend((0..MAX_PRINTERS * 2).map(|i| format!("Q{i}")));
        let sanitized = sanitize_compat_printers(&input);
        assert_eq!(sanitized.len(), MAX_PRINTERS);
        assert_eq!(sanitized[0], "Shared");
        assert_eq!(sanitized[1], "Local");
        assert_eq!(sanitized[2], "Q0");
    }

    #[test]
    fn malformed_entries_are_skipped_whole() {
        let good = serde_json::json!({"printer": "Label", "paper": "A4", "size": "actual", "custom_scale": 100.0, "duplex": "off"});
        let mut bad = Vec::new();
        for (key, value) in [
            ("printer", serde_json::json!("")),
            ("printer", serde_json::json!(5)),
            ("printer", serde_json::json!("x".repeat(MAX_NAME_BYTES + 1))),
            ("paper", serde_json::json!("a4")),
            ("paper", serde_json::json!("")),
            ("paper", serde_json::json!("x".repeat(65))),
            ("paper", serde_json::json!(4)),
            ("size", serde_json::json!("fit-to-page")),
            ("size", serde_json::Value::Null),
            ("custom_scale", serde_json::json!(0.5)),
            ("custom_scale", serde_json::json!(1e9)),
            ("custom_scale", serde_json::json!("100")),
            ("duplex", serde_json::json!("Long-Edge")),
            ("duplex", serde_json::json!(true)),
        ] {
            let mut entry = good.clone();
            entry[key] = value;
            bad.push(entry);
        }
        let mut missing = good.clone();
        missing.as_object_mut().unwrap().remove("duplex");
        bad.push(missing);
        bad.push(serde_json::json!("Label"));
        bad.push(serde_json::Value::Null);
        for entry in &bad {
            assert_eq!(from_json(&serde_json::json!([entry])), Some(Vec::new()), "{entry}");
        }
        // The good entry still reads among bad ones, once.
        let mut list = bad.clone();
        list.push(good.clone());
        list.push(serde_json::json!({"printer": "Label", "paper": "A3", "size": "fit", "custom_scale": 100.0, "duplex": "printer"}));
        let read = from_json(&serde_json::Value::Array(list)).unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].0, "Label");
        assert_eq!(read[0].1.size, SizeMode::Actual);
        // Not a list at all: the caller keeps what it has.
        for v in [serde_json::Value::Null, serde_json::json!({}), serde_json::json!("Label"), serde_json::json!(3)] {
            assert_eq!(from_json(&v), None, "{v}");
        }
        // A file listing more printers than are kept reads the first ones.
        let many: Vec<_> = (0..MAX_PRINTERS * 2)
            .map(|i| serde_json::json!({"printer": format!("Q{i}"), "paper": "A4", "size": "fit", "custom_scale": 100.0, "duplex": "printer"}))
            .collect();
        assert_eq!(from_json(&serde_json::Value::Array(many)).unwrap().len(), MAX_PRINTERS);
    }
}
