# Move several objects together

In **Edit a PDF → Edit text & images**, select several items on the same page:

- **Shift-click**, **Ctrl-click**, or **Command-click** toggles an item. An ordinary selected
  paragraph, image, added item, or inline vector graphic becomes the first member when you extend
  its selection.
- Drag through empty page space to draw a selection rectangle. Items intersecting the rectangle
  are selected; hold one of those modifiers to add to the selection.
- An inline vector graphic (an icon or logo painted directly by the page's paths rather than an
  image or Form) has no single-object tool of its own: an ordinary click selects it and the same
  press starts a move, while Delete or Backspace removes only its paths. A single selected graphic
  shows eight resize handles: the four corners keep its aspect ratio, and the midpoint of each
  side stretches only that axis. Either way the box may grow past the page edge.
- Drag the selection to move all its items by the same distance. Blue outlines preview the move;
  releasing commits it as **one undo step**. Escape cancels the gesture or clears the selection.
- Switching tabs, opening Home or a modal dialog, or losing window focus cancels a drag preview.
  Returning to the document keeps the selection without committing a release from elsewhere.
- Modifier-clicks prefer added items and text over background artwork, so labels remain selectable.
- Clear the selection or double-click an item to return to ordinary text editing and image resizing.
  Finish or discard a text draft before starting a multi-selection.
- **⌘A / Ctrl+A** selects every item on the current page (paragraphs, artwork and added items),
  as Acrobat's Edit PDF does, instead of the page's text. Inside a paragraph or text box open for
  typing it still selects that text.

## Copy, cut and paste

With items selected together, **⌘C / Ctrl+C** (Edit ▸ Copy) copies them and **⌘X / Ctrl+X**
(Edit ▸ Cut) copies them, then deletes them as one undo step. **⌘V / Ctrl+V** (Edit ▸ Paste) pastes
them onto the current page of any open document, also after the original changed or closed, as
one undo step, and selects what it pasted. Onto the page they came from they land 18 points down
and to the right, as Acrobat offsets a paste onto the same page; elsewhere where they were; each
further paste onto a page steps another 18 points; a copy that would land off the page is centred.

A paste draws the same: it copies the items' content operators with the graphics state they were
drawn in (transformation, clip, colours, transparency, text state) and every resource they use
(fonts, images and Form artwork, ExtGStates, colour spaces, patterns, shadings), merged into the
target page's resources under names that don't clash, as Ungroup merges them. Within a document the
same font and image objects are drawn again. Into another document they are copied with what they
refer to, each once whatever the cycles, sharing objects it already holds; a paste whose resources
take more than 20,000 objects or 256 MB is refused with that reason. Pasted items are ordinary page
content: an added text box comes as page text, untagged and in no layer. The system clipboard gets
the copied text (or, without text, the first picture) for other applications; a newer copy there,
here or in another application, wins ⌘V. Text drawn as a clipping path before the selection is
refused, as is artwork without resources of its own that names one, where a paste would change it.

The supported items are the existing paragraph boxes, raster Image XObjects, whole Form artwork,
inline vector graphics, and text/images added by PdfCraft. A Form remains one item, including its
nested artwork and resources. A graphic is either a whole `q … Q` scope that paints only paths
(its separate fills stay one icon), or one path painted in a scope shared with text or pictures.
A pure `q … Q` scope whose combined bounds cover at least 90% of the page is an exception: its
non-background paths are listed separately so icons printed into full-page artwork stay selectable,
while the background path is skipped. A pure `q … Q` scope containing hidden optional-content paint is also
not grouped: its visible paths stay separate, so selecting or deleting one can leave the others
intact. A clip-only path and a single axis-aligned rectangular fill that covers at least 90% of the page
are background, not selectable items; a large path that is not an axis-aligned rectangle can remain
selectable however much of the page its box covers.
Added items appear once in the selection inventory. Selections stay on one page and contain at
most 1,000 items. Pages with more than 10,000 recognised objects are refused for group selection
when the overflow is among non-graphic objects; when the overflow is among graphics, the graphics
are omitted while listed text and images remain selectable. Automation requests with `all: true`
are refused whenever the inventory limit is exceeded.
Content streams must decode completely within 64 MiB each and 128 MiB per page, with a 1,024-level
graphics-state limit and 100,000 content operations. These limits apply to both the original page
and the moved or resized result; unreadable or missing streams are refused. Moving between pages,
inline images, group resizing, align/distribute, and vertical or clipping text are outside this
operation's scope. A refusal changes nothing.

