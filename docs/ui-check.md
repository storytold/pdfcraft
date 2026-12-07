# Scripted interface checks: `cargo xtask ui-check`

`cargo xtask ui-check` drives the built desktop app through its opt-in control channel. It is
for showing that a change to interface code works in the real app, beyond the in-process
kittest tests.

```sh
cargo xtask ui-check                                   # every scenario in xtask/ui-check/scenarios/
cargo xtask ui-check xtask/ui-check/scenarios/dark.toml --no-build
cargo xtask ui-check --update-baselines                # record baselines on this machine
```

It is related to storytold/pdfcraft#9000, which proposes a cross-platform runner and has a
Windows implementation outside the repository. This one is Linux-first; see "Platforms" below.

## What a run does

1. **Build.** It runs `cargo build -j 2 -p pdfcraft -p pdfcraft-cli`; `--no-build` skips this.
   The build finishes before any app starts, and scenarios run one at a time, so a build and
   the app never run together.
2. **Prepare a scratch folder** per scenario, under `target/ui-check/<run>/<scenario>/`:
   - its own `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME` and `XDG_STATE_HOME`;
   - an `app.ron` seeded there, so the app neither copies in the user's settings nor checks
     for updates (which would use the network and put a dialog over the screenshots), and the
     author is a neutral `UI check` rather than the system user's name;
   - a generated three-page Helvetica PDF. Nothing is embedded and nothing is downloaded.
3. **Launch** `pdfcraft --new-window --control <scratch>/control.json fixture.pdf` with
   `PDFCRAFT_SYSTEM_FONTS=0`. Only PdfCraft's own OFL fonts are drawn, as AGENTS.md §1.4
   requires for published screenshots.
4. **Replay the steps** through `pdfcraft-cli ui --control …`.
5. **Write artifacts:** screenshots, every `ui.inspect` tree, diff images and a JSON report per
   scenario, plus `target/ui-check/<run>/report.json` for the run.
6. **Check your settings.** The report says whether your own `~/.config/pdfcraft/app.ron` kept
   its size and modification time. A run that changed it fails. A PdfCraft of your own that
   saves its settings during the run trips this check too: close it first.

The control channel stays as it always is: the runner starts the app with `--control`, the app
listens on loopback with a fresh token, and the token is in an owner-only file in the scratch
folder. Nothing is enabled by default.

## Scenarios

Scenarios are TOML (or the same as JSON). Unknown fields and steps are refused.

```toml
version = 1
name = "dark"                   # names the folder and baselines: letters, digits, - and _
description = "…"
window = [1280, 800]            # starting size in points (default)
fixture = "text"                # or "none" to start at Home
theme_file = "../themes/x.toml" # optional, relative to the scenario; drawn before the steps

[[step]]
set = { key = "theme", value = "dark" }                  # ui.set; or_skip = "why" skips the rest only if the app doesn't offer the value
[[step]]
command = "app.preferences"                               # ui.command
[[step]]
click = { label = "OK" }                                  # ui.click: label, id or at = [x, y]
[[step]]
key = { key = "Escape", modifiers = [] }                  # ui.key
[[step]]
resize = [800, 600]                                       # ui.resize
[[step]]
move = [400, 300]                                         # ui.move (hover)
[[step]]
wait_ms = 300                                             # at most 5000
[[step]]
screenshot = "main"                                       # PNG + its inspect tree, compared with the baseline
[[step]]
expect = { label = "Theme file", role = "Label", enabled = true }   # exists = false to require absence
[[step]]
state = { pointer = "/theme", equals = "Dark" }           # or null = true
[[step]]
layout = { sizes = [[1280, 800], [1024, 700]], allow_overlap = [], allow_clipped = [] }
[[step]]
skip_if = { label = "Find tools and commands", reason = "no translations in this build" }
```

### The default scenarios

| Scenario | What it shows |
|---|---|
| `light`, `dark` | the main window and Preferences in each theme, with layout checks at two sizes |
| `min-window` | the smallest window (480 × 520) with a document and with Preferences |
| `text-sizes` | interface text at 90, 100, 110, 120 and 130 % |
| `german` | long German strings in the main window and Preferences |
| `rtl` | Arabic, right to left |
| `custom-theme` | a theme file (`themes/ocean-ink.toml`) over Dark, then back to Light |

