# Developing PdfCraft

Working instructions for agents and contributors are in `AGENTS.md` and `CLAUDE.md`. This page
collects what the desktop app reads from its environment and where it writes its diagnostics.

## Development profile

Ordinary `cargo build`, `cargo run` and `cargo test` compile PdfCraft's own crates at
`opt-level = 0`, so they build faster, and dependencies at `opt-level = 2`. The release profile is
separate and unaffected.

The cost is run time: page rendering, layout and text editing are in PdfCraft's own crates, so a
debug build of the desktop app and the tests run slower than at `opt-level = 1`. To use the app, or
to judge its speed, run `cargo run --release -p pdfcraft`. To build all of PdfCraft's crates at
`opt-level = 1` without editing `Cargo.toml`, set `CARGO_PROFILE_DEV_OPT_LEVEL=1`.

Four crates stay at `opt-level = 1`, each through its own `[profile.dev.package.<crate>]` entry:

| Crate | Why |
|---|---|
| `pdfcraft-js` | Scripts run on threads with a fixed stack, which unoptimised code overflows |
| `pdfcraft-organize` | Its deep-recursion import tests run on a 512 KiB stack, which unoptimised code overflows |
| `pdfcraft-fonts` | Two hostile-input tests of `pdfcraft-edit` exceed their 30 s limit without it |
| `pdfcraft-edit` | One of those two tests can still exceed the limit with `pdfcraft-fonts` alone; a borderline case |

The last two were measured in December 2026 on a shared Linux machine (Xeon Gold 6152, 11 build jobs,
11 test threads, Rust 1.100) with `cargo test -p pdfcraft-fonts -p pdfcraft-edit`. Each of three rounds
built every arm with dependencies already compiled and PdfCraft's crates cleaned. Times are medians:

| Crates at `opt-level = 1` | Test build, wall | Test build, CPU | Test run, wall | Rounds that passed |
|---|---|---|---|---|
| Neither | 46 s | 124 s | 47 s | 0 of 3 |
| `pdfcraft-fonts` | 43 s | 191 s | 35 s | 2 of 3 |
| Both | 88 s | 421 s | 40 s | 3 of 3 |

The tests that failed are `form_xobjects_that_fan_out_stop_at_the_visit_budget` and
`forms_that_fan_out_a_hundred_ways_stop_quickly_and_say_so`. The machine was busy with other work, which
moves the wall times, so the two tests were also run with all the arms started together, six times:
without the `pdfcraft-fonts` entry the first took 3.9 to 4.9 times the CPU time, and without the
`pdfcraft-edit` entry 1.2 to 1.35 times. The second test is close to its limit even with both
entries: under that load it failed five of the six runs.

To repeat the comparison, override an entry on the command line; `0` is the level without it:

```sh
cargo clean --workspace
cargo test -p pdfcraft-fonts -p pdfcraft-edit --no-fail-fast \
  --config 'profile.dev.package.pdfcraft-fonts.opt-level=0' \
  --config 'profile.dev.package.pdfcraft-edit.opt-level=0'
```

## Low-disk Cargo profile

When local build storage is constrained, select the opt-in `low-disk` profile explicitly:

```sh
cargo build --profile low-disk -p pdfcraft-cli
cargo test --profile low-disk -p pdfcraft-cos --lib
```

The profile inherits the normal development settings, including debug assertions, overflow
checks and line-table-only debug information, and disables incremental compilation for this
profile only. Ordinary `cargo build` and `cargo test` keep incremental compilation.

The development profile itself keeps only line tables for workspace code and no debug information
for dependencies. Backtraces show file and line numbers but no local variables or parameters; for
full debug information in workspace code (for a debugger), build with
`CARGO_PROFILE_DEV_DEBUG=true`.

Cargo stores custom-profile artifacts separately under `target/low-disk`. Switching between the
normal and low-disk profiles can therefore leave both sets of artifacts on disk. To remove only
the low-disk artifacts, run `cargo clean --profile low-disk`.

Building PdfCraft requires Rust 1.95 or later: the UI crate and its `egui` and `craft-ui`
dependencies need it, and the workspace `rust-version` states the same minimum.