Added streams move by changing their outer placement, preserving drawing bytes, fonts, crop paths,
and image transforms even if the page was rotated after the item was added. Their original local
coordinate basis is retained in `/PCAdded/MoveOrigin` so metadata and source placement agree after
repeated moves. Ordinary content updates replace that stream and reset the basis.

Existing text moves without retyping, font substitution, or reflow: its original encoded glyph
strings and kerning are replayed with temporary numeric `TJ` adjustments and text rise. The reader
performs the original glyph advances, so following unselected text keeps its position. Text drawn
alone in a clip of its own (`q re W n BT … ET Q`, as report generators draw each field) moves with
that clip instead: one translation `cm` after the scope's `q` moves both, so the text isn't left
clipped out of sight, before or after it is edited (#9276). A clip shared with other content stays
where it is, though a field's own clip inside it still moves. Paragraph
indices can change when detection groups lines differently after a move. The UI remaps its own
selection only when the new geometry matches uniquely; other document edits clear stale selection.

## Engine

`Document::editable_objects(page)` returns a mixed inventory with zero-based `ObjectTarget`
references and user-space rectangles. Apply `Edit::MoveObjects { page, objects, offset }` through
`Session`. Targets resolve together before mutation. Permission checks, dirty state, history,
incremental saving, and refreshing use the same transaction as other edits.

`Document::page_graphics(page)` returns the inline vector graphics with their visible rectangles,
in drawing order. Apply `Edit::DeletePageGraphic { page, index }` to remove one. A whole pure
`q … Q` scope goes with its saved graphics state; a path painted in a shared scope loses only its
path and paint operators, so the colour, clip, text state and marked content around it stay. A
path that also sets a clip (`re W f`) keeps its path and clip, and only its paint becomes `n`, so
the content after it is clipped as before. The edit is one undo step and is refused without a partial change when the index no longer exists.

`Edit::ResizePageGraphic { page, index, rect }` gives one graphic the user-space `rect` it should
occupy. Its painted bounds are fitted to `rect`; stroke widths, dashes and colours keep their own
size rather than scaling with the box. For filled paths a point at a given position in the old
painted bounds lands at the same position in `rect`; a graphic cut by the page edge uses its full
painted bounds. Stroked paths adjust their points so the painted extent, including the
fixed-width stroke, fits `rect`. A
stroked graphic is resized by rewriting its path coordinates (a transform around a stroke would
scale its line, unevenly when the box changes shape), so a graphic that carries a non-rectangular
clip of its own is refused, whether filled or stroked, and a stroked graphic with an internal
rectangular clip is also refused. Fill-only artwork with a rectangular own clip is resized as one
piece, clip and all. A path that also
clips the content after it can be neither resized nor moved, since that would move or scale the
clip of that content; the edit, or a group move that includes it, is refused.
A whole `q … Q` graphic moves with its clip, so a clip box that wraps its artwork (as pasted or
exported icons often have) travels with it; a fill-only whole `q … Q` graphic also scales as one
piece, so enlarging is not cut off at the old box. A pattern-painted graphic can be listed, but
moving or resizing it is refused and leaves the document unchanged.
A degenerate or unchanged box and a missing index are refused without changing the document, as is
a resize that would take the graphic entirely off the page, leave a clip cutting it short, or
split it or drop it from the list. A box that the page edge partly cuts is accepted, and the
graphic is then listed cut to the page; and
the resize is one undo step. The UI keeps a graphic's aspect ratio while dragging a corner
handle and changes one axis freely from a side handle; the engine API accepts any box with
positive width and height.

`Edit::RestackObject { page, object, direction }` changes where a single object sits in the
page's paint order: `Restack::Front`, `Forward`, `Backward` or `Back`. `Edit::RestackObjects { page,
objects, direction }` does the same for several objects as one group: it keeps their relative paint
order and moves the group above the level after its highest member, below the level before its
lowest member, or to the front or back as a unit. A PDF paints in stream order, so only the
objects' own drawing operators move; everything else is copied byte for byte, in the same order.
A paragraph or picture painted inside a `q … Q` scope (or the `BT … ET` text object of a
paragraph) that holds nothing else moves as a whole, so its clip box and nested state travel with
it. Content in a scope shared with other objects moves just its own operators, wrapped in `q`, the
clips it was drawn under (their paths restated at the transform they were set in), the paint state it
inherited (colour spaces included, a colour restated after its space) and a `cm` that restores its
page-space transform at the new level, then `Q`, so its colour, text state, transparency, clip and
position stay. A clip made by text, an unclosed `q`, or an optional-content (`/OC`) layer shared
with other content is refused; so is a move that would separate a path from the operator that paints
it (a path built in the object's scope and filled after it, say); marked content (`BDC … EMC`) that
holds only the object travels with it, and an object never lands inside a marked-content sequence or
a text object. A paragraph that shares its `BT … ET` with another paragraph can't be moved itself,
but the page's other objects still can, and cross it as one object. `Forward` and `Backward` cross
one object, where paragraphs that share one text object count as one. When the next object is drawn
together with another one (in a shared marked-content sequence, say), the move is refused and the
page is left unchanged. A stream that can't be decoded or is damaged is kept as it
is, and nothing is drawn after it from the outside. Such a page can't be restacked: both level
moves and the validation that resolves their targets refuse before changing the document. An added item moves as a whole
`/Contents` entry with its `/PCAdded` parameters, so it remains editable. `Front` inserts after all
content, above marks already there; `Back` inserts after the contiguous leading `/Contents`
streams tagged `/PCMark /Background` or `/PCMark /Watermark` (the backgrounds and watermarks PdfCraft
adds) but below everything else. An ordinary background in an imported PDF, such as a filled
rectangle drawn first, is not recognized, so an object sent to the back can end up under it. The move is one undo step. When the object or group is already at that end
nothing moves: the engine reports success without recording an undo step (the redo steps stay and the
document is not marked changed). It is refused as a whole when an object shares its text object or content stream with
content that would have to move with it, and when any target no longer exists. The Edit panel always
shows a **Manage levels** section with the four actions, with the Lucide `arrow-up-from-line`,
`chevron-up`, `chevron-down` and `arrow-down-from-line` icons. With nothing selected they are drawn
disabled in the faint text colour; a paragraph opened for editing, a picture, an added item, an
object or a group enables each direction that can move the selection, while directions that would
do nothing or fail validation stay disabled. Pressing one keeps the object or group selected,
so repeated presses move it several levels.

`Document::object_move_offset(page, [dx, dy])` converts a displayed-page vector (points, right/down)
to the user-space vector required by the edit, accounting for the crop box, `/Rotate`, and `/UserUnit`.
A frontend with an additional view rotation converts its pointer positions to displayed page space
first. Duplicate, missing, non-finite, oversized, or unsupported targets fail atomically. Engine callers
re-list after changes; the automation generation guard detects stale references before the edit.

## CLI and MCP

Both frontends use the same tools. `object_list` returns a document `generation` and items with
`kind` (`added`, `text`, `image`, or `graphic`), 1-based `index`, `type`, displayed `rect`, and
optional `text`. Treat those references as belonging to that generation and pass it back when
moving, resizing or deleting. `graphic_delete` and `graphic_resize` require `generation`; an
explicit `graphic` reference in `object_move` or `object_copy` requires it too, while other object
references accept it as an optional guard:

```json
[
  {"tool":"doc_open","args":{"path":"input.pdf"}},
  {"tool":"object_list","args":{"doc":1,"page":1}}
]
```

After choosing references from the returned list, use a move call like this in the same MCP
session. For a CLI script, include `doc_open` in that script before the move:

```json
[
  {"tool":"object_move","args":{
    "doc":1,"page":1,"generation":0,
    "objects":[{"kind":"text","index":1},{"kind":"image","index":1}],
    "offset":[24,18]
  }},
  {"tool":"doc_save","args":{"doc":1,"path":"moved.pdf"}}
]
```

`{"all": true}` instead of `objects` takes every item on the page, as ⌘A does. `object_copy` takes
the same references (with `cut: true` it deletes them afterwards, one undo step) and `object_paste
{doc, page}` pastes them, into the same or another open document, as the app does:

```json
[
  {"tool":"object_copy","args":{"doc":1,"page":1,"all":true}},
  {"tool":"object_paste","args":{"doc":2,"page":3}}
]
```

Use the actual generation and references from your document, rather than assuming these example
values. `offset` is in displayed points: positive x moves right, positive y moves down. The generation guard rejects a changed document before interpreting references; it is required
when a request includes a `graphic` reference. Re-list after any edit,
undo, redo, or save; there is no claim that an index persists across generations. A `graphic`
reference moves with the rest of the group. A graphic is resized or deleted with its own tools,
using the same generation guard:

```json
[
  {"tool":"graphic_resize","args":{
    "doc":1,"page":1,"generation":0,
    "index":3,"rect":[120,80,180,120]
  }},
  {"tool":"doc_save","args":{"doc":1,"path":"resized.pdf"}}
]
```

`object_list` adds `"graphicsOmitted": true` when the page's vector graphics could not be listed (they
could not be read, or there are more than the inventory takes); its text and images are still listed.
`all: true` in `object_move` and `object_copy` is refused for such a page, since the omitted graphics
would be left out: pass the `objects` from `object_list` instead. On a page that has inline vector
graphics, `all: true` includes them only with the `generation` from `object_list` and is refused
without it, so an existing script cannot start moving or deleting artwork; list the objects to leave
the artwork in place. `object_paste` of copied graphics
onto such a page is refused, as it would add artwork that could not be selected. When `object_paste`
commits pasted graphics outside the destination page crop that cannot be listed there, it reports
`placementLost` (the count), separately from `graphicsOmitted`, and sets `selectionLost` when pasted
artwork cannot be selected. The Desktop app shows a separate warning for the same placement loss.

`graphic_resize` takes the displayed box it should occupy, `[left, top, right, bottom]` in points
(positive width and height). `graphic_delete`, with the same `index` and `generation`, removes the
paths instead. `graphic_resize` fits the painted bounds to `rect`, while stroke widths and colours keep their size. A stale `generation`, an unknown reference or a refusal changes nothing. Run a script with
`pdfcraft-cli run --script steps.json --root DIR` or call these tools through the opt-in MCP
server.

`object_restack` moves one item by `kind`/`index` in the paint order,
using `direction` `front`, `forward`, `backward` or `back`; it changes no geometry. Give `objects`
(a list of `{kind, index}`) instead of `kind`/`index` to move a group together, keeping its order:

```json
[
  {"tool":"object_restack","args":{
    "doc":1,"page":1,"generation":0,
    "objects":[{"kind":"text","index":1},{"kind":"image","index":1}],
    "direction":"forward"
  }},
  {"tool":"doc_save","args":{"doc":1,"path":"restacked.pdf"}}
]
```

A single reference keeps the same shape as before:

```json
[
  {"tool":"object_restack","args":{
    "doc":1,"page":1,"generation":0,
    "kind":"text","index":1,"direction":"front"
  }},
  {"tool":"doc_save","args":{"doc":1,"path":"restacked.pdf"}}
]
```


Regression coverage: `crates/edit/src/tests.rs` (glyph bytes, neighbours, split streams, shared Forms,
rotated/cropped/UserUnit pages, graphic grouping, movement, resizing, restacking and refusals),
`crates/edit/src/objects/clip_tests.rs` (copies that render the same pixels, renamed resources,
hostile content), `crates/engine/src/tests.rs` and `crates/engine/src/object_clip_tests.rs`
(permissions, history, rendering, save/reopen, pastes into another document, cycles and the size
limit), `crates/automation/tests/it/automation.rs` (generation guards, hostile references,
copy/cut/paste tools), and `crates/ui-egui/tests/it/object_selection.rs` (real-shell selection,
graphics, gestures, ⌘A and the clipboard keys).
