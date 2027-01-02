// Copyright (c) 2026 Ken Mantle (KenM76). MIT; adapted from pdfcer's emf_import/mod.rs.
//! What an import left out or drew approximately.

/// What an import did not carry exactly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct EmfImportNotes {
    /// Records of a type the reader does not know.
    pub skipped_records: u32,
    /// The reader stopped at one of its limits before the end of the file.
    pub truncated: bool,
    /// The file stops before its end-of-file record, so later content may be missing.
    pub cut_short: bool,
    /// Bitmaps the reader could not decode.
    pub dropped_images: u32,
    /// Clip operations the reader could not apply.
    pub ignored_clips: u32,
    /// Raster operations (ROPs) other than a plain copy: left out when they have no source
    /// bitmap, drawn as a plain copy otherwise.
    pub unplayed_raster_ops: u32,
    /// Items read from the file that did not reach the PDF: off the drawing by more than a
    /// million points, empty, or past the reader's placement budget.
    pub dropped_items: usize,
    /// Text drawn in a standard-14 face instead of the file's font.
    pub fonts_substituted: usize,
    /// Characters WinAnsi cannot hold, drawn as `?`.
    pub characters_replaced: usize,
    /// Text not drawn: a symbol-font string, or a size that is not a usable number.
    pub text_skipped: usize,
}

impl EmfImportNotes {
    /// `true` when everything was carried exactly.
    pub const fn is_empty(&self) -> bool {
        self.skipped_records == 0
            && !self.truncated
            && !self.cut_short
            && self.dropped_images == 0
            && self.ignored_clips == 0
            && self.unplayed_raster_ops == 0
            && self.dropped_items == 0
            && self.fonts_substituted == 0
            && self.characters_replaced == 0
            && self.text_skipped == 0
    }

    /// One line for an operator, e.g. `"not carried: 3 unknown records, 1 text string;
    /// approximated: 2 substituted fonts"`. Empty when [`Self::is_empty`].
    pub fn summary(&self) -> String {
        let mut skipped = Vec::new();
        let mut approximated = Vec::new();
        let add = |list: &mut Vec<String>, n: usize, what: &str| {
            if n > 0 {
                list.push(format!("{n} {what}"));
            }
        };
        add(&mut skipped, self.skipped_records as usize, "unknown records");
        add(&mut skipped, usize::from(self.truncated), "stop at a reader limit");
        if self.cut_short {
            skipped.push("the end of the file, which is cut short".to_string());
        }
        add(&mut skipped, self.dropped_images as usize, "undecodable images");
        add(&mut skipped, self.ignored_clips as usize, "clips");
        add(&mut skipped, self.dropped_items, "items off the drawing or over budget");
        add(&mut skipped, self.text_skipped, "text strings");
        add(&mut approximated, self.unplayed_raster_ops as usize, "raster operations left out or drawn as a plain copy");
        add(&mut approximated, self.fonts_substituted, "text strings in a substituted font");
        add(&mut approximated, self.characters_replaced, "characters replaced by ?");
        let mut parts = Vec::new();
        if !skipped.is_empty() {
            parts.push(format!("not carried: {}", skipped.join(", ")));
        }
        if !approximated.is_empty() {
            parts.push(format!("approximated: {}", approximated.join(", ")));
        }
        parts.join("; ")
    }
}
