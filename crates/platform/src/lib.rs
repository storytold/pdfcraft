//! pdfcraft-platform — L7 operating-system services shared by the desktop app (`ui-egui`) and the
//! automation tools (`automation`), which sit on the same layer and can't depend on each other,
//! and by the two executables (`crypto_env`, before anything uses aws-lc).

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod crypto_env;
pub mod desktop_theme;
pub mod zone;

// Palette data shared by Appearance and the automation tools.
pub mod theme_presets;
