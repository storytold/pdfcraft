// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! The merge of a print job's own options with the document's print presets (ISO 32000-2
//! §12.2 Tables 147 and 148). A preset fills only an option the job left unset, and every preset
//! used is reported as a [`PresetNote`]. The exception is `/Enforce [/PrintScaling]`: the
//! document's actual-size setting then wins over an explicit scale too, unless every preset is
//! ignored.

use super::{PresetBoundary, PresetDuplex, PresetScaling, PrintPresets};

/// How a page is scaled onto the sheet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrintScale {
    /// Scale each page up or down to fill the printable area.
    #[default]
    Fit,
    /// Print at 100%.
    Actual,
    /// Scale down only a page larger than the printable area.
    Shrink,
}

/// Most copies a print job may ask for (what `doc_print` accepts).
pub const MAX_PRINT_COPIES: u16 = 999;

/// Most pages one print job selects; mirrors `print::range::MAX_SELECTED`, which the automation
/// crate's tests pin it to (this crate does not depend on `print`).
pub const MAX_PRINT_SELECTED: usize = 100_000;

/// The options a preset can fill, as the job gave them: `None` means "not chosen".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrintRequest {
    pub scale: Option<PrintScale>,
    /// A custom scale in percent; counts as the job choosing a scale.
    pub scale_percent: Option<u32>,
    /// A page spec (`"all"`, `"1-3,5"`; 1-based).
    pub pages: Option<String>,
    pub copies: Option<u16>,
    pub duplex: Option<PresetDuplex>,
    /// Pick the paper tray by page size; `Some(false)` is a choice a preset does not override.
    pub pick_tray: Option<bool>,
}

/// What the job uses, and where each preset-filled value came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectivePrint {
    pub scale: PrintScale,
    /// A custom scale in percent, `None` when the scale mode applies alone.
    pub scale_percent: Option<u32>,
    /// The page spec, `None` for every page. A preset's pages are written by position, `(2)-(3)`,
    /// which the print page-range grammar reads as positions rather than page labels.
    pub pages: Option<String>,
    /// The preset's pages as 1-based inclusive page positions, clipped to the document; empty when
    /// the job chose its own pages or no preset applied. Positions never depend on page labels,
    /// so a consumer selecting a preset's pages should use these rather than parsing `pages`.
    pub preset_positions: Vec<(u32, u32)>,
    /// At least 1.
    pub copies: u16,
    pub duplex: PresetDuplex,
    pub pick_tray: bool,
    /// One entry per preset used, enforced, ignored or not honoured, in the order applied.
    pub notes: Vec<PresetNote>,
}

/// What became of one of the document's print presets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresetNote {
    /// Every preset was ignored at the operator's request.
    AllIgnored,
    /// `/Enforce [/PrintScaling]` was overridden by ignoring every preset.
    EnforcedOverridden,
    /// `/PrintScaling /None` set actual size; `enforced` when it replaced a scale the job chose.
    ActualSize {
        enforced: bool,
    },
    /// `/PrintPageRange` set the pages, as this spec.
    Pages(String),
    /// `/PrintPageRange` pairs start past the last page and were skipped: how many, and the first.
    RangesPastEnd {
        count: usize,
        first: u32,
        last: u32,
        page_count: u32,
    },
    /// The preset ranges together select more pages than a job may, so the job cannot be printed as given.
    SelectionTooLarge {
        selected: usize,
        limit: usize,
    },
    Copies(u16),
    Duplex(PresetDuplex),
    PickTrayBySize,
    /// `/PrintArea` names a boundary other than the crop box; the page prints as it displays.
    PrintAreaNotHonoured(PresetBoundary),
    /// `/PrintClip` names a boundary other than the crop box; the page prints as it displays.
    PrintClipNotHonoured(PresetBoundary),
    /// An entry present but unusable, as [`PrintPresets::ignored`] words it.
    Unusable(String),
}

