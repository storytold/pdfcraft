# pdfcraft-optimize

Layer L4: the PDF Optimizer (execution plan M11.1; Acrobat's Reduce File Size and Optimize PDF ▸
Advanced optimization).

```rust
let report = optimize(&mut doc, &Settings::default())?;   // Reduce File Size's choices
let report = optimize(&mut doc, &Preset::Mobile.settings())?; // smaller, for screens
let report = optimize(&mut doc, &Preset::Presentation.settings())?; // slide decks
// Or with progress: called before each slide, each image and the clean-up; `false` cancels.
let report = optimize_with_progress(&mut doc, &settings, &mut |stage| keep_going)?;
```

- **Presets:** Standard (Reduce File Size's choices: images above 225 ppi to 150 ppi, JPEG
  medium), Mobile (above 144 ppi to 96 ppi, JPEG high) and Presentation (flatten tiled slides,
  no image longer than 1920 px, JPEG 2000 and palette images decoded, JPEG medium), as in
  Acrobat's Settings menu; the Presentation preset is PdfCraft's own. In Standard and Mobile,
  black-and-white images are averaged down to 300 ppi above 450 ppi, and stored as CCITT
  Group 4 whenever that is smaller.
- **Flatten tiled slides** (`flatten`, off unless the Presentation preset is chosen): a page that
  draws many small clipped image tiles — a slide exported from InDesign, Illustrator, Canva or
  Keynote, whose transparency was flattened into a tile grid — becomes one picture. The page is
  rendered without its text at `max_dimension` pixels into a JPEG, its text objects are drawn over
  it again (still text: searchable, selectable, sharp at any zoom), and the tiles are detached.
  Page `/XObject`s that Type 3 glyph procedures draw are kept, as is every other page resource.
  Shared tiles are checked at a fixed point after rendering so a failed or non-shrinking sibling
  page never causes another page sharing its tiles to bloat the file. Left as it is: rotated and
  `/UserUnit` pages, pages with drawn annotations (other than links and popups), pages whose form
  XObjects hold text, unreadable or unbalanced content, encrypted documents, and pages where the
  picture would not be smaller. Known limits: text is drawn last, and a clip that clipping text
  (`Tr` 4–7) put on later text is not repeated in the overlay.
- **Merge image fragments** (`fragments`, on by default): some PDF printers draw a page picture
  as thousands of images one pixel row high. Runs of upright 8-bit grey or RGB images in one
  colour space, sharing their left and right edges and stacked edge to edge (at least four,
  drawn with nothing else between them), become one lossless image at their finest resolution,
  which the image settings then resample; the strips are dropped by Clean Up. A real page
  printed this way went from 4.3 MB to 231 KB (Standard) and 161 KB (Mobile). Not merged yet:
  side-by-side tiles, rotated strips, masks. Content arrays use the shared space boundary
  policy, so trailing comments, split operands and graphics state keep their meaning after merging.
  A page whose content doesn't decode, or is damaged partway, is left as it is: written again from
  what decoded, it would lose the rest.
