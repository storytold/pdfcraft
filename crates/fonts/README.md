# pdfcraft-fonts

Layer L2. Font helpers for the appearance streams PdfCraft generates (comments, form fields).

Today it holds what generated appearances need without a font program:

- `helvetica_width`: the **exact** standard-14 advance widths, via `Std14::Helvetica`. It was an
  estimate by character class until the generated tables landed; those tables are Adobe-authored
  non-visual technical data, the item clean-room.md permits, carried in `std14_metrics.rs` with
  `adobe_data = true` in `ATTRIBUTION.toml`. **No font program or typeface from any vendor is
  bundled** — widths and encodings only. Reach for `Std14` directly for any other face.
- `wrap`: greedy line breaking with that measure (paragraphs on newlines, long words split).
- `win_ansi`: Unicode → WinAnsiEncoding bytes (`?` for characters it can't represent), and
  `literal` to write bytes as a PDF literal string. Nothing writes that `?` silently. Callers
  check `first_undrawable` (or `UnicodeCMap::first_unencodable`, for a character beyond U+FFFF in
  UCS-2), then either refuse with `undrawable_message` (one wording that names the character and
  what can be written instead) where the `?` would be permanent page content, or, for a form
  value or a comment's text, which is stored as typed, draw the `?` and mark the annotation with
  `set_undrawn_mark` (`UNDRAWN_MARK`, read back by `undrawn_mark`) so the edit is reported and
  flattening refuses. `script_missing` names what the typed-signature script font and its Inter fallback both lack.

It also holds the fonts of the optional [craft-fonts](https://github.com/storytold/craft-fonts)
build input. `build.rs` embeds them as `CRAFT_FONTS` when the build sets
`CRAFT_FONTS_DIR=<checkout>` (and fails if it can't while `CRAFT_FONTS_REQUIRED=1`, as releases
set). Without that variable `CRAFT_FONTS` is empty and everything below copes:

- `ui_japanese_fonts`: the `Jpan` faces for the interface, BIZ UDPGothic first.
- `ui_chinese_fonts`: the `Hans` faces for the interface, in manifest order (without one,
  Chinese characters the Japanese faces lack show the replacement glyph).
- `ui_cjk_fonts(prefer_hans)`: both in fallback order for the UI language (Chinese group first
  in Chinese mode, so one line never mixes faces with different vertical metrics).
- `ui_arabic_fonts`: the `Arab` faces for Arabic-script interface text (file names, document
  titles), in manifest order.
- `ui_telugu_fonts`: the `Telu` faces for Telugu interface text (the Telugu catalog, file names,
  document titles), in manifest order.
- `ui_hebrew_fonts` / `document_hebrew_font(bold)`: the `Hebr` faces (Noto Sans Hebrew) for
  Hebrew interface text, and the face whose outlines become the Type 3 fallback for Hebrew text
  written by Edit text (Bold when asked for and present, else Regular). `None` without a
  craft-fonts input that has one; the editor then reports a clear error.
- `shape_hebrew` / `hebrew_has`: the Regular `Hebr` face shaped with harfrust for Hebrew Add
  Text content, one cluster per letter with its points and cantillation marks (positioned by the
  face), drawn by the same Type 3 writer as Arabic and Thai. `GlyphError::NoFont` without the face.
- `document_japanese_font` / `japanese_glyph`: the face (Shippori Mincho, then BIZ UDMincho) whose
  outlines become the Type 3 fallback font for Japanese text written into PDFs. Without it,
  `japanese_glyph` returns `GlyphError::NoFont` and the editor reports a clear error.
- `document_japanese_font_for_style` / `japanese_glyph_from`: select and draw a real Japanese
  fallback face for edited text. Sans sources prefer BIZ UDPGothic Regular/Bold; serif sources
  keep Mincho. Type 3 paths and advances both come from that selected face. Missing weights
  fall back to a real Regular face, never synthetic bold; no italic face is supplied. The
  default `document_japanese_font` / `japanese_glyph` APIs still use regular document Mincho.
- `document_arabic_font` / `shape_arabic` / `arabic_glyph`: the first `Arab` face, shaped with
  harfrust (joining forms, ligatures, mark positions) into clusters for Arabic text written into
  PDFs; the editor draws each cluster as one Type 3 glyph with a ToUnicode entry and per-line ActualText for logical copy/search order. Without the face
  they return `GlyphError::NoFont` and the editor reports a clear error.
- `document_japanese_fonts_for_style`: every `Jpan` face in that order of preference, so the
  editor can use the first one that has all of the replacement's glyphs (the faces differ in
  coverage, e.g. of Cyrillic).
- `ui_thai_fonts` / `document_thai_font` / `shape_thai`: the `Thai` faces for the interface
  and shaped Thai content. Harfrust positions stacked vowel/tone marks and decomposes
  Sara Am; cluster ToUnicode entries preserve the original text. The shared Type 3 writer
  (`shaped_text`) embeds outlines, so reopening does not depend on installed fonts: Add text,
  text boxes, Fill & Sign text, form fields, headers, footers and watermarks all write with it
  (`shaped_text::appearance_lines` for appearances, whose glyph streams `store_streams` moves into
  the document). `wrap_with` never breaks a line before a Thai mark.
- `craft_glyph(face, ch)` and `face_has(bytes, ch)`: bounded outlines and glyph coverage for any bundled face.
- `SHIPPORI_MINCHO`: Shippori Mincho's bytes, or `None`.
- `TextPlan::for_words`: how the OCR output writes text beyond WinAnsi — per word the first
  face (document face first) whose glyphs cover it, planned once per page into Type 3 fonts
  (codes, advances, `?` stand-ins) that `pdfcraft-edit` registers and the `pdfcraft-ocr` layers
  draw with; characters no face has are counted (`missing`) so the output reports them.

Generated Japanese Type 3 fonts record the fallback face's family and style in an indirect
`FontDescriptor`. `pdf::Metrics::base_font` uses its `FontName` when the Type 3 dictionary has
no `BaseFont`, so text inspection and edit-tool results identify the fallback after save/reopen.
The descriptor does not change glyph programs or replace the Type 3 `FontBBox` metrics when
`Ascent`/`Descent` are omitted (PDF Reference 1.7, tables 5.9 and 5.19). The small web input has
only Gothic Regular, so it cannot preserve bold. No new font assets or changes to that input are
needed.

wasm32 builds embed only BIZ UDPGothic Regular and any `Arab`, `Telu`, `Hebr`, `Thai`, `Deva` or `Geor` face, to keep the web build small: the web build
currently has no Chinese face, so Chinese there still shows the replacement glyph.
Font files are never
committed here (docs/development.md "Fonts and attribution").

The full font subsystem (parsing, shaping, subsetting and embedding) arrives with M2.2/M7.


Document font inputs use `embedding`: bounded static TrueType/OpenType-CFF validation,
exact program preservation, Unicode/CID/GID mapping and full-face subset completion.
`shaping` uses the same program with harfrust and UAX #9; source UI fallback fonts are
never exported. See [existing-text editing](../../docs/editing-existing-text.md).

`pdf::embedded_sfnt_within` reconstructs a missing Unicode cmap for Identity-H TrueType
subsets from the PDF's ToUnicode and CID-to-glyph maps, and completes a THSarabunPSK subset's
Latin-only one with them. Only the in-memory editor copy changes;
the PDF's font program stays intact. `pdf::LegacyThaiFont` shapes verified THSarabunPSK
positional glyphs into their original PDF codes, retaining the source face and weight. Missing
contextual glyphs are refused. `pdf::recovered_thai_map` recognizes narrowly fingerprinted
damaged exporter maps; callers must record repairs and apply them to page-owned font copies.

## Dhivehi text on desktop

Install Faruma or another trusted Unicode Thaana font and restart PdfCraft. Type with a Dhivehi keyboard in an
ordinary text field, use Fill & Sign → Text at the right edge of a blank on a scanned page,
or use Add Text with right alignment. The first strong letter determines reading direction.
Numbers keep their order. A field with a separate cell for each character cannot keep a
letter and its vowel mark together. Use Fill & Sign on that part of the page.

PdfCraft prefers Faruma, then Noto Sans Thaana, MV Boli or another installed font with
Thaana letters and vowel marks. To choose a specific local TTF or OTF, set
`PDFCRAFT_THAANA_FONT` to its absolute path before starting PdfCraft. The older
`PDFCRAFT_FARUMA` override still requires a Faruma file. An invalid explicit selection
stops automatic discovery. `PDFCRAFT_SYSTEM_FONTS=0` disables both discovery and overrides.
PdfCraft checks coverage and outline permissions before use. A PDF cannot supply a font
path. No font is downloaded.

The saved appearance draws the shaped letters as page paths. The font file stays on the
computer. The field value or annotation contents retain the original Unicode string.
Viewers that regenerate field appearances may use another font. Search and selection of
outlined text depend on the viewer's support for `/ActualText`.
