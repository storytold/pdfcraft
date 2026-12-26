# pdfcraft-ocr

Layer L4 (may use `fonts` for the text layers' metrics): Scan & OCR — recognising the words in
a page raster and turning them back into page content (execution plan M10).

```rust
// The caller renders a page to pixels and hands them over:
let image = OcrImage::new(w, h, rgba)?;                  // validated by construction
let lines = recognizer.recognize(&image, &options)?;     // Vec<Line>: words in reading order
let placed: Vec<PlacedWord> = …;                         // PlacedWord::place maps boxes to user space
// The editable output draws real glyphs: plan the words, register the display faces into the
// plan (`pdfcraft_edit::add_type3_fonts`), then generate the layer. An unregistered plan falls
// back to WinAnsi, and characters no registered face has become '?'.
let plan = TextPlan::for_words(placed.iter().map(|w| w.text.as_str()));
add_type3_fonts(&mut doc, page, &mut plan)?;             // names the plan's fonts on the page
let layer = visible_text_layer(&placed, &plan);          // visible text: the editable output
// The searchable layer needs no display fonts: the engine's own layer (engine::ocr::layer)
// keeps every Unicode character with empty Type3 programs and a ToUnicode map beyond WinAnsi.
```

- **Engines behind one trait.** A [`Recognizer`] reports its `id`, whether it is `available`,
  the languages it reads, and reads `Vec<Line>` from an image. Two exist: the pure-Rust
  `OcrsRecognizer` (the `ocrs` crate, MIT/Apache-2.0, with its pre-trained models,
  CC-BY-SA-4.0, fetched by `cargo xtask models`; found via `$PDFCRAFT_MODELS` or `models/`
  beside the executable — see ATTRIBUTION.toml), and — off the web build —
  `tesseract::TesseractCli`, which drives an installed `tesseract` binary as an external
  process: never linked, bundled or downloaded. Implementations are shared across threads
  (`Send + Sync`); nothing spawns on wasm32.
- **The tesseract process is fenced in.** The program comes from a user-configured location or
  the PATH, never from document data (the engine validates a configured path as an absolute
  path to an existing executable file before it is used). The language code is allow-listed
  (`tesseract::language_code`, 12 codes) before anything reaches a process; the page image
  goes to a private temp file (a fresh 0700 directory holding a 0600 file on Unix) that is
  deleted afterwards; the run has a 120 s timeout, a 64 MiB output cap and a 50 000-word
  reading cap (an incomplete reading is rejected rather than applied); every failure comes back through `OcrError` with its cause named. A configured
  location that is invalid fails closed (it is never replaced by the PATH search). Availability
  is probed with `--list-langs` (its list is read from stdout, or from stderr where older
  versions print it); a failed probe is remembered for 30 s, so an install that appears later
  is found without a restart. Known limit: at the timeout or the output cap only the direct
  child is killed; a wrapper script's own children may outlive it.
- **Confidence drives review.** One classifier (`band_for`) puts a word in the High
  (≥ 90), Medium (70–89) or Low (< 70) band — the review overlay's colours, the legend and the
  counts; the batch flag rule (`low_confidence`, default threshold 60) is deliberately a
  separate threshold. The `ocrs` models report no confidence (its words carry `None`);
  a reading whose confidence is unknown is treated as unknown, never as good.
- **Two engines can be merged (ROVER).** Strategies: `PrimaryOnly` (the default), and two
  ensembles — `ConfidenceWeighted` (the secondary engine joins when the primary's mean
  confidence is under 70 or unknown; an empty primary keeps the fast path) and `RoverVote`
  (both engines always run). The merge lets every primary word adopt the best-overlapping
  unused secondary word at IoU ≥ 0.5; the higher confidence wins text, box and confidence (a
  tie keeps the primary; against a primary word of unknown confidence — ocrs — the secondary
  wins only at 70 or more, `UNKNOWN_CONFIDENCE_BAR`), the survivor is named `"ROVER"`, and
  unclaimed secondary words are
  appended under their engine's name. A merge is capped at 100 M word-pair comparisons (over
  it, the primary reading stands alone), and a failing partner degrades to the primary with a
  recorded note — a page is never skipped because a partner could not read it.
