<p align="center">
  <img src="assets/app-icon/hicolor/256x256/apps/ai.storyteller.pdfcraft.png" width="128" height="128" alt="PdfCraft icon: an engraved lion on a red tile">
</p>

<h1 align="center">PdfCraft</h1>

<p align="center">
  <b>An open-source PDF reader and editor, written from the ground up in Rust.</b><br>
  Read, review, fill, organize and secure PDFs in a fast native app that keeps your documents on your machine.<br>
  macOS · Windows · Linux · FreeBSD · the web
</p>

<p align="center">
  <img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-b70228?style=flat-square">
  <img alt="Written in Rust" src="https://img.shields.io/badge/written%20in-Rust-8a011e?style=flat-square">
  <img alt="Status: alpha" src="https://img.shields.io/badge/status-alpha-b70228?style=flat-square">
  <img alt="No account, no telemetry" src="https://img.shields.io/badge/no%20account-no%20telemetry-8a011e?style=flat-square">
</p>

<p align="center">
  <img src="docs/images/pdfcraft-viewer.png" alt="PdfCraft with the PdfCraft Showcase cover page open, the All tools panel on the left and threaded comments on the right" width="100%">
</p>

<p align="center">
  <a href="#why-pdfcraft">Why PdfCraft</a> ·
  <a href="#reading">Reading</a> ·
  <a href="#finding-and-navigating">Finding</a> ·
  <a href="#comments-forms-and-layers">Comments &amp; forms</a> ·
  <a href="#organizing-pages">Organizing</a> ·
  <a href="#security-and-signatures">Security</a> ·
  <a href="#scan-and-ocr">OCR</a> ·
  <a href="#more-tools">More tools</a> ·
  <a href="#automation-and-agents">Automation</a> ·
  <a href="#getting-started">Getting started</a> ·
  <a href="#project-status">Status</a>
</p>

---

## Why PdfCraft

- **Faithful.** Pages render the way their authors meant them: world scripts, vertical Japanese, colour emoji, gradients, soft masks, blend modes and transparency.
- **Safe with your work.** Ordinary saves append your changes and leave the original bytes untouched. Writes are atomic, undo survives saving, changes are autosaved, and unsaved work is never discarded without asking.
- **Robust.** PdfCraft opens files from strangers, so it treats every file as hostile. Damaged documents are repaired, and each page renders in isolation, so one bad page cannot take down the rest.
- **Private.** No account, no telemetry and no cloud processing. Everything happens offline, on your own machine.
- **Open.** The engine, the command-line tool and the app are all open source under MIT or Apache-2.0.

## Reading

PdfCraft takes care with the details that make a page feel right: kerning and ligatures, right-to-left and complex scripts, vertical CJK text, shadings and optional content.

<p align="center">
  <img src="docs/images/pdfcraft-scripts.png" alt="The Scripts of the World page: Arabic, Hebrew, Devanagari, Thai, Greek, Cyrillic, Chinese, Korean, IPA, Armenian, Georgian and Tamil samples, with vertical Japanese in the right margin" width="100%">
  <br>
  <sub>Twelve writing systems on one page, plus vertical Japanese.</sub>
</p>

- **Sharp at any zoom.** Large pages render in tiles, so text stays crisp at high magnification.
- **Layouts for every task:** continuous scrolling, single page, two-up, view rotation, full screen and a distraction-free Read mode. `pdfcraft --two-paged file.pdf` opens a file straight into two-page view.
- **Light and dark themes**, designed for long reading sessions.
- **Tabs** for every open document, with a dot on any tab that has unsaved changes. Right-click a tab to reopen the last closed file or reveal it in your file manager.

<table>
<tr>
<td width="50%"><img src="docs/images/pdfcraft-twoup.png" alt="Two facing pages in Read mode with the dark theme"></td>
<td width="50%"><img src="docs/images/pdfcraft-dark.png" alt="The dark theme showing a syntax-coloured code listing and a fractal image, with the comments panel open"></td>
</tr>
<tr>
<td align="center"><sub>Two-up Read mode</sub></td>
<td align="center"><sub>The dark theme, with the comments panel open</sub></td>
</tr>
</table>

## Finding and navigating

