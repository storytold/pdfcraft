// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! What a print job did to the resolution it was asked for: every picture drawn for it, at what
//! resolution and why lower, the sheets that kept their vectors, and how much of each limit the
//! job used. Platform-neutral data, filled by whatever draws pictures for the job (Print as
//! image, a document that allows only low-resolution printing, the spooler copy's flattening, a
//! browser print), so the Print dialog, `doc_print` and tests can all say what happened.
//!
//! Each enum has a stable [`keyword`](Lowered::keyword) for machine output; the wording a person
//! reads is the caller's.

/// Where a job went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Route {
    /// The print-ready PDF was written to a file.
    File,
    /// The system spooler took the print-ready PDF (Windows' print path or CUPS). It draws the
    /// vector content at the printer's own resolution, which the app is not told.
    Spooler,
    /// A browser printed a picture of each sheet.
    Browser,
}

impl Route {
    pub fn keyword(self) -> &'static str {
        match self {
            Route::File => "file",
            Route::Spooler => "spooler",
            Route::Browser => "browser",
        }
    }
}

/// What drew a picture, and so what its index counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Step {
    /// Print as image, or a document that allows only low-resolution printing: one picture per
    /// document page used; the index is the page's (0-based).
    AsImage,
    /// A sheet that uses transparency made into an opaque picture for a GDI driver; the index is
    /// the sheet's (0-based).
    Flatten,
    /// A browser print: one picture per sheet; the index is the sheet's (0-based).
    Browser,
}

impl Step {
    pub fn keyword(self) -> &'static str {
        match self {
            Step::AsImage => "as_image",
            Step::Flatten => "flatten",
            Step::Browser => "browser",
        }
    }
}

/// Why a picture is at less than the resolution asked for: the limit that set it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Lowered {
    /// The document allows only low-resolution printing (ISO 32000-2 Table 22, bit 12).
    Permission,
    /// The renderer's own limit on one picture's pixels or longer side.
    Renderer,
    /// The flattening limit on one sheet's pixels.
    SheetPixels,
    /// The flattening limit on one sheet's longer side.
    SheetSide,
    /// A browser print of many sheets draws each at less.
    SheetCount,
}

impl Lowered {
    pub fn keyword(self) -> &'static str {
        match self {
            Lowered::Permission => "permission",
            Lowered::Renderer => "renderer_limit",
            Lowered::SheetPixels => "sheet_pixels",
            Lowered::SheetSide => "sheet_side",
            Lowered::SheetCount => "sheet_count",
        }
    }
}

/// One picture drawn for the job.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Picture {
    pub step: Step,
    /// The page's or sheet's index (0-based), per [`Step`].
    pub index: usize,
    /// The resolution asked for, in dpi; `None` when the page would have printed as vectors
    /// (a document that allows only low-resolution printing turns it into a picture).
    pub asked: Option<f64>,
    /// The resolution drawn at, in dpi (one scale for both axes).
    pub used: f64,
    /// Why `used` is below `asked`; `None` when it isn't.
    pub lowered: Option<Lowered>,
    pub width: u32,
    pub height: u32,
}

/// Why a sheet that uses transparency kept its vectors instead of being flattened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unflattened {
    /// Its picture would have taken the job's flattened pictures past their byte limit.
    Budget,
    /// Its picture could not be drawn or placed on the sheet.
    NotDrawn,
    /// The copy could not be rendered or written, or the flattening failed, so no sheet was flattened.
    CopyFailed,
}

impl Unflattened {
    pub fn keyword(self) -> &'static str {
        match self {
            Unflattened::Budget => "budget",
            Unflattened::NotDrawn => "not_drawn",
            Unflattened::CopyFailed => "copy_failed",
        }
    }
}

/// A sheet left as vectors; `sheet` is `None` when the reason covers every sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeptVectors {
    pub sheet: Option<usize>,
    pub reason: Unflattened,
}

/// A limit the job is held to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LimitKind {
    /// Encoded bytes of all flattened pictures in one job.
    FlattenedBytes,
    /// Pixels of the largest flattened sheet.
    FlattenedSheetPixels,
    /// Pixels along the longest flattened sheet side.
    FlattenedSheetSide,
    /// Pixels of the largest picture the renderer drew.
    RendererPixels,
    /// Pixels along the longest side the renderer drew.
    RendererSide,
    /// Encoded bytes of all pictures a browser print holds.
    BrowserBytes,
    /// Sheets in one browser print.
    BrowserSheets,
}

impl LimitKind {
    pub fn keyword(self) -> &'static str {
        match self {
            LimitKind::FlattenedBytes => "flattened_bytes",
            LimitKind::FlattenedSheetPixels => "flattened_sheet_pixels",
            LimitKind::FlattenedSheetSide => "flattened_sheet_side",
            LimitKind::RendererPixels => "renderer_pixels",
            LimitKind::RendererSide => "renderer_side",
            LimitKind::BrowserBytes => "browser_bytes",
            LimitKind::BrowserSheets => "browser_sheets",
        }
    }

    /// Whether the limit is on the job's total (its uses add up) rather than on each picture.
    pub fn is_total(self) -> bool {
        matches!(self, LimitKind::FlattenedBytes | LimitKind::BrowserBytes | LimitKind::BrowserSheets)
    }
}

