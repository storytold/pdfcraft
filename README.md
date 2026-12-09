# PiDF

**A PDF reader for people who read papers.**

PiDF is a native PDF reader, written in Rust, that understands the structure of the papers you open. Rest the pointer on "Lemma 2.1", "(3.4)" or "[12]" and the statement, equation or bibliography entry appears right there, without losing your place. It runs offline on macOS, Windows, Linux and FreeBSD, with no account and no telemetry.

PiDF is a fork of [PdfCraft](https://github.com/storytold/pdfcraft). It keeps PdfCraft's PDF engine and editing tools and adds a reading layer for mathematical and scientific documents.

---

## Contents

- [Download](#download)
- [Reading papers](#reading-papers)
- [Navigating long documents](#navigating-long-documents)
- [Scans and OCR](#scans-and-ocr)
- [Making it yours](#making-it-yours)
- [Everything else a PDF tool does](#everything-else-a-pdf-tool-does)
- [Automation](#automation)
- [Building](#building)
- [Privacy](#privacy)
- [Status](#status)
- [License](#license)

---

## Download

Get PiDF from the [latest release](https://github.com/SourishManiyar/pidf/releases/latest). Every release is built from `main`, which carries all of PiDF's features.

| Platform | Download |
|---|---|
| macOS 11 or later (Apple silicon and Intel) | `.dmg` |
| Windows 10 or later (x64, 32-bit x86, ARM64) | `.msi` installer or portable `.zip` |
| Linux x86_64 and aarch64 | AppImage, `.deb`, `.rpm`, Flatpak or `.tar.gz` |
| Linux riscv64 | `.tar.gz` |
| FreeBSD 14 x86_64 | `.tar.gz` |
| Web browser | a static site (`pidf-web-<version>.zip`) |

Each desktop release also has `pidf-cli`, the command-line tool, as its own archive. To build from source instead, see [Building](#building).

---

## Reading papers

### Previews of what a reference points to

Papers are full of pointers: *by Theorem 3.2*, *see (4.1)*, *as in [7]*. Following one usually means jumping away and then trying to find your way back. PiDF shows the target in a floating preview instead.

- **Links.** Rest the pointer on an in-document link for a moment and a preview opens on the block the link points to: the theorem, the equation with its number, the section heading, the figure with its caption. The caption names what it is ("Equation (3.4)", "Section 2"). The preview is as wide as the target's text column, and you can scroll it to see what comes before and after.
- **References with no link.** Many PDFs have no hyperlinks at all. PiDF reads the text itself, finds mentions such as *Lemma 2.1*, *Theorems 3 and 4*, *(3.4)* or *Section 3*, and resolves each one to the block it names. These previews are marked **inferred**, so you always know when a preview comes from reading the text rather than from a link.
- **Citations.** Rest the pointer on `[12]`, on one part of `[1, 3–5]`, on `[BKM20]`, or on an author–year citation such as *Okafor (2020c)*, and the matching bibliography entry appears.
- **Out of the way.** Previews never take a click or a selection, and they never move the page. Right-click keeps a preview open and <kbd>Esc</kbd> closes it. You can turn hover previews and inferred previews off separately in **Preferences ▸ Documents and view**, and set the preview size.

### What PiDF reads from a page

Previews rest on a layout analysis of each page, built from the glyphs and fonts the PDF contains:

- **Page layout:** columns, lines, paragraphs, displayed equations with their numbers, figures and tables, footnotes, running heads and page numbers, and the reading order.
- **Sections:** the section tree, from numbered and unnumbered headings.
- **Theorem-like statements and proofs:** theorems, lemmas, propositions, corollaries, definitions, remarks, examples and so on, with their numbers and names, where each proof ends (a box, a filled or open square, or "QED"), and which statement each proof proves.
- **The reference graph:** every statement, proof, heading, display and float, and every mention of one, with its target, whether it came from a link or from the text, and how confident the match is. When a link and the text disagree, PiDF reports it.
- **The bibliography:** the reference list (under *References*, *Bibliography*, *Literature* or *Works cited*, across pages and columns), split into entries with their labels and fields. Numeric, alphabetic and author–year citations are matched to their entries. A citation with no matching entry, or with several, is reported rather than guessed.

This works best on LaTeX-typeset papers, and every part of it is scored against test papers typeset with TeX, where the true structure is known exactly. A match PiDF isn't sure of is left out rather than shown wrong.

### Comfortable for long sessions

- **A true dark mode for documents.** Pages turn dark and text turns light, but colours keep their hue: a red line stays red instead of turning cyan, as it would with plain inversion. Photographs and other pictures are left exactly as they are. A **gamma** setting (0.50–2.50) makes text thinner or bolder to suit your screen and eyes.
- **The same view every time.** Each document opens at your default zoom and page layout rather than whatever the file asks for. You can turn this off in Preferences.
- **Readable at any size:** an adjustable interface text size and interface font, light and dark interface themes, tiled rendering that stays sharp at high zoom, and a distraction-free Read mode.
- **Faithful rendering** of the details papers depend on: ligatures and kerning, mathematical fonts, right-to-left and complex scripts, vertical CJK text, shadings and transparency.

---

## Navigating long documents

- **A navigation bar** under the menus: back and forward through your view history, the page number (or the document's own page label, such as *iv*), the previous and next page, zoom, fit, rotation and page display. Select, Hand and the comment tools sit at its left edge.
- **Create table of contents.** Build a bookmark outline in one step from the document's own contents page, or, without one, from its headings. Printed page numbers are matched to the right pages, front matter included. Then edit the outline as a list: rename, re-level and reorder entries, or paste in an outline as text.
- **Bookmarks** with a search box that finds nested entries even when their parents are collapsed.
- **Thumbnails** at an adjustable size, labelled with the document's page labels.
- **Find as you type** across the whole document, and **select text in reading order**, across columns too.
- **The command search.** Press <kbd>⌘K</kbd> / <kbd>Ctrl+K</kbd> to find any tool or command by name.

---

## Scans and OCR

- **A built-in OCR engine based on PaddleOCR's PP-OCRv5 models**, running locally on the [rten](https://github.com/robertknight/rten) runtime. It recognises Latin-script languages (English, German, French, Spanish, Italian, Portuguese, Dutch, Polish, Czech, Hungarian, Swedish, with accented and Greek letters), Greek, Chinese and Japanese, and gives every word a confidence score.
- **Recognize text in area** (**Edit ▸ Recognize text in area**): drag a rectangle over a scan, and the words in it are copied to the clipboard. The document is not changed. If the area already has selectable text, that text is copied instead.
- **Recognize text** for whole pages, page ranges or folders, with clean-up first (auto-rotate, deskew, denoise, binarize) and a **Verify** screen where you can check low-confidence words and correct them before applying.
- **Split two-page spreads.** A scanned book often has two book pages on each PDF page. **Organize ▸ Split two-page spreads…** turns each one into two pages. It finds the gutter between them, or uses a fixed position you choose. Nothing is re-encoded, so the file barely grows, and bookmarks, links and comments go to the right half.

---

## Making it yours

- **Theme files.** Write your own interface colours as a small TOML file on top of the built-in light or dark palette. PiDF checks it for readability and contrast, and redraws as soon as you save a change. A broken file is refused with a notice, and the last good theme stays.
- **Layout presets** apply a set of interface settings (panels, widths, text size and so on) in one step, and **Undo layout preset** puts back exactly what they changed.
- **Interface options:** text size, interface font, Tools panel side, panel widths and reference preview size, all in **Preferences**.

---

## Everything else a PDF tool does

PiDF inherits PdfCraft's full PDF toolset, so you don't need a second app to work with a document:

| | |
|---|---|
| **Comments** | Highlights and other text markup, notes, shapes, ink, text boxes and stamps, as threaded conversations; XFDF/FDF exchange |
| **Forms** | Fill and create forms, with calculations in a sandboxed JavaScript interpreter; Fill & Sign |
| **Pages** | Rotate, delete, crop, move and insert pages; combine files; extract pages; split documents |
| **Editing** | Edit existing text and images; headers, footers, watermarks and Bates numbers |
| **Security** | Open and apply passwords (RC4 to AES-256), redact, remove hidden data, sign and validate digital signatures |
| **Convert** | Create PDFs from images or text; export to HTML, Word, RTF or images; check and convert to PDF/A |
| **More** | Compare two documents, measure distances and areas, optimize file size, check accessibility, print booklets and posters |

Saves are safe: ordinary saves append your changes and leave the original bytes untouched, writes are atomic, undo survives saving, and unsaved work is autosaved and never discarded without asking.

---

## Automation

Every feature is also available without the window, through `pidf-cli` and an opt-in [MCP](https://modelcontextprotocol.io) server for AI agents. PiDF's reading features have their own tools:

| Tool | What it returns |
|---|---|
| `page_layout` | Columns, blocks with their kinds and confidence, and the reading order of a page |
| `doc_sections` | The section tree |
| `doc_blocks` | Statements, proofs, numbered headings, displays and floats, with where they are |
| `doc_references` | Every mention and citation, with its target, source (link or inferred) and confidence |
| `doc_bibliography` | The reference list's entries, their fields, and how often each is cited |
| `link_preview`, `dest_list` | The block a link or named destination points to, and the document's named destinations |
| `ocr_area_text` | The words recognised in a rectangle of a page |
| `page_split_spreads` | Split two-page spreads into single pages |

```sh
pidf-cli tools                                  # every tool and its JSON Schema
pidf-cli run doc_references doc=1               # call one tool
pidf-cli run --script steps.json --root ./work  # run several steps in one session
pidf-cli text paper.pdf --page 3                # text in reading order
```

The MCP server runs only while an agent starts it (`pidf-cli mcp`). It talks over stdin and stdout and opens no network port:

```json
{ "mcpServers": { "pidf": { "command": "pidf-cli", "args": ["mcp", "--root", "/path/to/your/papers"] } } }
```

With `--root`, every file it reads or writes stays inside that folder.

---

## Building

You need Rust 1.95 or later.

```sh
git clone https://github.com/SourishManiyar/pidf
cd pidf
cargo xtask models                                   # fetch the OCR models, checked by SHA-256
cargo run --release -p pidf -- paper.pdf      # the app
cargo run --release -p pidf-cli -- --help     # the command-line tool
```

The fonts for Japanese, Chinese, Korean, Arabic, Hebrew, Thai, Devanagari and other scripts come from [craft-fonts](https://github.com/storytold/craft-fonts), an optional build input. Clone it into `craft-fonts/` inside this checkout (the folder is ignored by git), at the commit the release workflow pins (`craft-fonts-ref` in `.github/workflows/release.yml`):

```sh
git clone https://github.com/storytold/craft-fonts craft-fonts
git -C craft-fonts checkout b076417b5880bd4154bd22f00695b1d28c6bea83
```

Every build then embeds it, with no variable to set: `.cargo/config.toml` points `CRAFT_FONTS_DIR` at that folder. A `CRAFT_FONTS_DIR` you set yourself wins, so `CRAFT_FONTS_DIR=/path/to/craft-fonts cargo build` uses another checkout. Without the folder PiDF still builds and runs, with a `building without craft-fonts` warning, but has no face for those scripts. The fonts add about 41 MiB to the app.

Development notes are in [docs/development.md](docs/development.md), and the rules every contributor follows are in [AGENTS.md](AGENTS.md).

---

## Privacy

- Your documents never leave your machine. There is no account, no telemetry and no cloud processing, and OCR runs locally.
- PiDF makes no network request of its own. There is no update check: new versions are announced on the [releases page](https://github.com/SourishManiyar/pidf/releases).
- The MCP server and the UI control channel are both off unless you start them. The control channel listens only on loopback and needs a random token that only you can read.

---

## Status

PiDF is in early development, and so is PdfCraft underneath it. The reading features are newest: they are tuned on LaTeX papers, and documents typeset other ways may get fewer previews. Previews from links work on any PDF. Previews inferred from the text are not available in the web build.

Bug reports and ideas are welcome at [github.com/SourishManiyar/pidf/issues](https://github.com/SourishManiyar/pidf/issues).

---

## License

PiDF is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Required notices are in [NOTICE](NOTICE). Bundled fonts, icons, models and other assets keep their own open licences, listed in [ATTRIBUTION.md](ATTRIBUTION.md).

PiDF is based on [PdfCraft](https://github.com/storytold/pdfcraft), by the ArtCraft Team and the PdfCraft contributors, whose copyright notice it keeps.