- **Find as you type** across the whole document, and step through matches with <kbd>⌘G</kbd> / <kbd>Ctrl+G</kbd>.
- **Select and copy text in reading order**, including multi-column layouts, right-to-left runs and CJK.
- **Bookmarks** with a search box that finds nested entries even when their parents are collapsed.
- **Page thumbnails** at an adjustable size (50–150%), labelled with the document's own page labels (i, ii, 1, 2…).
- **The command palette.** Press <kbd>⌘K</kbd> / <kbd>Ctrl+K</kbd> to search every tool and command, or browse the **All tools** catalogue.

<table>
<tr>
<td width="50%"><img src="docs/images/pdfcraft-find.png" alt="The find bar showing match 10 of 16 for the word 'type'"></td>
<td width="50%"><img src="docs/images/pdfcraft-bookmarks.png" alt="The Bookmarks panel showing a nested outline with page labels such as Cover, i and ii"></td>
</tr>
<tr>
<td align="center"><sub>Find as you type</sub></td>
<td align="center"><sub>Nested bookmarks with the document's page labels</sub></td>
</tr>
<tr>
<td width="50%"><img src="docs/images/pdfcraft-palette.png" alt="The command palette searching for 'page'"></td>
<td width="50%"><img src="docs/images/pdfcraft-tools.png" alt="The home screen with recommended tools and the full tool catalogue"></td>
</tr>
<tr>
<td align="center"><sub>The command palette</sub></td>
<td align="center"><sub>The home screen and the All tools catalogue</sub></td>
</tr>
</table>

## Comments, forms and layers

<table>
<tr>
<td width="50%"><img src="docs/images/pdfcraft-forms.png" alt="An interactive form with text fields, checkboxes, radio buttons, a list and a signature field, and the Fields panel listing every field"></td>
<td width="50%"><img src="docs/images/pdfcraft-layers.png" alt="A review page with highlights, shapes, ink and a stamp under a DRAFT watermark, and the Layers panel"></td>
</tr>
</table>

- **Comments.** Notes, highlights and other text markup, shapes, ink, text boxes and stamps. Comments appear as threaded conversations you can reply to, restyle and resolve. Comment data can be exchanged as XFDF or FDF.
- **Forms.** Fill text fields, checkboxes, radio buttons, lists and combo boxes, drawn the way their author designed them. Author new forms, run form calculations and validation in a sandboxed JavaScript interpreter, clear a form, and import or export form data (XFDF, FDF, XML, CSV). Dynamic XFA forms are laid out as ordinary pages and fields.
- **Fill & Sign.** Type text and dates onto any page, and add a signature.
- **Layers.** Switch optional content on and off and the page re-renders instantly.
- **Attachments.** Open or save files embedded in a document.

## Organizing pages

**Organize pages** shows every page at once, like cards on a table. Select pages with a click, <kbd>⌘</kbd>-click or <kbd>⇧</kbd>-click, then rotate, delete, crop, move, insert blank pages or insert pages from another file.

<p align="center">
  <img src="docs/images/pdfcraft-organize.png" alt="The Organize pages grid with page thumbnails, three of them selected, and the page toolbar above" width="100%">
</p>

- **Combine files** merges any number of PDFs into one. Each file gets a bookmark, with its own bookmarks nested underneath.
- **Extract** copies the pages you choose into a new document.
- **Split** divides a document every *n* pages, or before the pages you choose.

Nothing quietly disappears along the way: links and named destinations are rewired to the copied pages, form fields stay interactive, layers keep their defaults and attachments come along.

Every change is one step in an undo history you can walk backwards and forwards, and the Edit menu names the step ("Undo Rotate pages").

<table>
<tr>
<td width="50%" valign="top"><img src="docs/images/pdfcraft-split.png" alt="The Split document dialog set to one page per file"><br><sub>Split document: one page per file</sub></td>
<td width="50%" valign="top"><img src="docs/images/pdfcraft-properties.png" alt="The Document Properties dialog with editable title, author, subject and keywords"><br><sub>Document Properties</sub></td>
</tr>
</table>

**Document Properties** lets you edit the title, author, subject and keywords, and shows the fonts the document uses (and whether each is embedded), its PDF version, page size, tags, fields, layers, attachments and full security settings.

## Security and signatures