/// Merge `req` with `presets` for a document of `page_count` pages. `ignore` drops every preset,
/// enforced or not, and says so.
pub fn merge_print_presets(req: PrintRequest, presets: &PrintPresets, page_count: usize, ignore: bool) -> EffectivePrint {
    let mut eff = EffectivePrint {
        scale: req.scale.unwrap_or_default(),
        scale_percent: req.scale_percent,
        pages: req.pages.clone(),
        preset_positions: Vec::new(),
        copies: req.copies.unwrap_or(1).max(1),
        duplex: req.duplex.unwrap_or(PresetDuplex::Simplex),
        pick_tray: req.pick_tray.unwrap_or(false),
        notes: Vec::new(),
    };
    if ignore {
        if !presets.is_empty() || !presets.ignored.is_empty() {
            eff.notes.push(PresetNote::AllIgnored);
        }
        if presets.scaling_enforced {
            eff.notes.push(PresetNote::EnforcedOverridden);
        }
        return eff;
    }
    scaling(&req, presets, &mut eff);
    if req.pages.is_none()
        && let Some((spec, positions)) = ranges(&presets.page_ranges, page_count, &mut eff.notes)
    {
        eff.notes.push(PresetNote::Pages(spec.clone()));
        let selected = positions.iter().fold(0usize, |n, &(a, b)| n.saturating_add((b - a) as usize + 1));
        if selected > MAX_PRINT_SELECTED {
            eff.notes.push(PresetNote::SelectionTooLarge { selected, limit: MAX_PRINT_SELECTED });
        }
        eff.pages = Some(spec);
        eff.preset_positions = positions;
    }
    if req.copies.is_none()
        && let Some(asked) = presets.copies
    {
        let n = u16::try_from(asked).unwrap_or(MAX_PRINT_COPIES).clamp(1, MAX_PRINT_COPIES);
        eff.notes.push(PresetNote::Copies(n));
        eff.copies = n;
    }
    if req.duplex.is_none()
        && let Some(d) = presets.duplex
    {
        eff.duplex = d;
        eff.notes.push(PresetNote::Duplex(d));
    }
    if req.pick_tray.is_none() && presets.pick_tray_by_pdf_size == Some(true) {
        eff.pick_tray = true;
        eff.notes.push(PresetNote::PickTrayBySize);
    }
    if let Some(b) = presets.print_area.filter(|b| *b != PresetBoundary::CropBox) {
        eff.notes.push(PresetNote::PrintAreaNotHonoured(b));
    }
    if let Some(b) = presets.print_clip.filter(|b| *b != PresetBoundary::CropBox) {
        eff.notes.push(PresetNote::PrintClipNotHonoured(b));
    }
    eff.notes.extend(presets.ignored.iter().cloned().map(PresetNote::Unusable));
    eff
}

fn scaling(req: &PrintRequest, presets: &PrintPresets, eff: &mut EffectivePrint) {
    if presets.scaling != Some(PresetScaling::None) {
        return;
    }
    if req.scale.is_none() && req.scale_percent.is_none() {
        eff.scale = PrintScale::Actual;
        eff.notes.push(PresetNote::ActualSize { enforced: false });
    } else if presets.scaling_enforced {
        eff.scale = PrintScale::Actual;
        eff.scale_percent = None;
        eff.notes.push(PresetNote::ActualSize { enforced: true });
    }
}

/// `ranges` as a positional page spec clipped to the document's pages.
fn ranges(ranges: &[(u32, u32)], page_count: usize, notes: &mut Vec<PresetNote>) -> Option<(String, Vec<(u32, u32)>)> {
    let last = u32::try_from(page_count).unwrap_or(u32::MAX);
    let mut parts = Vec::new();
    let mut positions = Vec::new();
    let mut past: Option<(usize, u32, u32)> = None;
    for &(a, b) in ranges {
        if a == 0 || a > b {
            notes.push(PresetNote::Unusable(format!("PrintPageRange: pair {a} {b} is not a 1-based range")));
            continue;
        }
        if a > last {
            past = Some(past.map_or((1, a, b), |(n, f, l)| (n.saturating_add(1), f, l)));
            continue;
        }
        let b = b.min(last);
        positions.push((a, b));
        parts.push(if a == b { format!("({a})") } else { format!("({a})-({b})") });
    }
    if let Some((count, first, last_of_first)) = past {
        notes.push(PresetNote::RangesPastEnd { count, first, last: last_of_first, page_count: last });
    }
    (!parts.is_empty()).then(|| (parts.join(","), positions))
}