## Annotation tool pin

The annotation quick bar's **Keep tool selected** pin is a shared preference, stored as the
boolean `comment_tool_pinned`. It survives application restarts, including when switched off.
Startup uses Select; the remembered pin applies when an annotation tool is picked. Older settings
without the key keep the default one-shot behavior. Non-boolean values are ignored, preserving
the current choice and the other valid settings.

The existing opt-in UI control channel uses the same preference:

```sh
pdfcraft-cli ui --control 4242 --control-token-file /path/to/token set key=comment-tool-pinned value=true
pdfcraft-cli ui --control 4242 --control-token-file /path/to/token state
```

`ui.state.comment_tool_pinned` reports the boolean. `ui.set` accepts `true` or `false` and refuses
other values before changing the preference. This changes interface settings only.

## Interface appearance

Display theme saves System, Light or Dark separately from the palette currently drawn. New
installations still default to Light. System follows native appearance events on macOS and
Windows. The native window keeps its inherited appearance in every mode; both egui style branches
use the selected application palette, so desktop changes cannot override a manual choice.

On Linux the native app starts an XDG Settings portal subscription when System is first selected.
It reads `org.freedesktop.appearance` / `color-scheme`, where numeric `1` requests Dark, `2` requests
Light, and `0` means no preference. When that states no preference or is missing, it falls back to
`org.gnome.desktop.interface` / `color-scheme` (`prefer-dark`, `prefer-light`, `default`), which
XFCE's portal answers instead of the freedesktop namespace; KDE answers only the freedesktop one. The subscription is installed before the initial read. Initial
results and later `SettingChanged` signals wake an idle window. There is no periodic desktop
polling, and signals received in a manual mode update the cache without requesting frames.

System falls back to Light if no appearance is available, including an absent portal, an
unsupported appearance backend, no preference, an unknown value or a failed connection. This
does not rewrite the saved System choice. The watcher cancels when its window closes; it does not
reconnect after a session-bus disconnection. Headless UI contexts use their supplied egui input and
do not contact a desktop session bus. Page and document colours retain their existing behavior.


## Logs