- **Passwords.** The PDF standard security handler in full: every revision from 40-bit RC4 to AES-256, user and owner passwords (including Unicode passwords), crypt filters and attachment-only encryption. Restrictions set by a document's author are shown clearly and honoured, and edits to an encrypted document are saved encrypted.
- **Protect** a document with a password and choose what readers may do with it.
- **Redaction** removes text, images, vector graphics, annotations and form fields under the areas you mark, then verifies the result. `pdfcraft-cli audit` finds "faux redactions": black boxes drawn over text that can still be copied.
- **Sanitize** a document by removing hidden data such as metadata, scripts and attachments.
- **Digital signatures** (PAdES): sign with a PKCS #12 certificate and validate existing signatures.

## Scan and OCR

**Scan & OCR ▸ Recognize text** turns scanned pages into searchable text, for the current page, a range, or a whole folder of files. Optional clean-up runs first (auto-rotate, deskew, denoise, binarize), and an installed Tesseract can join the built-in engine.

<p align="center">
  <img src="docs/images/pdfcraft-ocr-verify.png" alt="The OCR Verify screen: a scanned note with each recognized word boxed in its confidence colour" width="100%">
  <br>
  <sub>The OCR Verify screen colours each word by confidence, so you can correct it before anything is applied.</sub>
</p>

The **OCR Verify** screen shows how confident the engine was about each word. Jump between suspect words with one key, correct them, add words to a personal dictionary or re-recognise a region, then accept the result as one undoable step.

## More tools

| Tool | What it does |
|---|---|
| **Create** | New PDFs from blank pages, images (PNG, JPEG) or plain text |
| **Export** | Save as HTML, Word (.docx), RTF or images |
| **Edit text and images** | Change existing text and images on the page |
| **Headers, footers and watermarks** | Add headers and footers, watermarks, backgrounds and Bates numbers |
| **Compare files** | Word-level differences between two documents, shown on the pages |
| **Measure** | Calibrated distance, perimeter and area measurements |
| **Optimize** | Downsample and recompress images and discard unneeded objects to make files smaller |
| **PDF/A** | Check PDF/A conformance and convert documents to PDF/A-2b or 3b |
| **Accessibility Checker** | Check a document against 32 accessibility rules and fix what it finds |
| **Print** | Fit or actual size, several pages per sheet, booklets and posters, with or without comments and forms |
| **3D** | Render PRC 3D models embedded in a document to images (automation tools only, not yet in the app) |

The interface is translated into several languages, chosen in **Preferences** (Auto follows your system language). See [docs/localization.md](docs/localization.md).

## Automation and agents

Every feature in the app can also be used without it, through one table of tools described by JSON Schemas.

### The command line

```sh
pdfcraft-cli info    form.pdf                                # structure as JSON
pdfcraft-cli text    paper.pdf --page 3                      # text in reading order
pdfcraft-cli render  paper.pdf --page 1 --dpi 150 --out page1.png
pdfcraft-cli edit    in.pdf --rotate 1,2:90 --delete 5 --title "Q3" --out out.pdf
pdfcraft-cli combine report.pdf appendix.pdf --out combined.pdf
pdfcraft-cli extract report.pdf --pages 1,3,5-8 --out highlights.pdf
pdfcraft-cli split   report.pdf --every 10 --out-dir parts/
pdfcraft-cli batch   scans/ --steps convert,ocr,optimize --out-dir out/
```

`pdfcraft-cli tools` lists every tool and its schema, and `pdfcraft-cli run` calls them one at a time or from a JSON script:

```sh
pdfcraft-cli run text_find doc=1 query=invoice
pdfcraft-cli run --script steps.json --root ./work --report
```

With `--root`, every file a script reads or writes stays inside that directory. Edits stay in memory and can be undone until they are saved.

### MCP server for AI agents

