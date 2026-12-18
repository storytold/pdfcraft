# PiDF app icon

<img src="pidf-small.svg" alt="PiDF app icon: an open book with the letter π on a navy tile" width="128">

**Motif:** an open book seen from the front, with the letter π on its pages: a reader for mathematical
and scientific papers.

**Style:** flat shapes, no outlines or gradients. The front pages sit on two page stacks, separated
from them by thin gaps of the tile colour; the left page is a shade lighter than the right.

**Palette:** three colours.

| Colour | Hex | Used for |
|---|---|---|
| Navy (app colour) | `#263341` | the tile, the π and the gaps between the pages |
| Page | `#ebe8dd` | the page stacks and the right-hand page |
| Light page | `#f1ede6` | the left-hand page |

**Tile:** `viewBox="0 0 512 512"`, a navy rounded square with `rx≈102` filling the canvas. Windows and Linux
icons use the full tile. macOS icons put it on Apple's grid (an 824 px body centred on a transparent
1024 px canvas).

**Provenance:** the project owner's original design (a 2000 px raster), vectorised for PiDF: the
outlines are sub-pixel contours of the raster, simplified to within 0.3 px, with the book made
exactly symmetric about the spine and the tile redrawn as a clean rounded square.
Licence: [LICENSE.txt](LICENSE.txt) (`MIT OR Apache-2.0`, like the repo).

## Files

| File | What it is |
|---|---|
| `pidf.svg` | the master vector (about 6 KB); every PNG, `.ico` and `.icns` is rendered from it |
| `pidf-small.svg` | a copy of the master, for places that link the small vector, such as this README |
| `pidf-1024.png` | 1024 px on Apple's grid; also the runtime Dock icon on macOS |
| `pidf.icns` | macOS icon (16–1024 px); written by `packaging/icons.sh` with `iconutil` on macOS, or by hand from the same renders elsewhere |
| `pidf.ico` | Windows icon (16–256 px), embedded in `pidf.exe` by `apps/pidf/build.rs` |
| `pidf-document.svg` | Windows PDF file icon master: a Lucide document outline, red badge and outlined PDF lettering; no font dependency |
| `pidf-document.ico` | Windows PDF file icon (16–256 px), embedded as resource 2 in `pidf.exe` |
| `hicolor/<n>x<n>/apps/io.github.sourishmaniyar.pidf.png` | Linux hicolor theme, 16–512 px; the 256 px one is the runtime icon on Windows and Linux |
| `hicolor/scalable/apps/io.github.sourishmaniyar.pidf.svg` | Linux scalable icon (copy of the master) |

Where it shows: `apps/pidf/src/main.rs` sets the window icon (Dock, taskbar, Alt-Tab, launcher) and the
Wayland app id `io.github.sourishmaniyar.pidf`; `packaging/linux/io.github.sourishmaniyar.pidf.desktop` names the
hicolor icon. The 128 px hicolor render is also PiDF's mark inside the app: Home's community card and
the About dialog (`app_mark` in `crates/ui-egui/src/widgets.rs`).

Windows PDF files use resource 2 (`"pidf.exe",-2`) when PiDF is chosen as the default
reader; the app keeps resource 1. The document outline is adapted from Lucide `file-text`
1.49.0 (ISC); its badge and outlined lettering are original (`MIT OR Apache-2.0`), covered by
[LICENSE-document.txt](LICENSE-document.txt). Both icons are embedded, requiring no runtime
sidecar. This provides a file type icon; first-page thumbnails still need a thumbnail provider.

## Regenerate

```sh
packaging/icons.sh        # needs resvg and python3; iconutil (macOS) for the .icns
cargo xtask assets        # then update the sha256 values in ATTRIBUTION.toml and run with --write
```