`german` and `rtl` need a build with translations (`CRAFT_I18N_DIR` set to a craft-i18n
checkout). Without them the app offers only English, so these scenarios report **skipped**, not
passed.

`min-window` fails on the current interface. The Preferences dialog is 610 pt wide
(`crates/ui-egui/src/dialogs.rs`), so in the 480 pt window it is cut off on the left, and
the navigation bar's Zoom in button hangs past the right edge. The scenario reports these as
found, rather than allow-listing them.

## Checks

### Inspect tree

- `expect` matches a widget's accessible name exactly, as `ui.inspect` reports it in `label`.
  It can also check the role and whether the widget is enabled.
- `layout` looks at every interactive or labelled widget with an area, at each window size:
  - **Clipped:** partly outside the window, with 0.5 units of tolerance.
  - **Overlapping:** two widgets, neither inside the other in the tree, that share more than
    2 square units and more than 10 % of the smaller one.
  - **Off screen:** widgets entirely outside the window (scrolled away) are counted but are not
    problems.
  - **Dialogs:** while a dialog is open, only the widgets inside it are checked. The tree has no
    stacking order, and what a modal dialog covers isn't on show.
  - **Named widgets only:** static text is named by its value. Unnamed nodes (window-resize
    edges, scroll contents, containers) and the text runs inside a label are left out.
  - It can't see text cut short inside its own widget: AccessKit carries the whole label, not
    what was drawn.

### Screenshots

Each screenshot is taken again until two captures in a row are identical, at most five times, so a
scroll bar fading out or a notice timing out isn't caught half way (`settled: false` in the report
if it never settles). A run also starts with animations off. A capture the app couldn't draw in
time (a covered window) is retried.

A pixel differs when a channel differs by more than **8** (of 255). A screenshot matches its
baseline when it has the same size and at most **0.2 %** of its pixels differ. That absorbs
antialiasing and GPU rounding, but not a moved or recoloured widget.

A failing comparison writes `<name>.diff.png` with the differing pixels in red.

Baselines live in `target/ui-check/baselines/<scenario>/` (or `--baselines DIR`), with
`setup.json` recording the system and the display scale. A screenshot with no baseline for this
setup (none recorded, or recorded on another system or scale) isn't compared: the scenario then
reports **unverified**, not passed, with the number of screenshots it couldn't compare. They are local by default, because they depend on
the GPU, the scale and the fonts.

`--update-baselines` records them and refuses to run when `CI` is set (to anything but empty,
`false` or `0`). Baselines show only
PdfCraft's interface, Lucide icons, its OFL fonts and the generated fixture, so they contain
only allowed assets (AGENTS.md §1.2). Committing any would still need `ATTRIBUTION.toml`
entries.

## Platforms

Isolation relies on the XDG variables, which PdfCraft reads on Linux and the BSDs. macOS and
Windows keep its settings in system folders that these variables don't move, so the runner
refuses to run there rather than touch your settings. A portable-mode copy would be the way to
add them.

The app needs a display (Wayland or X11). A sandbox without one, or without loopback
networking, can't run it.

The window opens on your desktop and must stay visible while a run goes on:

- **A covered window isn't drawn.** On Wayland, a window that is fully covered gets no frames,
  so `ui.screenshot` times out ("the window is not being drawn"). The runner retries, but a
  window that stays covered fails the step.
- **Typing reaches it.** Keys you type while the test window has focus reach the app and can
  open things a scenario didn't (the command palette, say), which then shows in the layout
  check.

Running under a separate display (a nested compositor, or `xvfb-run` on X11) avoids both. The
runner doesn't set one up.

If no other PdfCraft is running when a scenario starts, the test instance becomes the one that
listens for launches on this display (`apps/pdfcraft/src/single_instance.rs`). A file opened in
PdfCraft from your desktop during the run then opens in the test window, and closes with it.
