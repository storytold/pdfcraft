//! The session: the open documents and the operations on them.

use std::sync::{Arc, OnceLock};

use pdfcraft_cos::{SaveOptions, write_full, write_incremental};
use pdfcraft_render::{LayerOp, OpenError, ReadingColors, RenderConfig, RenderPool, inspect};

#[cfg(test)]
use crate::check_refresh_panic;
use crate::edit::{EditCtx, check_permission, run_edit};
use crate::history::{Keys, MAX_UNDO, Scope, keys_after, scope_of, uses_scripts};
use crate::{
    BookmarkPage, BookmarkRow, CombineSource, Combined, DataFormat, DocId, Document, Edit, EditError, Hairlines, HairlinesFixed, Hidden, ImagePage,
    ImageResolution, LOW_RESOLUTION_PRINT_DPI, Label, ObjectKind, OptimizeReport, RecoverySnapshot, SignOptions, SourceKind, SplitPart,
    StatusCaptions, SummarySort, TrustStore, XFA_REMOVED_PREFIX, XFA_SCRIPTS_OFF, apply_layer_state, carry_verdict_marks, check_reopens,
    comment_list, comment_summary, decode_text, display_bytes, display_config, editor_signatures, guard, info_fields, js, local_utc_offset,
    note_warnings, office_to_pdf, open_source, open_source_with, optimize, outline_rows, parse_ymd, print, print_layer_states, print_raster,
    render_threads, scan_colours, set_default_layer_state, shown_under_redactions, source_kind, sync_xfa_state, undrawn_notices, use_layer_choices,
    writable, xfa, xfa_sync_datasets,
};

mod editing;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use editing::{BegunEdit, run_checked_edit};
mod files;
mod save;
mod view;

#[derive(Default)]
pub struct Session {
    pub(crate) docs: Vec<Document>,
    pub(crate) next_id: u64,
    /// Seconds since the Unix epoch, injected so saves are deterministic in tests.
    clock: Option<fn() -> i64>,
    /// Seconds to add to UTC for local time, read from whoever knows the zone (a browser, say).
    /// Separate from `clock` on purpose: `clock` alone is the test shortcut that takes the
    /// injected time AS local time and zeroes the zone, so injecting only it leaves either the
    /// local dates or the UTC ones wrong by the zone's offset.
    utc_offset: Option<fn() -> i64>,
    /// What is trusted for signing: the user's certificates (Acrobat: Trusted Certificates) and the
    /// trust lists they loaded.
    pub(crate) trust: Arc<TrustStore>,
    /// The words signature status layers are drawn with, in the interface language.
    pub(crate) captions: Arc<StatusCaptions>,
    /// How often every open document's signatures were validated again after a trust change.
    #[cfg(test)]
    pub(crate) revalidations: usize,
    /// Preferences ▸ JavaScript ▸ Enable Acrobat JavaScript, inverted (on by default).
    pub(crate) js_off: bool,
    /// Preferences ▸ Date format, when not the default (see [`dates`]).
    pub(crate) date_format: Option<String>,
    /// Preferences ▸ Date format ▸ Language, when not following the interface language.
    pub(crate) date_language: Option<String>,
    /// Highlight fields, as the viewer shows it: what forms' scripts read as
    /// `app.runtimeHighlight` (off by default, as in a session without a viewer).
    pub(crate) field_highlight: bool,
    /// Application defaults for newly created fields, shared with the edit that is in flight.
    pub(crate) field_defaults: Arc<std::collections::BTreeMap<&'static str, crate::FieldLook>>,
    /// What the XFA scripts' time limits are multiplied by (`None`: 1); see
    /// [`Session::with_xfa_time_scale`].
    pub(crate) xfa_time_scale: Option<u32>,
    /// The answers the next XFA event takes for its message boxes, set by the caller running it
    /// (`js_run`'s answers, an app's button click) and taken by that event's edit.
    pub(crate) xfa_answers: Option<crate::xfa::XfaAnswers>,
}

impl Session {
    pub fn field_default(&self, kind: crate::FormFieldKind) -> Option<crate::FieldLook> {
        self.field_defaults.get(kind.key()).copied()
    }

    pub fn field_defaults(&self) -> impl Iterator<Item = (crate::FormFieldKind, crate::FieldLook)> + '_ {
        self.field_defaults.iter().filter_map(|(key, look)| Some((crate::FormFieldKind::from_key(key)?, *look)))
    }

    pub fn validate_field_default(kind: crate::FormFieldKind, look: crate::FieldLook) -> Result<(), String> {
        if kind == crate::FormFieldKind::Signature {
            return Err("Signature fields do not have a default appearance.".into());
        }
        look.patch(kind).validate().map_err(|e| e.to_string())
    }

    /// Change the appearance of future fields only. An absent look restores the built-in default.
    pub fn set_field_default(&mut self, kind: crate::FormFieldKind, look: Option<crate::FieldLook>) -> Result<(), String> {
        if let Some(look) = look {
            Self::validate_field_default(kind, look)?;
            Arc::make_mut(&mut self.field_defaults).insert(kind.key(), look);
        } else {
            Arc::make_mut(&mut self.field_defaults).remove(kind.key());
        }
        Ok(())
    }
}
