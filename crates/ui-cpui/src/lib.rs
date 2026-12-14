//! pdfcraft-ui-cpui — the PdfCraft interface drawn on the CPU with cpui.
//!
//! The engine (pdfcraft-engine) and the renderer (pdfcraft-render) already work without a GPU:
//! pages are rasterized on the CPU by the document's render pool. This crate is the shell around
//! them: the window, the menus, the panels and the page view, drawn by cpui's CPU renderer.
//!
//! * [app] holds the shell: the open documents, the frame, and the commands that act on them.
//! * [canvas] is the page view: what is shown, how it reacts to the pointer and keys, and how it
//!   is painted.
//! * [view] and [geometry] place the pages and turn their coordinates.
//! * [render_cache] keeps the rasters and text layers the pool has produced.
//! * [panels], [chrome], [dialogs] and [commands] are the rest of the interface.

mod annotate;
mod app;
mod canvas;
mod chrome;
mod commands;
mod dialogs;
mod exchange;
mod export;
mod files;
mod find;
mod forms;
mod geometry;
mod keys;
mod marks;
mod open;
mod organize;
mod panels;
mod protect;
mod rail;
mod render_cache;
mod settings;
mod structure;
mod tab;
mod text;
mod theme;
mod tools;
mod view;
mod worker;

pub use app::{PasswordAsk, Shell, run};
pub use canvas::Tool;
pub use panels::Panel;
pub use settings::Settings;
pub use view::{Layout, ZoomMode};
