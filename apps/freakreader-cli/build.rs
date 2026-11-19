//! Windows only: embed version info (VERSIONINFO) into `freakreader-cli.exe`, so Explorer's
//! Details tab, `(Get-Item freakreader-cli.exe).VersionInfo` and inventory tools can read the version
//! and publisher, as they can for `freakreader.exe` (`apps/freakreader/build.rs`).
//!
//! On every other target this does nothing. A missing resource compiler is a warning, so a
//! cross-compile from macOS or Linux still links, unless `FREAKREADER_REQUIRE_WINRES=1` turns it
//! into an error (for release builds).

/// The in-box DLLs only printing uses (Windows.Data.Pdf draws the job, prntvpt reads the
/// driver's print capabilities). Trimmed Windows installations (NTLite) can lack them, and a
/// load-time import of a missing DLL stops the program before `main` (#2630). Delay-loaded, they
/// load on the first print; `freakreader_print::spool` checks they exist before calling in.
/// Same list in `apps/freakreader{,-cli}/build.rs`, `crates/print/build.rs` and `crates/print/src/spool.rs`.
const DELAY_LOADED: [&str; 2] = ["windows.data.pdf.dll", "prntvpt.dll"];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=FREAKREADER_REQUIRE_WINRES");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        for dll in DELAY_LOADED {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}");
        }
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
    let mut res = winresource::WindowsResource::new();
    res.set("ProductName", "Freakreader")
        .set("FileDescription", "Freakreader command-line tool")
        .set("LegalCopyright", "Copyright (c) the Freakreader authors and the PdfCraft contributors. MIT OR Apache-2.0.")
        .set("OriginalFilename", "freakreader-cli.exe")
        .set("InternalName", "freakreader-cli");
    if let Err(e) = res.compile() {
        if std::env::var_os("FREAKREADER_REQUIRE_WINRES").is_some() {
            println!("cargo::error=embedding Windows resources failed: {e}");
            return;
        }
        println!("cargo:warning=freakreader-cli.exe built without version resources: {e}");
    }
}