`pdfcraft-cli mcp` runs a [Model Context Protocol](https://modelcontextprotocol.io) server, so AI agents can open, read, comment on, fill in and reorganize PDFs. **It is opt-in:** PdfCraft never starts it by itself, and it opens no network port. It talks over stdin and stdout, and only while an agent runs it:

```json
{ "mcpServers": { "pdfcraft": { "command": "pdfcraft-cli", "args": ["mcp", "--root", "/path/to/your/pdfs"] } } }
```

`--compact` sends a short list of core tools plus a search tool for the rest, which saves the agent tokens. See [docs/mcp.md](docs/mcp.md).

### Driving the app

Start the app with `pdfcraft --control <file>` and `pdfcraft-cli ui` can inspect the interface, click, type, press keys and take screenshots. This is also off by default. It listens only on loopback, and every request must present a random token written to a file only you can read. Keep that file in a folder only you can write to.

## Getting started

### Install

Ready-made builds for macOS (universal, signed and notarized), Windows (x64, ARM64 and x86; MSI installer or portable zip), Linux (AppImage, Flatpak, `.deb`, `.rpm` and tarballs for x86_64 and ARM64), FreeBSD and the web are published on the [releases page of the upstream project](https://github.com/storytold/pdfcraft/releases). Each release lists a SHA-256 checksum for every file in `SHA256SUMS.txt`.

### Build from source

You need Rust 1.95 or later.

```sh
git clone https://github.com/SourishManiyar/freakreader
cd freakreader
cargo xtask models                               # fetch the OCR models (release builds include them)
cargo run --release -p pdfcraft -- some.pdf      # the desktop app
cargo run --release -p pdfcraft-cli -- --help    # the command-line tool
```

Japanese fonts come from [craft-fonts](https://github.com/storytold/craft-fonts), an optional build input that release builds include. Without it PdfCraft still builds and runs, but has no Japanese face:

```sh
git clone https://github.com/storytold/craft-fonts ../craft-fonts
CRAFT_FONTS_DIR=../craft-fonts cargo run --release -p pdfcraft -- some.pdf
```

The web build lives in `apps/pdfcraft-web` (`trunk build --release` in that directory). Logs, environment variables and other development notes are in [docs/development.md](docs/development.md).

## Project status

PdfCraft is **alpha** (version 0.21). Everyday work such as reading, searching, commenting, filling forms and organizing pages can be done end to end, and new features land every day. Known weak spots include editing existing text in some scripts, converting office documents to PDF, keeping layout when exporting to Word, and some professional workflows such as Preflight. Pages are currently drawn with the [`hayro`](https://github.com/LaurenzV/hayro) crate while PdfCraft's own renderer is built.

The summary is in [ROADMAP.md](ROADMAP.md), the ranked list of shortfalls in [docs/gaps.md](docs/gaps.md), and the milestones in [docs/roadmap.md](docs/roadmap.md).

## How it's built

PdfCraft is a Cargo workspace of focused crates, layered so the engine never depends on the interface:

| Layer | Crates |
|---|---|
| PDF objects and streams | `cos` (parsing, repair, incremental saving), `filters`, `crypt`, `content`, `model`, `geom` |
| Document features | `organize`, `annot`, `forms`, `js`, `xfa`, `xfdf`, `edit`, `redact`, `sign`, `ocr`, `optimize`, `preflight`, `a11y`, `compare`, `measure`, `create`, `export`, `print`, `prc` |
| Rendering and text | `render`, `fonts` |
| Engine | `engine`: documents, edits, undo, saving and the tool catalogue |
| Front ends | `ui-egui` (desktop and web), `automation` (CLI and MCP), and the apps in `apps/` |

The architecture is described in [docs/architecture.md](docs/architecture.md).

Every change passes formatting, Clippy with warnings as errors, the test suite, crate-layering rules, a WebAssembly build check and an asset-licence audit. Saved files are checked against independent implementations such as qpdf.

PdfCraft is a clean-room implementation. Its behaviour comes from the ISO 32000 specification, public documentation and black-box observation, never from anyone else's code. Every icon, font and image is openly licensed and listed in [ATTRIBUTION.md](ATTRIBUTION.md).

## Contributing

Read [AGENTS.md](AGENTS.md) first. It holds the rules for every contributor, human or AI: the asset policy, the clean-room rules and the "never crash" rules. Development setup is in [docs/development.md](docs/development.md).

## License

PdfCraft is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Required notices are in [NOTICE](NOTICE). Bundled fonts, icons, images and other assets keep their own open licences, listed in [ATTRIBUTION.md](ATTRIBUTION.md).

This repository is a fork of [storytold/pdfcraft](https://github.com/storytold/pdfcraft), created by the ArtCraft Team and the PdfCraft contributors. The ArtCraft name and logos in [`docs/brand/`](docs/brand/) are trademarks of the ArtCraft Team and are not covered by the licence above; see [`docs/brand/LICENSE-brand.txt`](docs/brand/LICENSE-brand.txt).