- **Images:** the effective resolution of each image is measured where pages draw it (the CTM
  through form XObjects, up to 12 deep; the smallest over all uses).
  Page-local `/UserUnit` scaling is included, so large-format pages are measured in physical inches.
  `max_image_dimension` caps an image's longer side in pixels whatever size the page draws it at
  (for colour, grey and monochrome images alike), which is how a slide defined as 3840 points
  stops carrying 8K pictures that measure 144 ppi.
  If a use can't be
  measured (forms nested deeper or drawn too many times, or content that doesn't decode or is
  damaged partway, which may draw an image larger past the damage), no image is resampled. Colour and grayscale images above a
  threshold are resampled with a bicubic (Catmull-Rom) filter to a target resolution and
  stored as JPEG (Acrobat's quality steps) or ZIP; soft masks are resampled with their image. A
  stencil `/Mask` has its own resolution, so the picture changes under it and it keeps its size and
  its bits (stored again as a picture's mask, below).
  An image is replaced only if the result is smaller. With `extended_formats` on (the Presentation
  preset), JPEG 2000 (`/JPXDecode`, decoded through `craft-image-codecs` with pre-allocation
  limits and `ImageBudget` accounting) and palette (`/Indexed`, palette bounded to 4 KiB and
  decoded to its base colour space) images are optimized too. Images over 80 million pixels are left alone
  by the image steps, here and below, whatever their settings (memory), except that the monochrome
  step below takes an image already of one bit a pixel, a mask included, while its rows hold no more
  bytes than 80 million pixels of eight bits (each row starts on a new byte: a byte for each 8
  samples and one for any left over): up to 640 million pixels when it is wide, and a strip one
  sample wide no taller than one of eight bits. Clean Up may still Flate an unfiltered or LZW one.
  Left alone by these colour and grey
  settings: CMYK and other colour spaces, image masks, colour-key masks, decode arrays, more than 8 bits,
  JBIG2 and CCITT (black-and-white images, CCITT and JBIG2 among them, are below). A JPEG is read with
  its colour transform (an Adobe marker's, else `/ColorTransform`, ISO 32000-2 §7.4.8), so one
  stored untransformed keeps its colours; one whose marker and `/ColorTransform` disagree is left
  alone, since readers differ on which wins. Samples are read with `/DecodeParms` given by
  reference too, the numbers inside included (`Document::with_direct_parms`), here and below:
  without them a predictor's tag bytes would shift every row of an image written back.
- **Target file size** (`target`): with `Settings::target_bytes` set, `optimize_to_target` checks
  compatibility and runs all rung-independent clean-ups once, runs the caller's base settings
  first, and if the copy is still above the budget bisects a strictly component-wise monotonic
  18-rung ladder of `(max_dimension, max_ppi, quality)` (at most 5 extra trials, reusing cached
  slide renders across trials and keeping lossless Flate/Retain images lossless). Returns the
  sharpest rung that fits, or the smallest result tried when none does.
- **Monochrome images** (`Settings::mono`, `MonoSettings::REDUCE` by default: to 300 ppi above
  450 ppi, CCITT Group 4). Black-and-white images are a 1-bit image with one colour component
  (grey, indexed, a separation) or an image mask, stored with no filter, with general-purpose ones
  or with CCITT fax or JBIG2 after any of those (decoded by `Document::decoded_image_within`, no further
  than its rows can need; byte-aligned Group 3 with end-of-line codes but none before the first
  row, not as T.4 sends them, is read as PdfCraft draws it, which at `/K 0` may be other rows than
  were coded, and an image stored again keeps them). Packed to one bit first, unless a colour-key `/Mask` is in the image's
  own values: eight-bit grey of only 0 and 255; eight-bit `DeviceRGB` of only black and white,
  which becomes `DeviceGray` (not calibrated RGB or RGB with a profile, nor one drawn or listed
  where `/DefaultGray` or `/DefaultRGB` is in force, which would then draw it otherwise, nor one
  referred to from anywhere but the page and form resources the optimizer reads, where they may
  be: an annotation's appearance or a pattern drawing it, directly or through resources or a form
  it shares with a page, or another image's `/Alternates`; nor one whose soft mask has a
  `/Matte`); and an indexed image of 2, 4 or 8 bits that uses only palette entries
  0 and 1, which keeps its palette, whatever its two colours. A decode array stays when it means
  the same at one bit (grey's, or RGB's if the same for each component, as grey's), and an indexed
  image's default one goes, as the default at one bit; otherwise the image is left alone. The grey
  or colour settings take a packed image instead when they make it smaller still, its soft mask
  counted (resampled with it there, kept as it is here), as they can a dithered scan by
  downsampling it to JPEG.
  - **Downsampling:** one whose effective resolution is above `above_ppi` is averaged down to
    `target_ppi`: each new pixel takes the sample covering more of its area, and the dark one on a
    tie, so a dark line half a new pixel wide stays: black in grey, the painted part of an image
    mask (a 0, or a 1 with an inverting decode array), and the darker of an indexed image's two
    palette entries. Only images whose dark sample is known so are averaged: `DeviceGray` (grey and
    RGB packed to one bit among them), image masks, and indexed images over `DeviceGray` or
    `DeviceRGB`, whose palette is read (Rec. 601 luma for RGB; a table of at most 4 KiB), with no
    decode array or one of two different numbers, and not drawn or listed where `/DefaultGray` or
    `/DefaultRGB` is or may be in force (an indexed image referred to from beyond the page and form
    resources read, as an annotation's appearance, may be). Not one with a colour key, which can
    hide the dark sample a tie would go to. Not a separation or a DeviceN, whose tint transform isn't read, calibrated or ICC
    grey, or an indexed image over another base or whose two entries look alike. Not one with a soft mask, whose own size would have to
    follow; not a halftone or a dither, most of whose new pixels would cover both black and white,
    so that taking the sample covering more would turn its tones solid (a 50% screen black, a 25%
    one white), nor one with a square of four new pixels that each would, as a small screened
    picture on a white page has: ragged scanned text has such squares along its strokes too, and
    is then left at its resolution. And not one wider than a fax row
    (`pdfcraft_filters::MAX_CCITT_COLUMNS`), as the averaging keeps a counter for each column. On a
    600 ppi page of text that is averaged, Group 4 at 300 ppi is about half the size.
  - **Compression:** CCITT Group 4 (`pdfcraft_filters::encode_g4`), or 1-bit Flate when that is
    smaller, which only a resampled image or one packed from more bits may be: a 1-bit image that
    is only stored again becomes Group 4 or stays. Group 4 alone is only decoded to be resampled, and so is JBIG2 alone when Group 4 is asked for;
    Group 3, or Group 4 inside another filter such as `ASCII85Decode`, is stored again as Group 4
    alone when that is smaller. Damaged Group 3 with end-of-line codes is stored as the decoder
    recovers it, a bad row picked up again at the next code, as it reports no damage there; without
    them, damage stops the decoding and the image is left alone. JBIG2 inside another filter, or
    alone when JBIG2 is asked for, is stored again as the compression asks when that is smaller (as JBIG2 symbols where
    its own coding is a generic region, say); a symbol-coded scan, averaged, loses its exact
    repeats and often comes out larger, and then stays as it is. A JBIG2 image stored again refers to no
    `/JBIG2Globals` of its own. With JBIG2 asked for, the images stored as JBIG2, up to 16 at a
    time, then share one symbol dictionary in a new `/JBIG2Globals` stream, holding the marks found
    in more than one of them: those that come out smaller that way, when together they save more
    than it takes. Only images that redaction can store again without it share one: image masks
    and DeviceGray images named directly, of at most 64 Mi pixels (redaction's limit,
    `pdfcraft_cos::MAX_REDACTED_IMAGE_PIXELS`); others are coded alone.
    Redacting one of them stores the others of its group again without it, so the group keeps that
    to 15 images, and each image's decode reads the dictionary of 16 at most. A
    JBIG2 image whose page isn't its size (PdfCraft's
    renderer draws the whole page into the image) is left alone. With Retain, a resampled image
    keeps its kind of compression (CCITT, JBIG2, or Flate) and nothing else changes; an image of
    more bits is then left to the grey or colour settings. Every change is kept only when it is
    smaller as stored.
  - Apart from the downsampling it is lossless: the samples keep their meaning, so the colour
    space, decode array and `/Mask` stay, but for packed RGB, which becomes grey with one decode
    pair. Group 4 wins on scans, whose ragged edges defeat Flate; on clean computer-drawn 1-bit
    art Flate can be smaller.
  - **A picture's masks:** after the pictures, each picture's stencil `/Mask` and one-bit
    `/SMask` (a picture's own images, which the pages don't draw by name), once however many
    pictures name it, is stored again as the compression asks when that is smaller, at its size:
    its bits stay as they are, so it masks as it did. A stencil the pages also draw by name is one
    of the images above; a soft mask they draw is still stored as a mask. It isn't resampled, as its resolution isn't measured (the walk measures the
    picture's), and it shares no JBIG2 dictionary, as only images named directly do. A soft mask of
    more bits stays as it is, to be resampled with its picture, which wants it at eight. The report
    counts masks as images.
  - Not yet: inline images, a picture's mask resampled, or packed to one bit from more, Group 4
    for rows wider than 32,767 samples, and JBIG2 past 65,535 samples on a side or 2^28 in all,
    where the decoder stops: with JBIG2 chosen, a one-bit image larger than that stays unless
    it is averaged.

  - Lossless JBIG2 uses bounded generic-region encoding or exact-copy symbol dictionaries when
    smaller, a dictionary shared by up to 16 images when that is smaller still. No lossy symbol substitution is used. Export, redaction and this step read JBIG2
    images, with bounded shared globals. All of a run's images share one allowance of decoding
    (`pdfcraft_cos::ImageBudget`), filters, decoders and pixels alike, JPEG samples and merged
    pictures too: about
    1,000 scanned pages' worth, plus more for each byte of the file, enough to decode a stream
    about 8 times at Flate's best. Images past it stay as they are, and `Report::images_refused`
    counts those the image step read. Streams it only stores with Flate (below) aren't counted.
- **Threads**: pictures are worked out on up to half the machine's processors (at most 8, one on
  the web), and as many as 1 GiB holds of the largest picture. Those threads go at low priority
  where the system allows it, so other programs go first; pictures done on the calling thread keep
  its priority. The document only changes in order on one thread, and what a picture costs is paid
  in that order, so the file written, and the pictures the run's decoding allowance refuses, are
  the same with any number.
- **Discard objects:** thumbnails, alternate images, document tags, print settings, and form
  submission, import and reset actions (`/SubmitForm`, `/ImportData`, `/ResetForm`, off by
  default). The fields, links, bookmarks and pages that ran a removed action keep their other
  actions, and the actions chained after it through `/Next` still run in order.
- **Clean up:** Flate for streams with no filter; for streams with an outer ASCII85 or ASCIIHex
  layer, that layer is removed when the result is smaller (the inner filters keep their encoded
  bytes; streams with `/DecodeParms`, images and object streams keep their ASCII layer. LZW-compressed
  streams, content and images alike, are decoded and stored with Flate instead (Acrobat's "In
  streams that use LZW encoding, use Flate instead"), from the run's allowance, past which they
  stay LZW: a predictor carries over to Flate without
  `EarlyChange`, filters applied before the LZW one go with it and those after it keep their
  bytes. A stream whose LZW data doesn't decode cleanly is left as it is. Not yet: inline images.
- **Discard external cross-references** (off by default): `GoToR`, `GoToE`, `Launch` and
  `ImportData` actions, and `Thread` actions with an `/F`, are taken out of link annotations and
  bookmarks, and the actions chained after one through `/Next` take its place. Other annotations,
  such as form fields, keep their actions. A link left with no action and no `/Dest` is removed
  from its page, and its object, when something else refers to it, keeps the link without the
  action; a bookmark keeps its title and children. Links within the document and web links
  (`URI`) stay. An outline of more than 100,000 bookmarks stops the optimization with an error.

Apart from optimizing, `tile_large_images` redraws large pictures for Windows printing (#5131).
Windows' PDF renderer draws an image of more than 2²² pixels from a copy shrunk to that size, so
in the copy of a print that goes to the spooler (`pdfcraft_engine::spooler::spooler_copy`) each
such image becomes a form XObject of the same object number drawing tiles, one every 2000 pixels.
Each overlaps the next by a pixel, against seams on drivers that soften image edges, so a tile has
at most 2001 pixels a side; except for an image with a soft mask, whose see-through pixels would
be blended twice there. A soft or stencil
mask of the image's size is cut the same way. JPEG 2000, JPEGs that aren't grey or RGB, masks of
another size and images over 80 million pixels are left whole.

The engine runs Remove Hidden Information (`pdfcraft-redact`) for the user-data categories,
then this, then merges identical objects and writes a full, compressed save
(`pdfcraft_engine::optimizer::OptimizeJob`, which the UI runs on a worker thread with a
progress bar). JPEG decoding comes from `craft-jpeg`, JPEG encoding and JPEG 2000 decoding from
`craft-image-codecs`, resampling from the `image` crate, and slide flattening renders pages
through `pdfcraft-render`.

Discard embedded search index (`discard_search_index`, off by default) removes the entries of
the catalog's `/PieceInfo` whose application name contains "index" in any letter case, such as
`IBM-ODIndexes`, and removes `/PieceInfo` when no other entry is left. An indirect `/PieceInfo`
is copied into the catalog without those entries, and the original object is not changed. The
full save leaves out the objects that only the removed entries refer to. Pages keep their own
`/PieceInfo`.

## Target PDF version: partial compatibility

The target selects the header version, clears the catalog `/Version`, controls object
streams (disabled for PDF 1.4), and checks encryption requirements. It does **not**
detect or convert content newer than the target: optional content, JPEG 2000 images,
16-bit images, OpenType fonts and PDF 2.0 features can remain. A PDF 1.4 header
therefore does not guarantee compatibility with PDF 1.4 readers or validators.
`optimize.compatibility-level` remains partial until content compatibility is checked.
