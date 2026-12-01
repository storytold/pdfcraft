<p align="center">
  <img alt="BOLD" src="docs/brand/bold-logo.png" width="180">
</p>

<h1 align="center">BoldPDF</h1>

<p align="center">
  A fast, private PDF workbench for Bold Mechanical &amp; Controls Enterprise, Inc. (BMCE).<br>
  View, organize, annotate, fill, sign and edit PDFs on macOS, Windows, Linux, FreeBSD and the web.
</p>

---

BoldPDF is written in Rust. Documents stay on your machine: no account, no telemetry, no cloud
processing. It is **alpha** software; some features are still incomplete.

BoldPDF is based on [PdfCraft](https://github.com/storytold/pdfcraft) by the ArtCraft team and
community (MIT OR Apache-2.0). It is not made, sponsored or endorsed by the ArtCraft Team.

## What it does

- **Read:** fast rendering, two-up and dark modes, find, bookmarks, page labels, layers, attachments.
- **Organize:** page grid, rotate, reorder, insert, replace, extract, split and combine documents.
- **Review:** comments with replies and status, text markup, shapes, ink, stamps.
- **Forms and signing:** fill interactive forms, create fields, digital signatures.
- **Protect:** open encrypted files, passwords and permissions, redaction.
- **Convert:** export, OCR (Scan & OCR), optimize, preflight.
- **Automate:** `pdfcraft-cli` runs every tool headlessly from scripts, and an opt-in MCP server lets
  AI agents drive it.

## Build and run

Building needs Rust 1.95 or later.

```sh
git clone https://github.com/denny-bold/pdfcraft-ds
cd pdfcraft-ds
cargo xtask models                               # OCR models used by Scan & OCR
cargo run --release -p pdfcraft -- some.pdf      # desktop app
cargo run --release -p pdfcraft-cli -- tools     # command-line tool: list the automation tools
```

Japanese interface and text support comes from the optional
[craft-fonts](https://github.com/storytold/craft-fonts) build input:

```sh
git clone https://github.com/storytold/craft-fonts ../craft-fonts
CRAFT_FONTS_DIR=../craft-fonts cargo run --release -p pdfcraft -- some.pdf
```

Packaging scripts for each platform are in [`packaging/`](packaging/). Development notes (logs,
environment variables) are in [docs/development.md](docs/development.md).

The internal crate names (`pdfcraft-engine`, `pdfcraft-ui-egui`, …) and the executable names
(`pdfcraft`, `pdfcraft-cli`) are kept from upstream so upstream fixes can still be merged.

## Workspace layout

| Crate | What it does |
|---|---|
| `pdfcraft-filters` | PDF stream filters (Flate, LZW, ASCII85, RunLength, predictors) |
| `pdfcraft-crypt` | Standard security handler: RC4, AES-128/256, permissions |
| `pdfcraft-cos` | PDF object layer: parsing, repair, incremental and full writing |
| `pdfcraft-organize` | Page operations, combine / extract / split, bookmarks, page labels |
| `pdfcraft-annot` | Comments and their appearance streams |
| `pdfcraft-forms` | Interactive forms |
| `pdfcraft-render` | Rendering, inspection and text extraction |
| `pdfcraft-engine` | The façade every frontend uses: sessions, edits, undo, saving |
| `pdfcraft-automation` | Headless tool table, `pdfcraft-cli run`, the opt-in MCP server |
| `pdfcraft-ui-egui` | The desktop and web interface |

## License and credits

The code is licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your
option, as inherited from PdfCraft. Copyright (c) 2026 ArtCraft Team and the PdfCraft contributors;
changes copyright (c) 2026 Bold Mechanical &amp; Controls Enterprise, Inc.

The BOLD name and logo and the BoldPDF app icon are trademarks of Bold Mechanical &amp; Controls
Enterprise, Inc. They are not open source and not covered by the code license; see
[docs/brand/LICENSE-brand.txt](docs/brand/LICENSE-brand.txt).

Bundled fonts, icons and data keep their own open licenses, listed in
[ATTRIBUTION.md](ATTRIBUTION.md); required notices are in [NOTICE](NOTICE).
