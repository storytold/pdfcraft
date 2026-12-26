//! `doc_print_presets`: the print entries of a document's `/ViewerPreferences` and what a print job
//! uses once they are merged under the job's own options (ISO 32000-2 §12.2 Tables 147, 148).

use pdfcraft_organize::{MAX_PRINT_COPIES, PresetBoundary, PresetDuplex, PresetNote, PrintPresets, PrintRequest, PrintScale, merge_print_presets};
use serde_json::{Value, json};

use crate::{Args, Automation, Result, ToolError};

fn bad(m: impl Into<String>) -> ToolError {
    ToolError::InvalidArgs(m.into())
}

fn duplex_name(d: PresetDuplex) -> &'static str {
    match d {
        PresetDuplex::Simplex => "simplex",
        PresetDuplex::FlipShortEdge => "short_edge",
        PresetDuplex::FlipLongEdge => "long_edge",
    }
}

fn scale_name(s: PrintScale) -> &'static str {
    match s {
        PrintScale::Fit => "fit",
        PrintScale::Actual => "actual",
        PrintScale::Shrink => "shrink",
    }
}

fn note_text(n: &PresetNote) -> String {
    match n {
        PresetNote::AllIgnored => "every document preset was ignored".into(),
        PresetNote::EnforcedOverridden => "the document's enforced actual size was overridden".into(),
        PresetNote::ActualSize { enforced: true } => "actual size enforced by the document".into(),
        PresetNote::ActualSize { enforced: false } => "actual size set by the document".into(),
        PresetNote::Pages(s) => format!("pages {s} set by the document"),
        PresetNote::RangesPastEnd { count: 1, first, last, page_count } => format!("pages {first}-{last} skipped: the document has {page_count}"),
        PresetNote::RangesPastEnd { count, first, last, page_count } => {
            format!("{count} page ranges skipped, the first {first}-{last}: the document has {page_count} pages")
        }
        PresetNote::SelectionTooLarge { selected, limit } => {
            format!("the ranges select {selected} pages, past the {limit} a print job takes: it cannot be printed as given")
        }
        PresetNote::Copies(n) => format!("{n} copies set by the document"),
        PresetNote::Duplex(d) => format!("sides ({}) set by the document", duplex_name(*d)),
        PresetNote::PickTrayBySize => "paper tray chosen by page size, as the document asks".into(),
        PresetNote::PrintAreaNotHonoured(b) => format!("print area {} not honoured: pages print as displayed", b.name()),
        PresetNote::PrintClipNotHonoured(b) => format!("print clip {} not honoured: pages print as displayed", b.name()),
        PresetNote::Unusable(s) => format!("unusable: {s}"),
    }
}

fn presets_json(p: &PrintPresets) -> Value {
    let boundary = |b: Option<PresetBoundary>| b.map(PresetBoundary::name);
    json!({
        "actual_size": p.scaling.map(|s| s == pdfcraft_organize::PresetScaling::None),
        "enforced": p.scaling_enforced,
        "duplex": p.duplex.map(duplex_name),
        "pick_tray_by_pdf_size": p.pick_tray_by_pdf_size,
        "page_ranges": p.page_ranges.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>(),
        "copies": p.copies,
        "print_area": boundary(p.print_area),
        "print_clip": boundary(p.print_clip),
        "ignored": p.ignored,
    })
}

impl Automation {
    pub(crate) fn doc_print_presets(&mut self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let presets = doc.print_presets()?;
        let mut req = PrintRequest::default();
        if let Some(s) = a.opt_str("scale")? {
            req.scale = Some(match s {
                "fit" => PrintScale::Fit,
                "actual" => PrintScale::Actual,
                "shrink" => PrintScale::Shrink,
                o => return Err(bad(format!("scale is fit, actual or shrink, not {o:?}"))),
            });
        }
        if let Some(p) = a.opt_int("scale_percent")? {
            req.scale_percent = Some(u32::try_from(p).ok().filter(|p| (1..=6400).contains(p)).ok_or_else(|| bad("scale_percent is 1 to 6400"))?);
        }
        req.pages = a.opt_str("pages")?.map(str::to_owned);
        if let Some(c) = a.opt_int("copies")? {
            req.copies = Some(u16::try_from(c).ok().filter(|c| (1..=MAX_PRINT_COPIES).contains(c)).ok_or_else(|| bad("copies is 1 to 999"))?);
        }
        if let Some(d) = a.opt_str("duplex")? {
            req.duplex = Some(match d {
                "simplex" => PresetDuplex::Simplex,
                "short_edge" => PresetDuplex::FlipShortEdge,
                "long_edge" => PresetDuplex::FlipLongEdge,
                o => return Err(bad(format!("duplex is simplex, short_edge or long_edge, not {o:?}"))),
            });
        }
        req.pick_tray = a.opt_bool("pick_tray")?;
        let ignore = a.opt_bool("ignore_presets")?.unwrap_or(false);
        let job = merge_print_presets(req, &presets, doc.info.pages.len(), ignore);
        Ok(json!({
            "presets": presets_json(&presets),
            "effective": {
                "scale": scale_name(job.scale),
                "scale_percent": job.scale_percent,
                "pages": job.pages,
                "page_positions": job.preset_positions.iter().map(|&(a, b)| json!([a, b])).collect::<Vec<_>>(),
                "copies": job.copies,
                "duplex": duplex_name(job.duplex),
                "pick_tray": job.pick_tray,
                "notes": job.notes.iter().map(note_text).collect::<Vec<_>>(),
            },
        }))
    }
}
