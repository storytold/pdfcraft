# BoldPDF app icon

<img src="hicolor/256x256/apps/nyc.boldmechanical.boldpdf.png" alt="BoldPDF app icon: the BOLD logo on a white tile" width="128">

The BOLD logo (`docs/brand/bold-logo.png`) centred on a white rounded tile (`rx` = 112/512 of the
side) with a light grey hairline edge. Windows and Linux use the full-bleed tile; macOS puts it on
Apple's grid (an 824 px body centred on a transparent 1024 px canvas).

Regenerate everything with `python3 packaging/icons.py` (needs Pillow), then update the SHA-256
values in `ATTRIBUTION.toml` and run `cargo xtask assets --write`.

The source logo is 440 px, so the 512 px and 1024 px renders are upscaled. Replace
`docs/brand/bold-logo.png` with a larger or vector original and rerun the script for sharper icons.

Licence: BMCE trademark, not open source ([LICENSE.txt](LICENSE.txt),
[`docs/brand/LICENSE-brand.txt`](../../docs/brand/LICENSE-brand.txt)). File names are kept from
upstream PdfCraft so the build and packaging scripts need no change.

## Files

| File | What it is |
|---|---|
| `pdfcraft.svg` | the master tile (the 512 px PNG embedded in an SVG) |
| `pdfcraft-small.svg` | the same at 256 px, for places where size matters |
| `pdfcraft-1024.png` | 1024 px on Apple's grid; also the runtime Dock icon on macOS |
| `pdfcraft.icns` | macOS icon (16–1024 px) |
| `pdfcraft.ico` | Windows icon (16–256 px), embedded in `pdfcraft.exe` by `apps/pdfcraft/build.rs` |
| `pdfcraft-document.svg` / `.ico` | Windows PDF file icon (Lucide outline, unchanged from upstream; LICENSE-document.txt) |
| `hicolor/<n>x<n>/apps/nyc.boldmechanical.boldpdf.png` | Linux hicolor theme, 16–512 px; the 256 px one is the runtime icon on Windows and Linux and the About-dialog mark |
| `hicolor/scalable/apps/nyc.boldmechanical.boldpdf.svg` | Linux scalable icon (copy of the master) |
