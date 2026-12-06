# Pre-treating heavy engineering drawings for viewing, zoom and editing

> **Date:** 2026-12-05 · **Status:** T0 and the region pyramid are implemented in
> `crates/render/src/pretreat` (see [Implementation](#implementation)); T1, T2, the overview raster
> cache and Form XObject packaging remain proposals ·
> **Code inspected:** PdfCraft `e98542a0`, craft-libs `9888a585` (vendored hayro, hayro-interpret,
> hayro-syntax, vello_cpu).

This note asks one question: what can PdfCraft do to a heavy engineering PDF *before* it reaches
the renderer, so that opening, viewing, zooming and editing get much faster, **without changing the
vendored renderer** and without losing detail at any zoom. It measures prototype pre-treatments on
a public sample and proposes how to build them into PdfCraft.

## Summary

The time goes into interpreting operators, not into drawing pixels. On the sample, a 1024 px tile
costs about 4.8 s at every zoom from 100 % to 40 000 %, because hayro parses and interprets the
page's whole content stream (about 29 million operators) for every tile. It skips painting paths
outside the tile, but only after it has interpreted them. Two kinds of pre-treatment cut that cost
without touching the renderer:

1. **Rewrite the content stream into an equivalent, smaller one.** CAD exporters wrap every
   one-unit segment in its own `q … cm … m l S … Q`. Removing that scaffolding while keeping every
   stroke (tier **T0**) is pixel-identical at every zoom and halves the tile cost. Merging the
   segments into polylines is faster still: about 2× the original's speed with exact colours
   (**T1**) and 13× when colours within 1 ΔE also merge (**T2**). It is visually lossless, with the
   caveat explained in [Fidelity](#fidelity).
2. **Give deep-zoom tiles a page that holds only what can paint there** (a *region pyramid*).
   The test that decides what to drop is the one hayro already applies at raster time, so a region
   page renders the tile's pixels identically to the full page. Built on T0, all 36 region tiles
   compared were identical to the original document's tiles. A deep-zoom tile went from about
   4.8 s to 15–30 ms, a 160× to 300× gain, with no change to any pixel.

The recommended default is therefore **T0 + region pyramid**, which is pixel-identical to today's
output at every zoom, plus an on-disk overview raster for the whole-page picture. T2 (13× on whole
pages, ≤ 1 ΔE colour tolerance, smoother antialiasing at segment joints) can be offered as an
opt-in fast profile.

| Variant (sample page, 1 worker) | Decoded content | File | Whole page (2800 px) | 1024 px tile, any zoom | Peak memory | Pixels vs original |
|---|---:|---:|---:|---:|---:|---|
| Original | 278.6 MB | 39.5 MB | 10.9 s | 4.7–5.2 s | 455 MB | — |
| T0 structural rewrite | 158.3 MB | 35.9 MB | 7.8 s | 2.0–2.3 s | 450 MB | identical at every zoom |
| T1 merge, exact colours | 122.3 MB | 21.1 MB | 4.3 s | 2.2–2.6 s | 175 MB | identical in 2 of 3 deep tiles; antialiasing at segment joints otherwise |
| T2 merge, ΔE\*ab ≤ 1 | 19.3 MB | 3.5 MB | 0.83 s | 0.36–0.41 s | 66 MB | ≤ 2/255 at deep zoom except antialiasing at segment joints |
| **T0 + region pyramid**, grid 4 (tiles from 100 %) | 37–68 MB per region | — | — | 0.49–1.31 s | — | **identical to the original** |
| **T0 + region pyramid**, grid 16 (tiles from 400 %) | 2.7–7.4 MB per region | — | — | 0.05–0.22 s | — | **identical to the original** |
| **T0 + region pyramid**, grid 64 (tiles from 1600 %) | 0.19–0.84 MB per region | — | — | 0.015–0.030 s | — | **identical to the original** |
| T2 + region pyramid, grid 4 / 16 / 64 | 4.9–9.1 / 0.56–1.15 / 0.18–0.27 MB | — | — | 0.10–0.29 / 0.024–0.041 / 0.015–0.019 s | 43–50 MB | identical to T2 |

The text layer (8 385 glyphs) hashes identically for the original, T0 and T2. The text-layer
job takes 4.9 s on the original, 2.1 s with T0 and 0.54 s with T2. The thumbnail takes 9.5 s, 6.8 s
and 0.76 s.

## The sample

`demo_heavy_engineering_A1.pdf` (BergPDF repository, commit `a9f4bac2`) is one A1 page
(1684 × 2384 pt, `/Rotate 90`) with a single 39.5 MB Flate content stream that inflates to
278 579 415 bytes. It follows the same layout as the private sample of storytold/pdfcraft#623,
which `crates/render/examples/synth_sheet.rs` already imitates. Operator census:

| Operators | Count | What they are |
|---|---:|---|
| `q`, `Q`, `cm`, `m`, `l`, `S` | ~4.40 M each | one stroke per segment, each in its own `q 0.12 0 0 0.12 0 0 cm … Q` |
| `CS` + `SC` | 1.29 M each | stroke colour changes. There are 1.29 M distinct values but only 203 distinct 8-bit colours: the exporter jitters the colour of each run. |
| text (`BT`…`ET`) | 1 143 | labels, drawn last |
| other | < 5 000 | frames, fills, 87 clips |

Of the 4.40 M segments, 98.9 % start where the previous one ended, in the same direction and with
the same transform and width. Most are 1 unit (0.12 pt) long, stroked 2 units wide with round caps
(`1 J`). The whole page is about 50 000 straight runs, cut into 4.4 M pieces.

## Where the time goes in PdfCraft today

- **Every tile interprets the whole page.** `render_page` (`crates/render/src/raster.rs:384`)
  renders a tile as the whole page with an offset and a size (`RasterOptions`). hayro's
  `may_paint_canvas` and `paints_canvas` (`vendor/hayro/src/renderer.rs:684`, `:707`) skip
  rasterizing a path whose box misses the canvas, but the path has been parsed and interpreted by
  then. The measured tile cost is flat from 100 % to 40 000 % (4.7–5.2 s).
- **No culling at the form level.** `Do` builds the form with `XObject::new`
  (`hayro-interpret/src/interpret/mod.rs:1061`), which decodes the stream, and the form is then
  interpreted whatever its `/BBox`. So moving content into Form XObjects alone does not speed up
  tiles. It helps editing (below).
- **Stream limits.** The content inflates to more than `MAX_DECODED_STREAM` (256 MiB,
  `hayro-syntax/src/filter/mod.rs:160`), but rendering is not cut: Flate content is read in
  windows, and the page budget is the larger of that cap and 64 × the compressed size
  (`hayro-syntax/src/page.rs:376`). No render reported `ContentTruncated`.
- **Editing walls.** Group selection (`crates/edit/src/objects.rs`) decodes each page stream
  within 64 MiB (`:322`), 128 MiB in all (`:18`), and refuses a page of more than 100 000
  operations (`:331`). The original (29 M operators, 266 MiB), T0 (14.5 M) and T1 (11.7 M) fail the
  size test. T2 (1.8 M operators, 19 MB) passes the size test but not the operation count. Only
  moving the line art into Form XObjects, which edit as whole groups, gets the page stream under
  both limits.
- **Memory.** Peak RSS follows the decoded content: 455 MB for the original, 66 MB for T2.

## Pre-treatments

All of these produce ordinary PDF content that the unchanged renderer draws. None needs a vendor
patch.

### T0: structural rewrite (pixel-identical)

- Replace each run of `q <M> cm m l S Q` units that share a transform, width and caps with one
  `q <M> cm … Q` that holds the same `m l S` subpaths. Each segment keeps its own `S`.
- Write `SC` only where the colour really changes, and drop the `CS` that resets the same space
  before it.
- Changes inside the block are undone by its `Q`, so after the block write the net state change
  that the following content expects.

Every stroke is still painted separately, in the same order, with the same numbers under the same
matrix. The renderer's arithmetic is unchanged, so its output is too: all 16 compared renders were
identical, from the whole page to 40 000 %. Gain: about 1.4× for whole pages and 2.2× for tiles.

### T1 and T2: merging segments into polylines

- Segments that continue each other in the same direction become one segment. For butt, round and
  square caps, the union of the pieces' outlines is the outline of the long segment.
- With round caps, a chain that turns becomes one polyline with round joins (`1 j`, set inside the
  block). The union of round-capped segments is exactly a round-joined polyline. With other caps, a
  turn starts a new subpath.
- **T1** merges only strokes with bit-identical state. **T2** also merges across colour changes
  that stay within ΔE\*ab ≤ 1 of the batch's first colour. The difference is computed through the
  page's own ICC profile (Apple Generic RGB here). ΔE\*ab ≤ 1 is stricter than the usual ΔE2000 ≈ 1
  just-noticeable difference. The anchor is the batch's *first* colour, so drift never accumulates.
- Merging is refused while a dash pattern is set (dashes restart per subpath), after any `gs`
  (possible transparency, blend mode, overprint or soft mask, under which overlapping strokes
  composite differently), and for anything other than plain `m`/`l` stroke units. Painting order is
  kept: only consecutive units with nothing painted between them merge.

### Fidelity

The geometry of T1 and T2 is the same as the original's. Their pixels differ only where
antialiasing overlaps. The original paints thousands of overlapping, partly covered segments, and
each composites its own coverage, so the edge pixels at every joint are blended two or three times.
A merged polyline is covered once. As a result:

- **Overview zoom** (lines narrower than a device pixel): the original looks *darker* than its
  geometry. Up to 18 % of pixels change by up to 98/255 at fit width, and the hatching looks
  lighter merged. The merged version is closer to the true 0.24 pt line width, but it is a visible
  change from what PdfCraft and other viewers show today.
- **Deep zoom:** at 1600 % on the polyline-dense tile, 1.1 % of pixels differ, all on line edges at
  segment joints. The original shows faint ticks there and the merged lines are smooth. At 6400 %,
  0.02 % differ. At 40 000 % there are no differences. On tiles without such polylines, T1 is
  identical from 1600 % on. T2 adds ≤ 2/255 of colour difference.

So T1 and T2 are *visually* lossless at deep zoom (no change of position, width or colour beyond
1 JND) but not bit-identical, and they visibly change the overview. For a strict guarantee, use
T0 everywhere and let the region pyramid supply the speed.

### Region pyramid (deep zoom)

- Cut the page (in default user space, before `/Rotate`) into grids of 4 × 4, 16 × 16, 64 × 64 …
  regions, each grown by half its size on every side.
- For each region, write a content stream that keeps every instruction except the path paints that
  cannot reach the region. The test grows the box of the path's points by half the stroke width ×
  max(miter limit for miter joins, √2) under the CTM, plus 2.5 user units. That is hayro's own
  `DRAW_SLACK` (0.5) plus 2 px of antialiasing at scales ≥ 1. This is the same test hayro applies at
  raster time.
- Graphics-state blocks left with nothing painted are dropped, and runs of colour or width changes
  collapse to the last one.
- Text, images, shadings, XObjects and clips are always kept, which is conservative.

A tile whose page rectangle lies inside a padded region is rendered from that region's page with
the same scale and offset. With 50 % padding, any tile no larger than one cell fits wholly inside
the padded region of the cell that holds its centre. On the sample, grid 4 serves the 100 % tiles,
grid 16 the 400 % ones and grid 64 1600 % and deeper. Every region tile compared was identical to
the same tile of the full page it was cut from.

Measured, 1 worker, every region tile compared pixel by pixel (36 tiles per tier, three points of
the page: a fill-heavy area, a mixed area and the densest polyline hatching):

| Source tier | Grid | Region content (decoded) | Share of page | Tile render | vs. reference |
|---|---|---:|---:|---:|---|
| T0 | 4 × 4 | 37.0–68.2 MB | 23–43 % | 0.49–1.31 s | identical to the **original** |
| T0 | 16 × 16 | 2.7–7.4 MB | 1.7–4.7 % | 50–221 ms | identical to the **original** |
| T0 | 64 × 64 | 0.19–0.84 MB | 0.1–0.5 % | 15–30 ms | identical to the **original** |
| T2 | 4 × 4 | 4.9–9.1 MB | 25–47 % | 100–285 ms | identical to full T2 |
| T2 | 16 × 16 | 0.56–1.15 MB | 3–6 % | 24–41 ms | identical to full T2 |
| T2 | 64 × 64 | 0.18–0.27 MB | 0.9–1.4 % | 15–19 ms | identical to full T2 |

At 64 × 64 the floor is the 1 143 text labels, which every region keeps. With glyph bounds they
would shrink further.

Storage: with 50 % padding each level holds about 4× the page's content (2.25× with 25 %
padding). Regions are independent, so build them lazily: a region on its first visit, kept in the
on-disk cache, finer levels only when the reader zooms in. The T0 page compresses to 35.9 MB, so
building every level up front would cost hundreds of MB on disk. Lazy regions cost what the reader
actually looks at.

### Form XObject packaging (editing)

hayro does not cull forms, so this does not speed up rendering. It does bring the *page* stream
under the editing limits: long runs of line art become Form XObjects (by layer, or by consecutive
runs with a tight `/BBox`), and the page keeps its text and a few `Do`s. Group selection already
treats a form as one movable group, text stays editable on the page, and saves no longer rewrite
megabytes of page stream for a small edit. A top-level form does not count against
`MAX_NESTED_PAINTS` (`take_nested_paint`, `hayro-interpret/src/context.rs:148`, only counts depth ≥ 2).

### Overview raster cache

Even with T0, a whole-page render of the sample takes 7.8 s. The canvas's backdrop (2048 px) and
the fit-width picture can be rendered once, from the original or T0 content, and kept on disk
next to the region cache. A cached raster is only ever shown at its own scale or smaller, never
enlarged, so it loses nothing. Deeper zoom always comes from vectors.

## Implementation

`crates/render/src/pretreat` builds T0 and the region pyramid into the renderer as a view cache,
with no change to hayro or vello_cpu and none to the document.

- **When.** An on-screen pixel render of the original that takes a second or more
  (`Pretreatment::auto`, which `RenderConfig::on_screen` chooses; a `RenderConfig` is otherwise
  without it) queues the page on a background thread, one per open document.
  `PDFCRAFT_PRETREAT=off` turns it off; `eager` pre-treats every page drawn on screen. Encrypted
  files, text extraction, printing, export, OCR and automation always use the original.
- **The page copy.** The page's decoded content (within the renderer's own content budget) goes
  through `structural::rewrite`, a streaming T0 pass that holds one unit at a time. It merges
  consecutive `q [cm] path paint Q` units with equal `cm` into one block, keeps every path and
  paint byte for byte, and writes the state left by the block again after its `Q`: the colour
  operators still in force, followed as hayro reads them (a `CS` resets the colour but may keep
  the pattern selected before it), and the last of each other kind. A pattern selection
  (`SCN` with a name) captures the transform and clip where it is, so it ends the block. It
  merges nothing while a dash or an `ExtGState` is in force, and gives up on content the parser
  can't read exactly.
- **The sidecar.** The copies are appended to the original bytes as an incremental update
  (`pdfcraft_cos::write_incremental`) behind a new catalog `/Pages` tree. Every original object
  keeps its number, so fonts, annotations, layers and the `RenderConfig` overrides apply as before.
  It lives in memory and is never saved.
- **Regions.** A tile at 1 device pixel per unit or more, drawn from the page copy, asks for its
  region: on the finest grid (4 × 4 to 256 × 256 over the page) whose cells are as large as the
  tile, the cell holding its centre grown by half a cell. `cull::cull` keeps everything but the
  path paints whose box cannot reach the region. That box is hayro's `may_paint_canvas` box made
  larger: the stroke reach is that of the widest stroke hayro can draw at that scale (its
  one-pixel minimum width included), plus its slack, plus its 2 px antialiasing margin and 1 px
  more. A region is cut from the smallest copy that already holds it.
- **Checked before use.** Each copy is drawn once, on the builder thread, at the request that
  asked for it, and it is used only if every pixel equals what that request drew from the
  original (or from the checked copy it came from). A page copy that differs leaves the page with
  the original; a region that differs turns regions off for that page, and drops the regions it
  already has. A copy that crashes the
  renderer is dropped and the request is drawn from the original. `Pretreatment::stats` and
  `last_failure` report what happened.
- **Bounds.** At most 1 GiB of decoded content is held, 256 MB of compressed copies are kept
  (the oldest regions go first; a page copy that still doesn't fit is not made), 16 copies wait
  at most, and a reference render over 64 MB is not kept. The sidecar also holds the original
  file, and while a new one is published a render may still hold the one before.

Measured on the sample with `zoom_bench` (one render worker, 4-core container,
`ROUNDS=2 PRETREAT_WAIT=1`; round 2 is what a page costs once its copies exist). All 32 answers
are byte-identical to the same requests with `PDFCRAFT_PRETREAT=off`:

| Request | Original | Round 1 (copies being built) | Round 2 (copies built) | Background build after it |
|---|---:|---:|---:|---:|
| Whole page, 2800 px | 11.9 s | 11.3 s | 9.7 s | 20.5 s (page copy) |
| Tiles at 100 % (a, b, c) | 5.4–5.6 s | 1.8–3.5 s | 0.9–1.9 s | 5.1–7.1 s (grid 4) |
| Tiles at 400 % | 5.1–5.3 s | 0.7–1.4 s | 0.08–0.25 s | 0.9–1.6 s (grid 16) |
| Tiles at 1 600 % | 4.9–5.0 s | 0.12–0.18 s | 0.02–0.04 s | 0.17–0.45 s (grid 64) |
| Tiles at 6 400 % and 40 000 % | 4.8–5.3 s | 0.02–0.04 s | 0.02–0.03 s | 0.13–0.16 s (grid 256) |

The whole page only gains what T0 gives; the overview raster cache below is what would make it
fast.

## Proposed integration (PdfCraft crates only)

1. **`pdfcraft-optimize`: a vector-simplify pass.** It streams one content stream to its rewrite
   (T0 by default, T1 and T2 opt-in) over a tokenizer that does not hold every operator in memory
   at once (`pdfcraft_content::parse` returns them all). It has budgets for hostile input and
   reports what it merged, refused and why (rule 15). As a document rewrite it fits *Optimize PDF*,
   and as a view cache it needs no save.
2. **A view cache next to the document, never in it.**
   - Key: the file's SHA-256 and the page's `/Contents` object and revision.
   - Contents: the original bytes plus an *incremental update* that adds a hidden page tree. The
     tree holds the T0 page and each built region page; each is a copy of the page dictionary with
     its own `/Contents`, sharing `/Resources` and `/Annots` by reference.
   - Fonts, images, annotations and layer (OCG) objects keep their object numbers, so
     `RenderConfig` layer and annotation overrides apply unchanged.
   - The document being edited and saved stays the original. An edit to a page bumps its revision,
     and the viewer falls back to the original for that page until the cache entry is rebuilt.
3. **`pdfcraft-render`: substitute the page per request.** `RenderPool` parses the cache once per
   worker, as it does the document. In the tile branch of `render_page` (`raster.rs:440`), a tile
   at scale ≥ 1 is mapped to user space and rendered from the finest built region that contains
   it, or from the T0 page if none does, with identical `RasterOptions`. Thumbnails, text layers,
   printing and export can use the T0 page, since it is pixel-identical. Nothing in hayro or
   vello_cpu changes.
4. **When to pre-treat.** Use cheap signals read while opening: decoded page content over 16 MB,
   or more than ~1 M path paints with mostly one segment per `q…Q`. Run it in the background
   (`pdfcraft_optimize::give_way_to_other_programs`). Show the original until the cache is ready,
   and say in the UI that a page is being prepared.
5. **Automation (rule 14).** Add a tool in `crates/automation` (for example `page_pretreat`:
   status, build, tier) and its CLI form, reporting sizes, tiers and refusals.
6. **Tests.** Use `synth_sheet` pages and small hand-built pages:
   - T0 renders bit-identically at several scales and tiles.
   - Each region tile equals the full page's tile.
   - Dashes, `gs`, square caps, zero-length segments and clips are never merged across.
   - Malformed streams go into the hostile-input sweep.

## Caveats

- One sample, one machine (4 cores, one render worker per measurement); results on other
  exporters will vary. The structure (one stroke per `q…Q`) is common in CAD output, but T1 and T2's
  gains depend on how often colours change.
- The T1/T2 prototypes are Python scripts outside the repository (minutes per pass). T0 and the
  region cull are implemented in Rust as single streaming scans and measured in
  [Implementation](#implementation).
- Region boxes for text are not computed; text is kept in every region. Pages with heavy text
  would need glyph bounds.
- `zoom_bench` (`crates/render/examples/zoom_bench.rs`) reproduces the timings and writes the
  pixels that were compared.
