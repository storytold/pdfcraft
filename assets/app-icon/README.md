# rPdf app icon

<img src="rpdf-small.svg" alt="rPdf app icon: a white page on a red tile" width="128">

**Figure:** a white sheet with a folded top-right corner, two text lines and a red label bar, centred
on a full-bleed colour field. A PDF workbench reads as a page, and the page survives every size a
taskbar, a file list and a setup wizard use.

**Style:** flat geometry, no raster details, no lettering. Everything is a rectangle, a polygon or a
rounded corner, so the same shapes exist in the SVG, the `.ico`, the `.icns` and the PNGs.

**Palette:** four colours.

| Colour | Hex | Used for |
|---|---|---|
| rPdf red (app colour) | `#b70228` | the tile and the label bar |
| Fold shadow | `#8c001e` | the folded corner of the sheet |
| White | `#ffffff` | the sheet |
| Paper grey | `#cdcbc6` | the two text lines |

**Tile:** `viewBox="0 0 512 512"`, a rounded square with `rx=112` that fills the canvas. Windows and
Linux icons use the full-bleed tile. macOS icons put it on Apple's grid (an 824 px body centred on a
transparent 1024 px canvas).

**Provenance:** drawn for rPdf as plain geometry — no tracing, no third-party artwork and no font
outlines, so nothing here derives from another product's marks.
Licence: [LICENSE.txt](LICENSE.txt) (`MIT OR Apache-2.0`, like the repo).

## Files

| File | What it is |
|---|---|
| `rpdf.svg` | the master vector; every PNG, `.ico` and `.icns` follows it |
| `rpdf-small.svg` | the same tile without the text lines and with a heavier bar, for 16–32 px (and this README) |
| `rpdf-1024.png` | 1024 px on Apple's grid; also the runtime Dock icon on macOS |
| `rpdf.icns` | macOS icon (16–1024 px) |
| `rpdf.ico` | Windows icon (16–256 px), embedded in `rpdf.exe` by `apps/rpdf/build.rs` |
| `rpdf-document.svg` | Windows PDF file icon master: a sheet with a folded corner, three grey lines and a red label; no font dependency |
| `rpdf-document.ico` | Windows PDF file icon (16–256 px), embedded as resource 2 in `rpdf.exe` |
| `rpdf-nightly*` | the nightly channel's icons: the same tile on a charcoal field |
| `hicolor/<n>x<n>/apps/ai.storyteller.rpdf.png` | Linux hicolor theme, 16–512 px; the 256 px one is the runtime icon on Windows and Linux |
| `hicolor/scalable/apps/ai.storyteller.rpdf.svg` | Linux scalable icon (copy of the master) |

Where it shows: `crates/ui-cpui/src/app.rs` sets the window icon (title bar, taskbar, Alt-Tab) from
the 256 px PNG, and the Wayland app id `ai.storyteller.rpdf`; `packaging/linux/ai.storyteller.rpdf.desktop`
names the hicolor icon.

Windows PDF files use resource 2 (`"rpdf.exe",-2`) when rPdf is chosen as the default reader; the app
keeps resource 1. Both icons are embedded, requiring no runtime sidecar. This provides a file type
icon; first-page thumbnails still need a thumbnail provider.

## Regenerate

```sh
packaging/icons.sh        # renders every size from the SVG (needs resvg and python3; iconutil for the .icns)
cargo xtask assets        # then update the sha256 values in ATTRIBUTION.toml and run with --write
```
