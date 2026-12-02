# pdfcraft-create

Layer L4. Create a PDF (Acrobat's Create a PDF tool), execution plan M10.2:

- `blank(width, height, pages)`: an empty document;
- `from_images(&[(name, bytes)])`: one page per image, sized from the image's resolution
  (PNG `pHYs`, JPEG JFIF density; 72 dpi when absent). JPEG data is embedded as is
  (`/DCTDecode`, grey, RGB or Adobe-inverted CMYK); PNG is decoded and stored with Flate,
  with transparency as a soft mask. A picture of only pure black and white (a 1-bit PNG or TIFF,
  eight-bit grey, a two-colour palette, RGB without a profile) is stored at one bit per pixel, as
  CCITT Group 4 or Flate, whichever is smaller as stored (`pdfcraft_filters::encode_g4`). An ICC profile in the file (JPEG `APP2 ICC_PROFILE`, PNG
  `iCCP`) that matches the image's colour space is kept as an `/ICCBased` colour space with
  the device space as `/Alternate`; images with the same profile share one profile object.
  JPEG metadata scanning skips marker fill bytes and reads application segments after the
  frame header, stopping at the first scan or end marker. Broken or mismatched ICC profiles
  still fall back to the device colour space;
- `from_images_with_resolution(images, ImageResolution::Dpi(dpi))`: override the page
  resolution (1–1200 dpi), without resampling or recompressing image pixels. Use 72 dpi
  for one point per pixel, or `ImageResolution::Embedded` for the same behavior as
  `from_images`. The largest page side is still capped at 14,400 points;
- `from_text(text, …)`: plain text set in Helvetica, wrapped and paginated. Text Helvetica
  can't draw is set in the bundled Inter face instead (Latin, Greek and Cyrillic letters), with
  the same page, margins, wrapping and form feeds; text Inter can't draw either is refused,
  naming the line and the character, never set as `?`.
- `from_text_escaped(text, …)`: the same for reports PdfCraft generates from documents
  (comment summaries, compare reports): text Inter draws is set in it; otherwise the characters
  Helvetica can't draw are written as `[U+XXXX]` and the first line says so (`ESCAPED_NOTE`).

Every function returns a `pdfcraft_cos::Document`; the caller writes it.

Office documents (`office.rs`) are the exception: PdfCraft doesn't read Word, Excel, PowerPoint,
OpenDocument or RTF itself. `is_office(name, bytes)` recognises them (an `OFFICE_EXTENSIONS`
name and an OLE, ZIP or RTF signature; `source_kind` reports `SourceKind::Office`), and
`office_to_pdf(name, bytes)` returns PDF bytes made by an installed LibreOffice, run headless as
a separate process: a private temporary folder (owner-only on Unix; the document is always
`document.<ext>` there, never its own name), a fresh profile with macros disabled, untrusted
links blocked and Writer and Calc set never to update linked content (sections, files, external
data) on load, no console window on Windows, and a stop after `TIMEOUT` (120 s) or as soon as the
output grows past 512 MB (the whole process tree is stopped, not only `soffice`). LibreOffice is
found through `PDFCRAFT_SOFFICE`, the `PATH`, then the usual install folders (`libreoffice()`).
A snap-installed LibreOffice is not among those folders: its private `/tmp` cannot see the work
folder. Where `/snap/bin` is on the `PATH` it can still be found there, so point
`PDFCRAFT_SOFFICE` at a non-snap install if conversions fail. It takes seconds, so callers keep it
off the frame thread. On the web it returns an error.

The profile settings are LibreOffice's own to honour, and they don't cover everything: Impress
has no setting for linked content, and a picture linked from a web address is fetched by Impress
and Calc whatever the profile says (LibreOffice 24.2.7, Linux, 2026-11-11: a presentation and a
spreadsheet with such a picture each connected to a local listener; the Writer setting stopped
the text document). So LibreOffice is started with no network where the system has a tool for it
(`Sandbox`, #6953):

- **Linux:** a network namespace of its own, through bubblewrap (`bwrap --unshare-net`) or, without
  it, util-linux's `unshare --user --net`. Nothing is reachable from inside, this machine's own
  services included.
- **macOS:** `sandbox-exec` with a profile that denies the network. Written from Apple's
  documentation of the tool and not yet run on a Mac.
- **Windows, FreeBSD:** no such tool; see below.

Which one works is found out once per LibreOffice, by converting a small document of PdfCraft's
own inside each (a few seconds on the first conversion): user namespaces can be turned off, and
a tool can start and LibreOffice still fail inside it. `libreoffice_sandbox()` names the tool in
use. Where none works, the conversion still runs, under the profile alone: that is logged (a
`log` warning, without the document's name), and `office_unsandboxed()` tells callers, so the
user is told too (a notice in the app, `warnings` in the automation results; #6953).

On every system the profile also sends web requests to a proxy that isn't there (127.0.0.1:9), so
a linked picture on another machine isn't fetched even without a sandbox. LibreOffice doesn't use
a proxy for this machine's own addresses, and other kinds of link (a file share) don't go through
it, so on Windows and FreeBSD, and on a Linux without user namespaces, a document can still reach
local services and shares.

`IMAGE_EXTENSIONS`, `TEXT_EXTENSIONS` and `OFFICE_EXTENSIONS` are what the app's file pickers
offer, so detection and pickers agree.

Image export and Save Image As apply each lossless image's Decode pair before converting its color components.
JBIG2 images and masks are decoded through `pdfcraft_cos::ImageBudget` (`pdfcraft_filters::decode_jbig2_within`), behind
other filters too, with the `/JBIG2Globals` of their own `/DecodeParms` entry, as `JBIG2Decode` gives them: black as 0. An image
whose JBIG2 page isn't its size (PdfCraft's renderer draws the whole page into the image; the page is refused before it is decoded),
or whose globals can't be read or decode to more than 32 MiB (they are decoded before the page's size is known, so they have a
limit of their own), is skipped, and such a mask is left out and the image exported opaque, as JPX and CCITT masks are.
Past what one export may decode, which its images share, filters, decoders and pixels alike (`ImageBudget`; a JPEG when it has to be
decoded, as a mask, to apply one, or to undo a CMYK file's inversion, and not when it is written as it is), an image is skipped, and so is one whose mask is past it, which would otherwise come out showing what the mask hides. An export also stops at 2 GiB of files held, or twice the document if that
is more, since they stay in memory until it ends.
Indexed Decode values select palette entries after rounding and clipping. Color-key masks compare the original samples.
Missing, null or malformed Decode arrays keep the default mapping.
Soft-mask Decode intervals map samples to opacity before the mask is resized, including reversed ranges and indirect entries.
The existing 16-bit path still uses each sample's high byte.
JPEG image Decode handling remains limited.
ICC transforms and calibrated color conversion remain outside this export path.
CCITT fax images (Group 3 and 4) are decoded for export through `pdfcraft_cos::Document::decoded_image` with their
`/DecodeParms` (`/Columns` has to be the image's width; up to `/Height` rows, whatever `/Rows` says), behind other filters such as
`ASCII85Decode` too. Byte-aligned Group 3 rows are read by their end-of-line codes, whether the fill starts each code on a byte or
ends it on one, when the data starts with one (T.4 sends one before the first row), and on bytes otherwise, whatever `/EndOfLine`
says; data that comes up short is reported. Data with codes but none before the first row is read on bytes, and is reported or,
at `/K 0`, may come out wrong. JPEG 2000 images are still reported, not exported.