- **Checkbox squares are erased before the ocrs engine reads the words** (Tesseract, the secondary
  engine, is sent the page as it is). A form's hollow square beside a
  label was boxed as a word, or with the label a millimetre away, and read as letters (`[`,
  `[]`, `I`, `O`, `X`, `ITerrasse`, `[XExploitation`). Once the detector has found the words, a
  closed outline of four straight strokes 0.85 to 2 median word heights on a side, square to
  within a fifth, no thicker than a quarter of a word height, with paper beyond each stroke, a
  quarter of a word height of paper on each side (a bold capital shaped like a box has its
  neighbours at letter spacing) and mostly paper inside (`squares`) takes the paper grey inside it, together with the cross or
  tick drawn to its frame, and the words are read again from that copy in the boxes found, each
  box that held a square shrunk to the ink left in it along the word's own axes, so a turned
  word keeps its length; a box that held a square and nothing else stays among the boxes while
  the lines are grouped, so the labels either side of it do not chain into one line across the
  page, and leaves them before the words are read. Ink in the square that does not touch the frame, corner to corner
  included, stays and is read on its own when it stands upright (half or more of it in vertical
  or horizontal runs), since a letter boxed as a drawing's datum symbol is the same shape; a
  tick or a typed X that stops short of the frame is a mark and goes with it. A square whose
  frame is touched by a digit or a letter is no checkbox and is left whole, frame and all: a
  drawing's support number or revision index sits in a frame drawn through the glyph's
  extremes, and the glyph is told from a cross or a tick drawn to the frame by meeting a side in
  its middle half, staying inside the frame and running upright, where a cross meets the
  corners on diagonals (half or more of its pixels in diagonal runs) and a tick runs out of the
  square or on a diagonal; a boxed X, and letters made mostly of diagonals, still go with the
  frame. The paper wanted beside a checkbox is counted from its sides, not from the ends of its
  top stroke, which a cross's arms stretch at the corners and a faint corner leaves short; a
  bottom stroke a pixel short at a ragged corner is still a stroke. Letters, filled squares, frames and
  cells are kept, a letter against a square leaves both as they are (a stroke no wider than the ragged margin and no taller than the side, standing against it, is taken for the frame's own ragged edge), and a page without squares
  is read as it is. A shadowed checkbox (a thick top and right edge with a thin left and
  bottom, one of the checkbox glyphs a word processor offers) is a checkbox too: where its
  corner tapers and the first run that reaches the left side lies inside the thick top
  stroke, the top is found by walking up through the rows that are ink over four fifths of
  the run and run no further than it (a rule or a neighbour the box is glued to stops the
  walk, so the run is the top as before, and the test for paper above it decides: a box under
  a rule thicker than the ragged margin is left, one under a thinner rule is erased and the
  rule left whole), and the paper above, the stroke's thickness and the sides are measured
  from it; the paper beside the square is counted over the rows between
  the strokes, which a thick top's corner overshoots by a column; and a right side or bottom
  thicker than the frame's rim is the frame's own shadow, not a glyph, when its deep ink runs
  to the same depth from corner to corner with the side solid at both corners and nothing
  leaving it (a glyph's stem is left by its bars, a glued label stem leaves a corner open, a
  bold stem flush with the left side is deep ink still), and goes with the frame; a bold stem
  flush with the right side and as tall as the inside, or a reversed L in the bottom-right
  corner, is that shape itself and goes with the frame, an accepted exposure. A shadow
  that starts below the top corner or right of the left one, as the classic glyph draws its
  offset shadow, is no band from corner to corner, and that box is left as it is. A typed X over
  the frame (the bold serif X a form filler types into the box, as on the synthesized IRS forms of
  NIST Special Database 2), its serifs on the strokes or past them above and below, and past a
  side on the rows between the strokes, by up to a fifth of a word height, and its arms as thick
  as two strokes, is a cross still, told by two runs of ink spanning
  the inside, one down each diagonal, each a diagonal stroke still a quarter of the way out from
  the crossing, at least two steps and more than the ragged margin in pixels (the curves of a 9 pt
  digit in a tight frame of 14 to 21 px have no quarter that far), and the inside drawn in
  diagonal strokes, no more than 75 % of its ink on upright runs (a bold K's arms pass the probes
  from its stem; its inside is 82 % upright, a typed X's at most 66 % on the SD2 boxes): the
  probes of the top's thickness that run down the arms are left out, a side the X joins on the
  middle row is measured by its median over the rows between the strokes, and the ink past the
  frame within that fifth, a side longer than the other by it and the ragged margin, ink no wider
  than that fifth beside the serifs' rows and an inside up to 65 % ink are allowed, the erasure
  reaching that far and the ragged margin past it; a glyph flush against a crossed square over its
  middle rows still leaves both (a mark no wider than that fifth, flush on the serifs' rows, goes
  with the frame). A serif past a side on the top stroke's own rows widens the run the stroke is
  found by: within the ragged margin the side's edge is still found and the serif goes with the
  frame; wider than that but narrower than the side probe's band the edge defaults to the run's
  end and the bottom's cover decides, the square reported that much too wide if found; wider
  still, the side reads short and the box is left whole, X and all (the bottom's rows are not
  tested; unmeasured on SD2). The page
  itself is untouched; the square's state (empty or ticked) is not yet reported.
- **Preprocessing between the raster and recognition**, a pure function in fixed order: DPI
  normalization to 300 (only when one of the steps below is on, since they are calibrated for
  it; with all of them off the raster is read exactly as rendered, and a scan at or above 300
  is left alone), then the opt-in steps —
  orientation (90°/180°/270° from projection-profile banding), deskew (± 5°, shear-scored,
  below 0.1° is a no-op), denoise (3×3 median) and binarization (Sauvola, window 8, k 0.34).
  Every geometric step composes one exact affine `InverseTransform`, and callers map every
  word box back to the original raster before placing it. The heuristics are conservative and
  panic-free: too small to judge, blank, or no clear winner is a no-op, never a guess.
- **Searchable output preserves Unicode without display fonts.** The engine uses empty
  Type3 character programs and `/ToUnicode` maps for non-WinAnsi words, leaving the scan
  unchanged. WinAnsi words use `/PCHelv`; the `/OCR` layer is fitted to each word's box.
- **Editable output uses display glyphs.** `visible_text_layer` writes visible text whose
  size comes from the box's extent across the baseline (its height for an upright word, its
  width for a sideways one) and whose horizontal scaling uses real font advances.
  Beyond WinAnsi, attributed craft-fonts faces supply outline Type3 glyphs with `/ToUnicode`.
  Uncovered characters become `?` and are reported in editable output notes; searchable
  output retains them. The engine refuses nonfinite geometry or oversized input before
  planning fonts: 4 MiB of text and 65,536 words, across all pages for editable export.
  Empty geometry is skipped; rotated words carry `across`/`up` vectors and retain direction.
- **Hostile input is rejected, not panicked at.** `OcrImage` holds private, validated state:
  non-zero sides, a 10 000-pixel side cap, a 64-megapixel area cap (checked arithmetic — the
  counts come from documents, so they are untrusted), and an exact buffer length.

## Where it is wired

The engine's `ocr` module renders pages into `OcrImage`s, runs jobs (`OcrJob::run`) and applies
the words: searchable-image mode draws the invisible layer over the page's own image and leaves
that image untouched; editable mode writes a NEW `<name>_ocr.pdf` of visible text (the scan
image is not carried over, the source is never overwritten). Skip probes keep pages — and
whole files — that already contain text out of the work unless Force OCR overrides them. A
searchable result applies as one undoable step; the Editable text output opens the OCR Verify
screen first, and Scan & OCR ▸ Correct recognized text reviews any recognition there before it
is applied (confidence-coloured boxes, corrections, a per-language user dictionary — a
plain-text file in the preferences folder, so words added from a document persist on disk
outside it until removed — Re-OCR of a region or a page, Accept/Reject), a
multiple-file run writes searchable copies as it goes, and the automation tools `ocr_recognize`,
`ocr_words`, `ocr_status` and `ocr_recognize_files` expose recognition headlessly.
`ocr_words` with `retain_review` returns a bounded session-local handle; `ocr_review_apply`
applies text corrections at the stored original boxes through its stale-document guard,
or discards the result. Empty corrections remove words. Searchable acceptance is one undo
step; editable acceptance writes a separate file. `ocr_dictionary` reads or atomically
updates the UI's per-language dictionary format through an explicitly root-confined path.

`ocr_engines` lists the engines this install can run (Tesseract, `ocrs`, and any add-on under the
add-on folders, each with its languages and whether it can run); `engine` or `model` on the
recognition tools names an add-on, and `language` takes one code or a `+` set (`en+fr`) every
code of which the chosen engine reads. On "automatic" beside a named add-on, Tesseract joins
only when it reads every requested code as named. An add-on whose alphabet is fixed lists as
runnable, but a page whose text falls outside that alphabet is skipped, not read.

Not yet: languages beyond the tested set (the `ocrs` models read only unaccented Latin; the
Tesseract side is bounded by its allow-list and whatever its installed language packs cover),
OCR in the browser (the tesseract module is compiled out for wasm32), the deep scan-cleanup
options (descreen, background removal, edge-shadow removal), and editable glyph coverage
beyond the available attributed faces.
