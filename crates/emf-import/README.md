# pdfcraft-emf-import

Turns a Windows Enhanced Metafile (EMF) drawing into vector PDF content: one Form XObject whose
`/BBox` is the drawing's frame in points, added to a `pdfcraft_cos::Document` with
`ImportedEmf::add_to` and placed on a page with `place_emf`.

- Reading goes through `craft-metafile` (the shared, bounded metafile reader). A placeable or plain
  WMF reads through the same entry point.
- Carried: filled and stroked paths (width, caps, joins, miter limit, dashes, alpha), clip regions
  and clip paths, bitmaps (with alpha as a soft mask), pattern and hatch brushes as tiling
  patterns, and text.
- Text is drawn in one of the standard-14 faces chosen from the font name, weight and slant, with
  the file's per-character advances kept. The face is not the file's font, so the import counts
  every substituted font and every character WinAnsi cannot hold.
- Everything not carried exactly is counted in `EmfImportNotes` instead of dropped silently, except
  text stored as glyph numbers, which the shared reader leaves out without counting.
- Bounded: input size, output bytes, object count and bitmap size are capped; no record, length or
  offset from the file indexes anything unchecked.

Layer L4: depends on `pdfcraft-cos`, `pdfcraft-edit`, `pdfcraft-model`, `pdfcraft-fonts` and
`craft-metafile`.