/// How much of a limit the job used: the total for a running budget, the largest for a
/// per-picture one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LimitUse {
    pub kind: LimitKind,
    pub used: u64,
    pub limit: u64,
}

/// What a print job did to its resolution.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PrintReport {
    /// Where the job went; `None` until it has gone somewhere.
    pub route: Option<Route>,
    pub pictures: Vec<Picture>,
    pub kept_vectors: Vec<KeptVectors>,
    pub limits: Vec<LimitUse>,
}

impl PrintReport {
    /// The pictures drawn at less than asked.
    pub fn lowered(&self) -> impl Iterator<Item = &Picture> {
        self.pictures.iter().filter(|p| p.lowered.is_some())
    }

    /// Whether anything printed at less than asked, or kept vectors it was to lose: what a
    /// person should be told.
    pub fn worth_telling(&self) -> bool {
        self.lowered().next().is_some() || !self.kept_vectors.is_empty()
    }

    /// The lowest resolution a lowered picture was drawn at.
    pub fn lowest_lowered(&self) -> Option<f64> {
        self.lowered().map(|p| p.used).reduce(f64::min)
    }

    /// Record `used` of a limit: added up for a limit on the job's total, else kept as the
    /// largest.
    pub fn charge(&mut self, kind: LimitKind, used: u64, limit: u64) {
        match self.limits.iter_mut().find(|l| l.kind == kind) {
            Some(l) if kind.is_total() => l.used = l.used.saturating_add(used),
            Some(l) => l.used = l.used.max(used),
            None => self.limits.push(LimitUse { kind, used, limit }),
        }
    }

    /// `other`'s pictures, vectors kept and limits added to these.
    pub fn absorb(&mut self, other: PrintReport) {
        if other.route.is_some() {
            self.route = other.route;
        }
        self.pictures.extend(other.pictures);
        self.kept_vectors.extend(other.kept_vectors);
        for l in other.limits {
            self.charge(l.kind, l.used, l.limit);
        }
    }
}

/// The limit that lowered a picture asked for at `asked` dpi to `used` dpi, when `capped` is the
/// resolution before `limit` applied: `None` when it was drawn as asked. Half a dpi is noise.
pub fn lowered_by(asked: f64, used: f64, capped: f64, limit: Lowered, cap: Lowered) -> Option<Lowered> {
    if used >= asked - 0.5 {
        None
    } else if used < capped - 0.5 {
        Some(limit)
    } else {
        Some(cap)
    }
}

/// `used`, or `target` when `used` is within half a dpi of it (an `f32` scale's round-off).
pub fn snapped(used: f64, target: f64) -> f64 {
    if (used - target).abs() < 0.5 { target } else { used }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(lowered: Option<Lowered>, used: f64) -> Picture {
        Picture { step: Step::AsImage, index: 0, asked: Some(300.0), used, lowered, width: 1, height: 1 }
    }

    #[test]
    fn a_report_is_worth_telling_only_when_something_was_lowered_or_kept() {
        let mut r = PrintReport { pictures: vec![picture(None, 300.0)], ..Default::default() };
        assert!(!r.worth_telling());
        r.pictures.push(picture(Some(Lowered::Renderer), 212.0));
        r.pictures.push(picture(Some(Lowered::Permission), 150.0));
        assert!(r.worth_telling());
        assert_eq!(r.lowest_lowered(), Some(150.0));
        let kept = PrintReport { kept_vectors: vec![KeptVectors { sheet: Some(3), reason: Unflattened::Budget }], ..Default::default() };
        assert!(kept.worth_telling());
    }

    #[test]
    fn a_running_limit_adds_up_and_a_per_picture_one_keeps_the_largest() {
        let mut r = PrintReport::default();
        r.charge(LimitKind::FlattenedBytes, 10, 100);
        r.charge(LimitKind::FlattenedBytes, 15, 100);
        r.charge(LimitKind::RendererPixels, 7, 64);
        r.charge(LimitKind::RendererPixels, 5, 64);
        let mut merged = PrintReport::default();
        merged.charge(LimitKind::FlattenedBytes, 5, 100);
        merged.absorb(r.clone());
        assert_eq!(
            merged.limits,
            [LimitUse { kind: LimitKind::FlattenedBytes, used: 30, limit: 100 }, LimitUse { kind: LimitKind::RendererPixels, used: 7, limit: 64 }]
        );
    }

    #[test]
    fn the_limit_that_set_the_resolution_is_the_reason() {
        let (limit, cap) = (Lowered::Renderer, Lowered::Permission);
        assert_eq!(lowered_by(300.0, 300.0, 300.0, limit, cap), None);
        assert_eq!(lowered_by(300.0, 299.8, 300.0, limit, cap), None, "half a dpi is noise");
        assert_eq!(lowered_by(600.0, 150.0, 150.0, limit, cap), Some(cap));
        assert_eq!(lowered_by(600.0, 120.0, 150.0, limit, cap), Some(limit));
    }
}
