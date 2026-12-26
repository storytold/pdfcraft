# pdfcraft-svg-import

Turns an SVG (or SVGZ) drawing into vector PDF content: one Form XObject whose `/BBox` is the
SVG viewport in SVG pixels, added to a `pdfcraft_cos::Document` with `ImportedSvg::add_to`.

- Parsing goes through craft-svg's bounded `tree` entry point (size, nesting, entity and attribute
  limits); no file or network is read, and images are not read at all.
- Carried: paths, fills, strokes (width, caps, joins, dashes, miter limit), linear and radial
  gradients (shading patterns), tiling patterns, clip paths, masks, group and element opacity,
  blend modes and isolation.
- Not carried, and counted in `SvgImportNotes` instead of dropped silently: text, filters,
  `foreignObject`, raster images, animation and script elements, and patterns nested past four
  deep. A luminance mask, a miter-clip join and a gradient over more than 64 periods are
  drawn approximately and counted too.
- Bounded: input size, nesting and XML nodes (craft-svg), 64 MiB of PDF content as written and
  200,000 objects (`SvgImportError::TooComplex`). The import runs on its own 16 MiB worker stack.

Layer L4: depends on `pdfcraft-cos`, `pdfcraft-model`, `pdfcraft-edit` and craft-svg.
