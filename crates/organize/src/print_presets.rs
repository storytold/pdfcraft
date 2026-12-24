// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! The print presets a document carries in its catalog's `/ViewerPreferences` (ISO 32000-2
//! §12.2 Tables 147 and 148; the same keys in ISO 32000-1 Table 150). Read only: a malformed
//! entry reads as absent and is named in [`PrintPresets::ignored`] so a caller can say what it did
//! not use. [`merge_print_presets`] lays them under a print job's own options.

use pdfcraft_cos::{Dict, Document, Object};

#[path = "print_merge.rs"]
mod merge;

pub use merge::{EffectivePrint, MAX_PRINT_COPIES, MAX_PRINT_SELECTED, PresetNote, PrintRequest, PrintScale, merge_print_presets};

/// Most `/PrintPageRange` entries read; the rest are dropped and reported.
const MAX_RANGE_ENTRIES: usize = 1024;
/// Most unusable-entry notes kept; the last slot says more were left out.
const MAX_IGNORED: usize = 32;
/// The `/NumCopies` values taken. ISO 32000-1 Table 150 says values outside "this range" are
/// ignored and states no range (and ISO 32000-2 Table 147 drops the sentence), so these bounds
/// are this reader's own choice: a small count a document may pre-fill, with 1 already the
/// default.
pub(crate) const MIN_PRESET_COPIES: u32 = 2;
/// See [`MIN_PRESET_COPIES`].
pub(crate) const MAX_PRESET_COPIES: u32 = 5;

/// `/PrintScaling`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetScaling {
    /// `/None`: print at actual size.
    None,
    /// `/AppDefault`, and any name the table does not list: the reader's own default.
    AppDefault,
}

/// `/Duplex`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetDuplex {
    Simplex,
    FlipShortEdge,
    FlipLongEdge,
}

/// A page boundary named by `/PrintArea` or `/PrintClip`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetBoundary {
    MediaBox,
    /// The default of both entries.
    CropBox,
    BleedBox,
    TrimBox,
    ArtBox,
}

impl PresetBoundary {
    /// The PDF name without its slash.
    pub const fn name(self) -> &'static str {
        match self {
            Self::MediaBox => "MediaBox",
            Self::CropBox => "CropBox",
            Self::BleedBox => "BleedBox",
            Self::TrimBox => "TrimBox",
            Self::ArtBox => "ArtBox",
        }
    }

    fn from_name(n: &[u8]) -> Option<Self> {
        Some(match n {
            b"MediaBox" => Self::MediaBox,
            b"CropBox" => Self::CropBox,
            b"BleedBox" => Self::BleedBox,
            b"TrimBox" => Self::TrimBox,
            b"ArtBox" => Self::ArtBox,
            _ => return None,
        })
    }
}

/// The print entries of a document's `/ViewerPreferences`; every field is `None` (or empty) when
/// the document does not set it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrintPresets {
    pub scaling: Option<PresetScaling>,
    /// `/Enforce` names `PrintScaling` (Table 148). Only set with `scaling == Some(None)`, the
    /// one value the table allows it with.
    pub scaling_enforced: bool,
    pub duplex: Option<PresetDuplex>,
    pub pick_tray_by_pdf_size: Option<bool>,
    /// `/PrintPageRange` as inclusive 1-based `(first, last)` pairs in document order. A pair with
    /// `first > last`, or a number below 1, is dropped and reported.
    pub page_ranges: Vec<(u32, u32)>,
    /// `/NumCopies` from 2 to 5; any other value is
    /// ignored and named in [`Self::ignored`].
    pub copies: Option<u32>,
    /// `/PrintArea` (deprecated in PDF 2.0).
    pub print_area: Option<PresetBoundary>,
    /// `/PrintClip` (deprecated in PDF 2.0).
    pub print_clip: Option<PresetBoundary>,
    /// Entries present but unusable, each as `Key: why`.
    pub ignored: Vec<String>,
}

impl PrintPresets {
    /// Whether the document sets none of the print entries.
    pub fn is_empty(&self) -> bool {
        self.scaling.is_none()
            && self.duplex.is_none()
            && self.pick_tray_by_pdf_size.is_none()
            && self.page_ranges.is_empty()
            && self.copies.is_none()
            && self.print_area.is_none()
            && self.print_clip.is_none()
    }

    fn ignore(&mut self, note: String) {
        if self.ignored.len() + 1 < MAX_IGNORED {
            self.ignored.push(note);
        } else if self.ignored.len() + 1 == MAX_IGNORED {
            self.ignored.push("more unusable entries were left out".into());
        }
    }
}

