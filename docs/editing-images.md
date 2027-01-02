# Editing existing images and figures

In **Edit a PDF → Edit text and images**, click a figure to select it. Drag the selected
figure to move it, drag a corner to resize it proportionally, or press Delete to remove
that placement. The context menu also rotates or flips it. Changes support undo and
survive saving/reopening. For single-figure transforms, a clipping path exclusive to one image moves and resizes
together with its pixels, including nested graphics states, intervening state operators
and paths split across content streams. A clip shared with other content stays where it is.
When the figure already sits alone in a `q … cm … Q` (its own placement, or the one an
earlier edit added), moving or resizing it again changes that `cm`, so repeated edits don't
nest one more graphics state each time. Moving a privately cropped figure again likewise
changes the `cm` before its clip instead of adding another.

PDF figures are not always bitmap images. Imported diagrams often use a **Form XObject**,
which packages text, vector paths, and nested images into one object. PdfCraft selects
this object using its `BBox` and optional `Matrix` and edits it as a whole. Its original
content, resources, clipping box, and transparency settings remain intact. Moving or
deleting one use of a shared figure does not alter its other placements or pages.

**Replace Image** and **Save Image As** apply only to raster Image XObjects; these menu
items are disabled for grouped Form artwork. **Ungroup** (right-click) draws one placement's
content in place so its text and pictures can be edited; while grouped, the tool does not edit
a Form's individual internal elements. It does not select arbitrary ungrouped vector paths or
edit inline images (`BI`/`ID`/`EI`). A Form's bounding box may include whitespace.

For automation, `page_images` lists both kinds with `kind: "image"` or `kind: "form"`.
Forms have `pixels: [0, 0]`, since they have no single bitmap resolution. Use the returned
number with `image_edit` (move, rotate, flip_horizontal, flip_vertical, delete).
Coordinates are top-left-origin page points. `image_save` and `image_edit`'s replace action
return a clear error for Form artwork.

Selection frames follow the visible portion of artwork after page and path clipping. Clicking
editable text takes precedence over overlapping artwork, including labels inside an image's
visible rectangle. Hidden image placements have no selection frame. Bezier extrema determine
curved-path frames. Hit testing evaluates the actual clipping paths with their nonzero or
even-odd fill rule, so holes and empty corners do not intercept clicks. Intersections of several
curved clips can still have a loose bounding frame. Dragging the visible frame moves or resizes
the full placement by the same change; resizing keeps the opposite corner fixed, including
horizontal-only or vertical-only corner drags, and grabbing a grip slightly off-centre does not
jump. A selected corner keeps control of its drag even over a text label; the drag previews one
frame and applies one undoable edit on release. Exclusive crops and their holes move
with the selected image, also when the picture sits inside a clip it shares with its section
(a report drawing each picture as `q re W n cm Do Q` within a table's clip): the picture's own
clip scales with it, and shared clips stay fixed without moving neighbouring text or artwork.

**Opacity** of a picture or placed figure is set in its own `q /GSn gs … Q` around the `Do`, with an
`/ExtGState` entry (`/ca` and `/CA`) the page owns; setting it again replaces that scope instead of
stacking another, and a clip inside the scope that holds only the figure moves with it.

A picture with transparency (a soft mask, a stencil or colour-key `/Mask`, or a stencil
image) is picked only where it shows: a click through the transparent margin of a PNG
signature or a cut-out photo goes to what is below it. Opacity is read on a grid of at most
256 cells a side, a cell counting as showing if any of its pixels does (alpha ≥ 16 of 255).
Form artwork, pictures without transparency, and pictures that can't be decoded (JPEG 2000,
JBIG2, CCITT) keep their whole box.

`image_hit` applies the same path, hole and transparency checks headlessly. `page_images` retains `rect` as
the full placement rectangle used by `image_edit` and adds `visible_rect` for selection (null
when fully clipped). `object_list` reports visible artwork bounds while keeping the original
source indexes. A selection frame does not create, remove or enlarge the PDF's clipping path.

## Crop and move images through automation

Use a fresh `page_images` result to find the image number: the list includes both
raster images and Form artwork in drawing order, so the number can change after edits.
For cropping, select a raster entry with `kind: "image"`; grouped Form artwork
(`kind: "form"`) cannot be cropped with `image_edit`. Even a raster entry can
be rejected, for example if the image is drawn inside a PDF text object.
Use a finite, non-empty box that intersects the image placement, and handle
any error returned by the tool.
For example, if document 1, page 1, raster image 1 has a full placement `rect` of
`[5, 5, 25, 35]`, the following are arguments for `image_edit`:

```json
{"doc": 1, "page": 1, "image": 1, "action": "crop", "rect": [10, 10, 25, 30]}
```

The placement `rect` stays `[5, 5, 25, 35]`; `visible_rect` reports the clipped
area (`[10, 10, 25, 30]` if there is no other clipping). To move or resize the
image afterward, base the new placement on the full `rect`, not `visible_rect`.
The crop moves and scales with it. Use the `remove_crop` action to remove a crop
created by PdfCraft; it preserves clipping already present in the PDF.

Cropping only changes what the page displays, not the underlying image pixels.
**Save Image As** (`image_save`) exports the image resource, including pixels
outside the visible crop. Do not use cropping to redact sensitive information;
use the document's redaction tools instead and verify the resulting file.