The desktop app writes its `log` records to standard error and to `logs/pdfcraft.log` in its
data folder: Linux and FreeBSD `~/.local/share/pdfcraft/logs/` (or
`$XDG_DATA_HOME/pdfcraft/logs/`), macOS `~/Library/Application Support/PdfCraft/logs/`, Windows
`%APPDATA%\PdfCraft\data\logs\`. In portable mode (a `portable.txt` file next to the executable, as
the Windows portable zip ships) the settings folder is `PdfCraftData\` beside the executable, and
crash recovery and new digital IDs go there too. A start from a desktop menu, Finder or the Start
menu has no terminal, so this file is what to attach to a bug report: a failed autosave, a page that
would not render, a render worker that could not start and the report of an internal error all land
there.
Each launch moves the previous log to `pdfcraft.1.log` (and that one to `pdfcraft.2.log`), so the
log of a run that crashed survives the next start. The file stops growing at 16 MiB. `--version`
writes no file.

By default PdfCraft's own crates (`pdfcraft*`) log at `info` and everything else at `warn`.
`RUST_LOG` replaces that with env_logger-style directives, for example `RUST_LOG=debug`,
`RUST_LOG=warn,pdfcraft_render=trace` or `RUST_LOG=info,wgpu_core=warn`; a directive ending in `*`
covers every target starting with it (`pdfcraft*=debug`). The logger is
`craft_platform::logs`. It never records the control-channel token or document passwords.

## GPU surface limits

The desktop renderer enables the selected adapter's supported 2D texture extent, while keeping
egui-wgpu's other device requirements. Restored windows on mixed-DPI monitors can exceed its
default 8192-pixel extent even when the GPU supports a larger surface (#577). The enabled extent
never exceeds the adapter's capability. A window larger than even that (restored at another
monitor's scale, or stretched across monitors) gets a surface fitted within the limit and is drawn
at a correspondingly lower scale instead of panicking in `Surface::configure` (vendored egui-wgpu,
`surface_fit`; see `vendor/README.md`). On DX12, PdfCraft's Windows default, the surface is
stretched over the window: softer, but complete and lined up with the pointer. wgpu's GL backend
copies it unscaled into a corner of the window instead.

For blurry or incorrectly scaled UI reports, attach `pdfcraft.log`. Look for the successful
startup `renderer:` line, which records the wgpu adapter, device type, backend and enabled texture
limit, or the OpenGL renderer. Also look for the `drawing it at … and scaling it up` warning: it
means PdfCraft hit the surface-size safety fallback and rendered below the physical window size, so
softness is expected.

## macOS warns about a downloaded PDF

First check which item the alert names. If it names **PdfCraft.app**, check where you
obtained the app and whether it opens on its own. If it names **the PDF**, macOS can
stop the Finder request before PdfCraft receives an open-documents event. In that case
there may be no corresponding entry in `pdfcraft.log`.

For a reproducible report, use a harmless PDF you created yourself. Keep the local
original and download a copy through the same browser or mail app that showed the problem.
Leave the default viewer and security settings unchanged.

1. Before opening the download, check it in Terminal if you want to record whether it
   has a quarantine attribute. Paste this function into Terminal once. It takes the
   file as an argument, so the path is never part of the shell code. This prints only
   the result, without the download source or file name.

   ```sh
   check_quarantine() {
       if attributes=$(xattr "$1" 2>/dev/null); then
           if printf '%s\n' "$attributes" | grep -Fxq com.apple.quarantine; then
               echo "Quarantine attribute present"
           else
               echo "No quarantine attribute listed"
           fi
       else
           echo "Could not read attributes"
       fi
   }
   ```

   Then type `check_quarantine` followed by a space, and drag the PDF from Finder onto
   the Terminal window. Terminal inserts the path already escaped for the shell, so it
   reaches the function as one argument. Check that the line shows the path you expect
   before pressing Return. Do not type or paste the path yourself, and skip this check
   for a file whose name you did not choose.

2. Compare double-clicking the local original and the download in Finder. Record the
   app that opens each file (**Get Info → Open with** shows it; one file can differ from
   another), whether PdfCraft was already running, and whether a tab appeared. If that
   app is not PdfCraft, also try **Open With → PdfCraft** from the file’s context menu,
   without changing its default.
3. If the warning affected the download, cancel it. For the known test document, try a
   fresh download through **File → Open** in PdfCraft. Opening a file can change its
   quarantine state, so record the order of the checks.

Include the macOS and PdfCraft versions, download method, attribute result and the outcome
of each step in the report. Leave out personal documents, file paths and download URLs.
The presence of the attribute alone does not establish why macOS showed the warning.
If you are unsure about a document’s origin, leave it closed.

## Renderer fallback

PdfCraft draws with wgpu, and starts again with eframe's own OpenGL renderer (glow) when wgpu fails
before the app is created: no adapter, no device, or a window surface the device can't configure.
The last of these was a panic, not an error, because wgpu's default error handler panics and
eframe configures the surface before any app code runs; a 2015 Intel GPU whose driver timed out in
`Surface::configure` on wgpu's GL backend closed PdfCraft at launch (#519). Vendored egui-wgpu
configures a new window's surface inside `winit::catch_errors` and returns a validation,
out-of-memory or internal error as `WgpuError::ConfigureSurface` (see `vendor/README.md`). Still a
panic, as upstream: an error in a later reconfigure (resizing, a lost surface); a device lost
during that first configure (wgpu reports it only to a callback, so the first frame panics, after
the app has started); and a window shown at zero size, which is first configured on resize. If
OpenGL can't start either, PdfCraft exits with both errors in the log. The fallback is logged at
`error`, with the wgpu error. Renderer resource creation now uses the same scopes and returns
`WgpuError::CreateRenderer` before the app is created, so a rejected `egui_pipeline` can also
reach this retry instead of the uncaptured-error panic handler. This does not fix the failing
driver's shader compilation, and explicit `PDFCRAFT_RENDERER=wgpu` still disables the retry.
`PDFCRAFT_RENDERER` skips it or chooses OpenGL from the start.

## Software renderer and Remote Desktop

On Windows PdfCraft can draw its window on the processor (`apps/pdfcraft/src/soft`), without wgpu
or OpenGL. It is used by itself in one case: a Remote Desktop session (Azure Virtual Desktop
included, `SM_REMOTESESSION`) on a machine where Direct3D 12 lists no adapter but a software one.
There wgpu still starts, on WARP, but it draws and presents the whole window for every frame, and
Remote Desktop encodes and sends every frame whole; scrolling a page was far slower than in viewers
that paint with GDI. The software renderer keeps the window's pixels between frames, finds the
64-pixel tiles whose triangles differ from the last frame, draws those, and tells Windows only
those rectangles changed. Page tiles at their own size are copied row by row.

`PDFCRAFT_RENDERER=software` chooses it anywhere on Windows, and `PDFCRAFT_RENDERER=wgpu` keeps
Direct3D in a Remote Desktop session. The choice is made once, at start: a session taken over from
the console keeps the renderer it started with. The log's `renderer:` line says `software`. If
the software renderer can't show its first frame, PdfCraft exits with the reason in the log; it
does not start another renderer, because Windows gives a process one event loop.

It owns the window and the event loop where eframe would (`soft/runner.rs` follows eframe's
integrations at the pinned egui revision, and reads and writes the same `app.ron`). Frames are
paced there: at most 60 a second, 30 in a Remote Desktop session. `egui::PaintCallback`s, which
need a GPU, are skipped; PdfCraft has none.

In a Remote Desktop session, whatever the renderer, Preferences ▸ Animation effects set to *Use
system setting* means no animations, so a wheel notch scrolls in one frame rather than a dozen and
zoom doesn't ease (`crates/ui-egui/src/platform/remote.rs`). *On* animates.

## Back up or recover preferences on Windows

Close PdfCraft before copying its settings. For an installed copy, paste `%APPDATA%\PdfCraft` into File Explorer and back up `config.toml`. For a portable copy, back up `PdfCraftData\config.toml` beside the executable. To restore a backup, keep a copy of the current file, put the backup in the same folder, and reopen PdfCraft. Settings may contain recent paths, comment authors and other personal information.

To recover a 0.22 setup after preferences reset in 0.23.0, first close the app and make a backup of the current `config.toml`. In an installed copy, check for the old `%APPDATA%\PdfCraft\data\app.ron`. In a portable copy, check `PdfCraftData\app.ron`. Keep a backup of this file too. Move the current `config.toml` to a backup name and open PdfCraft 0.23.1. It imports the older profile if its PdfCraft settings are still present. To return to settings you already changed in 0.23, close PdfCraft and restore your backed-up `config.toml`.

## Preferences

Linux and FreeBSD store `app.ron` in `$XDG_CONFIG_HOME/pdfcraft/`, or
`~/.config/pdfcraft/` when that variable is unset, empty or relative. This follows the
[XDG Base Directory Specification](https://specifications.freedesktop.org/basedir/latest/).
On first launch after upgrading, existing `app.ron` preferences are copied from the old
data folder without replacing an existing configuration file. The old copy is retained;
logs, crash recovery and digital IDs stay in their data locations. If migration fails,
the app logs the failure and continues using the original preferences folder.
The existing PrintCraft-to-PdfCraft migration runs first. macOS, Windows and portable
copies retain their current preferences locations.

Preferences ▸ Documents and view ▸ **Show form field reminder** controls the ordinary
"This document contains … interactive form fields" notice. Closing that notice turns the
preference off for all open and future documents, including after a restart. Turn the checkbox
back on to restore it immediately. Older settings default to showing the reminder; malformed
values are ignored. This does not change field highlighting or hide security, repair, signature
or XFA notices, and it does not modify the PDF.
Secured forms retain their combined form/security notice and field-highlighting controls with
either reminder preference. Closing that security notice dismisses it only for the current view.

The opt-in UI control channel uses `ui.set` with `key=form-reminder`, `value=on|off`; the same
option is available as `pdfcraft --form-reminder off`. `ui.state.show_form_field_reminder`
reports the persistent choice even with no document open.

## Environment variables

| Variable | Effect |
|---|---|
| `RUST_LOG` | Log levels for standard error and the log file (see [Logs](#logs)) |
| `RUST_BACKTRACE` | `1` adds a backtrace to the report of an internal error |
| `XDG_CONFIG_HOME` | Linux/FreeBSD: absolute configuration base for `pdfcraft/app.ron`; defaults to `~/.config` |
| `XDG_DATA_HOME` | Linux/FreeBSD: base of the log folder and crash recovery; previous preferences are migrated from here |
| `WGPU_POWER_PREF` | GPU choice; by default PdfCraft draws on the GPU the Wayland compositor draws with (it says so through linux-dmabuf feedback), else the GPU that drives the primary display (Windows) or the built-in panel (Linux), else the low-power (integrated) GPU. The log says which one was chosen |
| `WGPU_BACKEND` | Graphics backend; by default Windows uses Direct3D 12, falling back to OpenGL |
| `WGPU_DX12_PRESENTATION_SYSTEM` | Windows, Direct3D 12: `hwnd` presents through a swap chain on the window itself, which Windows stretches while the window is resized (#2738); unset or `visual`, PdfCraft presents through a DirectComposition visual |
| `WGPU_VALIDATION_INDIRECT_CALL` | `1` turns wgpu's check of indirect draw arguments back on. PdfCraft draws nothing indirectly and turns it off, since the compute shader the check needs fails to compile on some drivers (Metal on an Intel Iris Pro), which lost the device at start-up |
| `PDFCRAFT_RENDERER` | `gl` starts with OpenGL (glow) and never loads wgpu; `wgpu` reports a wgpu failure instead of retrying with OpenGL; `software` (Windows) draws on the processor and loads no graphics driver; unset, wgpu is retried with OpenGL when it can't start (see [Renderer fallback](#renderer-fallback)), except in a Remote Desktop session without a graphics processor, which is drawn in software (see [Software renderer and Remote Desktop](#software-renderer-and-remote-desktop)) |
| `PDFCRAFT_TITLEBAR` | Linux: `app` draws PdfCraft's own title bar (window buttons in the tab strip, in the order of GNOME's `button-layout`, and resize edges); `system` keeps the frame winit or the desktop draws; unset, PdfCraft draws its own when the Wayland compositor draws no frames (GNOME), and leaves it to the desktop otherwise (KDE, Sway, Hyprland, X11). Where PdfCraft draws it, Preferences ▸ Use system title bar switches back to winit's frame without a restart; `system` also hides that option |
| `PDFCRAFT_BUILD_LABEL` | Build time: a label for a local or patched build (letters, digits, inner dots), shown after the version in `--version`, About and the log (`0.7.1 (titlebar)`). `packaging/linux/package.sh` also puts it in the file names and the .rpm/.deb release (`1.titlebar`), which upgrades over the release of the same version |
| `PDFCRAFT_BUILD_SHA` | Build time: the commit the build was made from. The app crates read it (`option_env!`, so the engine isn't rebuilt per commit); it is shown, cut to 8 characters, in About ▸ Copy version info. The macOS Info.plist records it as `PdfCraftBuildCommit`: `packaging/macos/package.sh` writes it (`unknown` when the variable is empty, for example in a source tarball where `git rev-parse` fails), and nightly bundles get it from `packaging/macos/nightly.sh` through `nightly_plist.py`. Session health and the nightly source checks use it for nightly builds only. Set by the packaging scripts (`packaging/env.sh`, and `packaging/windows/package.ps1` on Windows) |
| `PDFCRAFT_BUILD_DATE` | Build time: the UTC build date (`YYYY-MM-DD`), read by the app crates (`option_env!`) and shown as `built <date>` in About ▸ Copy version info. It also goes into the Linux and FreeBSD package metadata (`@DATE@` in `packaging/linux/package.sh` and `packaging/freebsd/package.sh`), and nightlies require it to match the version (`packaging/nightly-common.sh`, `packaging/windows/nightly.ps1`). Set by the packaging scripts (`packaging/env.sh`, and `packaging/windows/package.ps1` on Windows). The release Flatpak (`packaging/linux/flatpak-bundle.sh`, `flatpak-oci.sh`) repackages the `package.sh` tarball, so it carries both values. The from-source manifest (`packaging/linux/flatpak/ai.storyteller.pdfcraft.yml`) is an exception: it sets neither variable (its metainfo date comes from its own `date -u`), so a Flatpak built from it shows no commit or date in About |
| `CRAFT_FONTS_DIR` | Build time: a [craft-fonts](https://github.com/storytold/craft-fonts) checkout to embed (Japanese fonts) |
| `CRAFT_I18N_DIR` | Build time: a [craft-i18n](https://github.com/storytold/craft-i18n) checkout, at the commit in `craft-i18n.rev`, whose catalogs the build embeds. Unset, the build is English only; `CRAFT_I18N_REQUIRED=1` makes that an error (see [localization](localization.md)) |
| `PDFCRAFT_SYSTEM_FONTS` | `0` disables installed-font fallback for both interface text and non-embedded CJK page text in the desktop viewer, Combine thumbnails and accessibility figure previews (`cargo xtask screenshots` sets it). Document fallback is display-only: exports, printing, OCR and automation retain the bundled-font path. |
| `FONTCONFIG_FILE` | On Linux/Unix, the Fontconfig configuration file used to discover installed UI fallback fonts (default: `/etc/fonts/fonts.conf`); relative filenames are resolved under `FONTCONFIG_PATH` |
| `FONTCONFIG_PATH` | Directory for a relative `FONTCONFIG_FILE` (default: `/etc/fonts`; the first entry of a search path is used) |

On Linux/Unix, the UI's existing fallback filenames are also searched in Fontconfig's configured
directories and their subdirectories. This finds fonts in Nix store paths and user font directories
without invoking `fc-match` or linking libfontconfig. The scan is cached and bounded; missing or
malformed configuration leaves the ordinary `/usr/share/fonts` and `/usr/local/share/fonts`
candidates available. Font size and glyph-coverage checks still apply. This only reads installed
fonts for the interface; it does not embed them into PDFs or packages.

Relative includes resolve beside the config that contains them. Included directories load only
digit-prefixed `*.conf` files, in lexical order; backups and disabled files are ignored. The scan
limits each config to 1 MiB, visits at most 256 config files/directories, and bounds include depth
to 16 and directory entries to 32,768. Cyclic includes are skipped.

## Fonts and attribution

- `CRAFT_FONTS_DIR=<craft-fonts checkout> cargo build` makes `crates/fonts/build.rs` embed the
  craft-fonts faces as `pdfcraft_fonts::CRAFT_FONTS`. Without it PdfCraft builds, tests and runs, but
  has no Japanese face: Japanese UI text shows replacement boxes and writing Japanese into a PDF
  returns an error. Release builds set it (`.github/workflows/release.yml`), and `ATTRIBUTION.toml`
  lists it as a `[[build_input]]`. Code that uses `CRAFT_FONTS` works when it is empty.
- The desktop app reads one font already installed on the machine at run time, as the last interface
  fallback (`OnDemandFonts` with `SystemCandidates`, the craft font catalog). The page viewer can draw a CID font of an Adobe CJK
  collection that a PDF does not embed with an installed face, on screen only
  (`crates/render/src/system_font.rs`; `RenderConfig::system_fonts` is off by default and set by
  `RenderConfig::on_screen`). Neither font is embedded, shipped, committed or copied, and nothing drawn
  with them is saved or printed. `PDFCRAFT_SYSTEM_FONTS=0` turns both off; `cargo xtask screenshots`
  sets it.
- `cargo xtask assets` fails when an asset file has no `ATTRIBUTION.toml` entry, an entry's hash is
  missing or wrong, a licence is not on the allowlist or its file is missing, or an image, icon or font
  names Adobe as author, except a font under OFL-1.1 alone. The Adobe non-visual data allowed is the
  closed list in `xtask/src/assets.rs` (`adobe_data = true`). `cargo xtask demo-pdf` fails if the PDF
  embeds a font that is not an `ATTRIBUTION.toml` entry.
- The ArtCraft name, wordmark and logos in `docs/brand/` are trademarks of the ArtCraft Team, not open
  source (terms in `docs/brand/LICENSE-brand.txt`); they stay in PdfCraft, unmodified.