/// The print presets of `doc`'s catalog.
pub fn print_presets(doc: &Document) -> PrintPresets {
    let mut out = PrintPresets::default();
    let Some(vp) = doc.root().map(|r| doc.get(r)).and_then(|c| c.as_dict().and_then(|c| c.get(b"ViewerPreferences").map(|o| doc.resolve(o)))) else {
        return out;
    };
    let Some(vp) = vp.as_dict().cloned() else {
        out.ignore("ViewerPreferences: not a dictionary".into());
        return out;
    };
    read_names(doc, &vp, &mut out);
    if let Some(o) = vp.get(b"PickTrayByPDFSize").map(|o| doc.resolve(o)) {
        match &*o {
            Object::Bool(b) => out.pick_tray_by_pdf_size = Some(*b),
            _ => out.ignore("PickTrayByPDFSize: not a boolean".into()),
        }
    }
    if let Some(o) = vp.get(b"NumCopies").map(|o| doc.resolve(o)) {
        match o.as_int() {
            Some(n) if (i64::from(MIN_PRESET_COPIES)..=i64::from(MAX_PRESET_COPIES)).contains(&n) => {
                out.copies = u32::try_from(n).ok();
            }
            Some(n) => out.ignore(format!("NumCopies: {n} is outside {MIN_PRESET_COPIES} to {MAX_PRESET_COPIES}")),
            None => out.ignore("NumCopies: not an integer".into()),
        }
    }
    if let Some(o) = vp.get(b"PrintPageRange").map(|o| doc.resolve(o)) {
        read_ranges(doc, &o, &mut out);
    }
    let enforced = enforces_scaling(doc, &vp, &mut out);
    out.scaling_enforced = enforced && out.scaling == Some(PresetScaling::None);
    out
}

fn read_names(doc: &Document, vp: &Dict, out: &mut PrintPresets) {
    let name = |k: &[u8]| vp.get(k).map(|o| doc.resolve(o)).map(|o| o.as_name().map(<[u8]>::to_vec));
    match name(b"PrintScaling") {
        Some(Some(n)) if n == b"None" => out.scaling = Some(PresetScaling::None),
        Some(Some(_)) => out.scaling = Some(PresetScaling::AppDefault),
        Some(None) => out.ignore("PrintScaling: not a name".into()),
        None => {}
    }
    match name(b"Duplex") {
        Some(Some(n)) => match n.as_slice() {
            b"Simplex" => out.duplex = Some(PresetDuplex::Simplex),
            b"DuplexFlipShortEdge" => out.duplex = Some(PresetDuplex::FlipShortEdge),
            b"DuplexFlipLongEdge" => out.duplex = Some(PresetDuplex::FlipLongEdge),
            other => out.ignore(format!("Duplex: /{} is not a duplex mode", String::from_utf8_lossy(other))),
        },
        Some(None) => out.ignore("Duplex: not a name".into()),
        None => {}
    }
    for key in [&b"PrintArea"[..], &b"PrintClip"[..]] {
        let shown = String::from_utf8_lossy(key).into_owned();
        let found = match name(key) {
            Some(Some(n)) => match PresetBoundary::from_name(&n) {
                Some(b) => Some(b),
                None => {
                    out.ignore(format!("{shown}: /{} is not a page boundary", String::from_utf8_lossy(&n)));
                    None
                }
            },
            Some(None) => {
                out.ignore(format!("{shown}: not a name"));
                None
            }
            None => None,
        };
        if key == b"PrintArea" {
            out.print_area = found;
        } else {
            out.print_clip = found;
        }
    }
}

fn read_ranges(doc: &Document, o: &Object, out: &mut PrintPresets) {
    let Some(items) = o.as_array() else {
        out.ignore("PrintPageRange: not an array".into());
        return;
    };
    if items.len() > MAX_RANGE_ENTRIES {
        out.ignore(format!("PrintPageRange: {} entries; only the first {MAX_RANGE_ENTRIES} are read", items.len()));
    }
    let nums: Vec<Option<i64>> = items.iter().take(MAX_RANGE_ENTRIES).map(|i| doc.resolve(i).as_int()).collect();
    if !nums.len().is_multiple_of(2) {
        out.ignore("PrintPageRange: odd number of entries; the last is unused".into());
    }
    for pair in nums.as_chunks::<2>().0 {
        if let [Some(a), Some(b)] = *pair
            && a >= 1
            && a <= b
        {
            let clamp = |v: i64| u32::try_from(v).unwrap_or(u32::MAX);
            out.page_ranges.push((clamp(a), clamp(b)));
        } else {
            let show = |v: Option<i64>| v.map_or_else(|| "?".to_string(), |v| v.to_string());
            let (a, b) = (pair.first().copied().flatten(), pair.get(1).copied().flatten());
            out.ignore(format!("PrintPageRange: pair {} {} is not a 1-based range", show(a), show(b)));
        }
    }
}

/// Whether `/Enforce` names `PrintScaling`, whatever `/PrintScaling` is. A malformed `/Enforce` is
/// named in `out.ignored`; a name the table does not list is a valid entry for another key.
fn enforces_scaling(doc: &Document, vp: &Dict, out: &mut PrintPresets) -> bool {
    let Some(o) = vp.get(b"Enforce").map(|o| doc.resolve(o)) else {
        return false;
    };
    let Some(items) = o.as_array() else {
        out.ignore("Enforce: not an array".into());
        return false;
    };
    let mut found = false;
    let mut bad = false;
    for n in items {
        match doc.resolve(n).as_name() {
            Some(b"PrintScaling") => found = true,
            Some(_) => {}
            None => bad = true,
        }
    }
    if bad {
        out.ignore("Enforce: an entry is not a name".into());
    }
    found
}

#[cfg(test)]
#[path = "print_presets_tests.rs"]
mod tests;
