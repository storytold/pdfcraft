//! Windows only: embed the app icon and version info (VERSIONINFO) into `rpdf.exe`, so it shows
//! in Explorer, the taskbar, the Start menu and Alt-Tab, and so the installer's `rpdf.exe,0` and
//! `rpdf.exe,-2` references resolve to the app's icon and the PDF document icon.
//!
//! On every other target the Windows resource step does nothing. A missing resource compiler is a
//! warning, so a build without the Windows SDK still links, unless `RPDF_REQUIRE_WINRES=1` turns it
//! into an error (release builds).

/// The in-box DLLs only printing uses (Windows.Data.Pdf draws the job, prntvpt reads the
/// driver's print capabilities). Trimmed Windows installations (NTLite) can lack them, and a
/// load-time import of a missing DLL stops the program before `main` (#2630). Delay-loaded, they
/// load on the first print; `rpdf_print::spool` checks they exist before calling in.
/// Same list in `apps/rpdf-egui/build.rs`, `apps/rpdf-cli/build.rs`, `crates/print/build.rs` and
/// `crates/print/src/spool.rs`.
const DELAY_LOADED: [&str; 2] = ["windows.data.pdf.dll", "prntvpt.dll"];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../assets/app-icon/rpdf.ico");
    println!("cargo:rerun-if-changed=../../assets/app-icon/rpdf-document.ico");
    println!("cargo:rerun-if-env-changed=RPDF_REQUIRE_WINRES");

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
    res.set_icon("../../assets/app-icon/rpdf.ico")
        // Resource 2 is the PDF document icon, which the installer registers as the document
        // icon (`rpdf.exe,-2`) and the Shell paints on PDF files.
        .set_icon_with_id("../../assets/app-icon/rpdf-document.ico", "2")
        .set("ProductName", "rPdf")
        .set("FileDescription", "rPdf PDF workbench")
        .set("LegalCopyright", "Copyright (c) the rpdf contributors. MIT OR Apache-2.0.")
        .set("OriginalFilename", "rpdf.exe")
        .set("InternalName", "rpdf");
    if let Err(e) = res.compile() {
        if std::env::var_os("RPDF_REQUIRE_WINRES").is_some() {
            println!("cargo::error=embedding Windows resources failed: {e}");
            return;
        }
        println!("cargo:warning=rpdf.exe built without icon/version resources: {e}");
    }
}
