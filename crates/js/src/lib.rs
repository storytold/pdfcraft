//! pdfcraft-js — Acrobat JavaScript for forms (L3).
//!
//! Field scripts (format, keystroke, validate, calculate), button actions and document-level
//! scripts run in [boa](https://boajs.dev), a JavaScript engine written in Rust, with the subset
//! of Acrobat's object model that forms use, as the public *JavaScript for Acrobat API Reference*
//! describes it:
//!
//! - `event`: `value`, `change`, `changeEx`, `willCommit`, `rc`, `name`, `type`, `target`,
//!   `targetName`, plus fixed-value `selStart`, `selEnd`, `commitKey`, `modifier`, and `shift`.
//! - the document (`this`, also the global object): `getField`, `numFields`,
//!   `getNthFieldName`, `numPages`, `pageNum`, `documentFileName`, `info`, `zoom`, `border`,
//!   `resetForm`, `calculateNow`, `AFSimple_Calculate`, `getPageBox`, `print`, `submitForm`,
//!   `mailDoc`, `exportDataObject`, `templates`, `getTemplate`, `spawnPageFromTemplate`,
//!   `getOCGs`, `xfa_version`, and `xfa_installed`.
//! - Template objects: `name`, `hidden` (setting it shows or hides the template's page), `spawn`.
//! - Layer objects (`getOCGs`): `name`, `state`, `initState`.
//! - Field objects: `name`, `type`, `value`, `valueAsString`, `defaultValue`, `readonly`,
//!   `required`, `display`, `hidden`, `numItems`, `getItemAt`, `setItems`, `currentValueIndices`,
//!   `isBoxChecked`, `checkThisBox`, `exportValues`, `charLimit`, `textColor`, `fillColor`,
//!   `strokeColor`, `textSize`, `lineWidth`, `borderStyle`, `userName`, `setFocus`, `setAction`,
//!   `rect`, and normal button caption/icon methods.
//! - `app` (`alert`, `beep`, `response`, `launchURL`, `popUpMenuEx`, `openDoc`, `execMenuItem`,
//!   `runtimeHighlight`, `viewerType`, `viewerVariation`, `viewerVersion`, `formsVersion`,
//!   `platform`, `language`, `setTimeOut`, `setInterval`, `clearTimeOut`, `clearInterval`),
//!   `util` (`printf`, `printd`, `printx`, `scand`), `console` (`println`, `show`, `hide`,
//!   `clear`), `Object.prototype.toSource`, `display`, and `color`.
//!
//! The native engine uses [`session::ScriptSession`] to preserve document globals across events.
//! Stateless runners remain available for callers that need isolation per invocation.
//!
//! The engine is a sandbox: no direct file or network access exists, and loops and recursion
//! are bounded. Timers (`app.setTimeOut`, `setInterval`, `clearTimeOut`, `clearInterval`) are
//! retained by [`session::ScriptSession`] and reported in [`Outcome::timers`] for the caller's
//! clock to schedule. Other side effects (alerts, field changes, layer visibility, resets,
//! printing, navigation) are returned in an [`Outcome`] for the caller to apply.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::Arc;

use boa_engine::context::HostHooks;
use boa_engine::object::builtins::{JsArray, JsDate, JsFunction};
use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::realm::Realm;
use boa_engine::{Context, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction, Source, js_string};

mod document;
mod format;
mod globals;
mod host;
mod model;
mod nesting;
mod run;
mod source;

#[cfg(test)]
pub(crate) use format::PRINTD_SCANNED;
use format::{printd, printf, printx, scand};
pub use format::{set_date_names, with_english_printd};
pub(crate) use globals::menu_item;
use globals::platform;
use host::{arg, as_number, error, function, s, text};
pub use model::{
    DISPLAY_HIDDEN, DISPLAY_NO_PRINT, DISPLAY_NO_VIEW, DISPLAY_VISIBLE, DocInfo, Event, FieldState, FieldType, Limits, Message, MessageButtons,
    MessageIcon, Outcome, Panel, Request,
};
#[cfg(not(target_arch = "wasm32"))]
use run::SCRIPT_STACK;
use run::refuse;
pub(crate) use run::{CheckedCodeFromStrings, MAX_SCRIPT_BYTES};
pub use run::{run, run_shared, run_shared_calculations};

pub mod formcalc;
pub mod xfa;
pub mod xfa_session;

#[cfg(test)]
mod tests;

mod geometry;
pub use geometry::{rotate_rect, unrotate_rect};

mod icons;
mod ocg;
pub use ocg::Layer;
mod timers;
pub use timers::{MAX_TIMERS, MIN_TIMER_MS, Timer};

pub mod interaction;
pub mod session;

/// Maximum reset calls admitted by one document invocation, before argument conversion or field scans.
pub const MAX_RESET_CALLS: usize = 64;
