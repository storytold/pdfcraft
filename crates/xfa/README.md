# pdfcraft-xfa

XFA forms (XFA 3.3, the template and layout parts). Layer L3; depends on `pdfcraft-cos` and
`pdfcraft-fonts` only.

A dynamic XFA form is a PDF shell around an XML template (`/AcroForm /XFA`): one placeholder page
("requires Adobe Reader") and `/NeedsRendering true`. Viewers without an XFA engine show the
placeholder. This crate reads the template, lays it out, and writes ordinary pages and AcroForm
fields into the document, so everything else in PdfCraft (rendering, filling, saving, printing,
the automation tools) works on it unchanged. The engine does this when it opens such a form,
and repeats layout after an edited multiline text field without a fixed height changes value.
This uses the final datasets after calculations, including on forms without scripts; pages
and widgets refresh together and undo/redo restores their layout. Text longer than a page
uses the existing page-text fallback: the full value remains in the datasets and is shown
across pages, with a warning that it can no longer be edited as a widget. Fixed-height fields
keep their geometry. If a value cannot be synchronized to the datasets, the engine reports
that warning and keeps the existing layout and accepted widget values.

## What it does

- **Packets** (`read_packets`): the XDP from one stream or the `(name, stream)` array; UTF-8
  and UTF-16; capped at 64 MB.
- **Template** (`parse`): subforms, areas, fields, draws, exclusion groups, page sets with
  page areas, content areas and media; measurements in mm, cm, in, pt and px; fonts, paragraphs,
  margins, borders (edge order rules), captions with reserves, check-button items, pictures,
  rich text (`exData` XHTML: paragraphs, `br`, bold/italic/underline/size spans, embedded fields),
  text-field limits (`text/maxChars` and `exData/maxLength`, carried into AcroForm `/MaxLen`),
  required fields and exclusion groups (`<validate nullTest="error">`), inline JPEG, PNG and GIF images, lines, rectangles, occurrences, `breakBefore`/`breakAfter`, overflow
  leaders, `columnWidths` and `colSpan`.
- **Prototypes** (`proto`, XFA 3.3 chapter 6, "Prototypes"): before parsing, every `use` and
  `usehref` reference into the same template is resolved and the template is written again
  with it merged in, so Designer style sheets (`usehref=".#som($template.#subform.styles.X)"`)
  give their fields and draws size, anchor, borders, fills, fonts and captions. The element's
  own attributes, content and children win; `id` and `name` are not inherited; children match
  by class and position, a matched prototype child being the prototype of the element's own;
  a `ui` widget or `value` kind and rich text are taken from the nearest layer that has one.
  References are `#id`, `#som(…)` (or `.#…`) and, for `use`, a SOM expression. Loops are cut
  where they close, chains merge at most 32 layers, nesting stops at 256 elements, a SOM
  expression longer than 1,024 bytes names nothing, SOM look-ups share a budget of 2 million
  elements, each element's reference is resolved once however many elements reach it,
  merging looks at no more than 64 million children, attributes and namespaces in all
  (prototype children that write nothing, such as `proto`, count too), and the written
  template may grow to 4 times its size (at least 1 MB, at most 64 MB). Past the nesting,
  look-up, merge or growth budget expanding fails as a whole: no partly written template is
  used, the template is read as it is written (unresolved), with one warning saying which
  budget. A cut loop or chain is a warning too.
- **Layout** (`layout`): positioned, `tb`, `lr-tb`/`rl-tb`, `table` and `row` layouts; a
  container without a width is as wide as its content; flow across content areas and pages with
  page masters chosen by occurrence; a table's header row repeats after a break; presence
  `hidden` takes no space, `invisible` takes space; repeating subforms get their initial
  instances, in flowed content and in a top-to-bottom container inside positioned content (a
  table in an area) alike; fields that compute the page number or count on layout show the numbers,
  and so do those that compute the sheet number (`sheet(this)+1`) or count, a sheet being a page on
  screen; an embedded (floating) field shows its value from the data, which is where a script's
  value goes (a repeating row's own instance, a page area's field under the area, a multi-select
  list's picks, a date in its display picture), and an event, reset (a hidden one without a
  widget included), typed value or pick that changes one lays the form out again;
  a field inside an exclusion group is not shown yet;
  a draw placed by position turns about its anchor (`rotate`: degrees counter-clockwise, a multiple
  of 90), as one item a page break doesn't cut, and its container grows to the box it stands in. A
  field, a subform or a draw in a flow doesn't turn. A
  caption without a font of its own is drawn in its field's font, and one naming only
  some font properties takes the rest from it (XFA 3.3, "Formatting Text That Appears as Fixed
  or Variable Content", p. 43); a field caption's paragraph
  is still the one around the field.
- **PDF** (`pdf::write_form`): pages with content streams in the standard 14 fonts (Arial and
  friends → Helvetica, Courier New → Courier, serif faces → Times; nothing is embedded), JPEG
  XObjects, and widgets: text (multi-line, max length, alignment), date (Acrobat's `AFDate`
  format action from the display picture, keystroke action from the edit picture), check boxes and radio groups (from
  `exclGroup`), push buttons with Reset / Print / Save As / URI actions recognised from their
  scripts, and signature fields, each named by its SOM path (`form1[0].page1[0].sign[0]`, as
  fields under one for each step above it) because other viewers lay a dynamic form out again
  and find a signature by that name. A box whose path, or a part of it, the file already gives
  another field keeps its own name, and a new layout keeps a signature a generated box holds. A field or exclusion group that must be filled in gets the `Required` flag (a radio
  group on its group field), which viewers outline when they highlight fields. Appearance streams are left empty for the forms layer to
  generate. Each field keeps its SOM path in `/PCSom`; the AcroForm gets `/PCXfaLayout` so a saved form is not laid out
  twice. The XFA packets stay, so Adobe's viewers keep rendering the form from them.

- **SOM numbers** (`numbering`, `Common::som_index`): same-named objects count up through
  unnamed subforms and areas, which add no path segment (XFA 3.3 ch. 3, "Transparent Nodes",
  pp. 94-95, Example 3.12), so two `verified` subforms, each in an unnamed subform of one
  container, are `verified[0]` and `verified[1]`, each with its own data node. The numbers are
  worked out once, when the template is read; the layout, the live form scripts run on, the Tab
  order, the data paths and the template look-ups all read them, and scripts (JavaScript and
  FormCalc) resolve names the same way (`form1.yes[1]` is the second `yes` of `form1`, through
  its unnamed subforms and areas). An unnamed exclusion group is `group[n]` to the layout and
  the Tab order, as it is to scripts. A repeating subform's later instances count on from its
  number, and the data nodes before it (a header row named as the rows) are not its instances.
  Numbers stop at 2^30. A document laid out before this numbering (a `/PCXfaLayout` mark
  without `/Numbering 2`) keeps the paths it was saved with: its template is numbered within
  each container, as it was then, so its values, `/PCXfaOverrides` keys and widget names land
  on the objects they did.

- **Data** (`data`): the `datasets` packet. On layout, a field takes its value from the data
  node at its data path: its SOM path without areas, which are named in SOM expressions but are
  not data scopes (`data_path`, as Adobe's viewers bind) (dates in ISO form, check and radio states by their on values), and a
  repeating subform or table row gets as many instances as the data has (in flowed and positioned
  containers alike), up to its `occur max` and at
  most 1 000 (`MAX_INSTANCES`, a work bound; the rows past it are left out with a layout
  warning). `write_datasets` merges the
  AcroForm fields' values (by `/PCSom`, or by the Designer field names of a static form) into
  the existing `xfa:data`: only the bound nodes' text changes and missing nodes are added, so
  unbound data, other namespaces, attributes and comments stay byte for byte. Values it can't
  write (a node holding structured content, absurd SOM indices, a packet that is neither UTF-8
  nor UTF-16) come back as warnings; UTF-16 packets are written back as UTF-16. `read_values`
  goes the other way, so a form filled here shows its values in Adobe's viewers and a form
  filled there shows them here. The engine does both: values on open (recorded in the
  document's warnings), the packet after every form edit.

Layout measures each container once per (node, width): width-less containers would otherwise
be measured exponentially often in their nesting. A measurement budget backs this up.

- **Scripts** (`script`): the live form as scripts see it (`form_tree`: the instance tree with
  values, presence and access, and the `ScriptEvent`s in document order, built within
  `MAX_FORM_NODES` objects and cut short, with `truncated` set, past that; `has_scripts` says
  whether a template has any, and the engine skips all of this for forms without), the presence
  and access overrides scripts make, rows added and removed in the data (`DataOp`s, applied to
  the in-memory `DataNode` while an event runs and written by `write_data_ops` as one rewrite of
  the datasets packet per event), and `rerender`, which lays the form out again from template,
  data and overrides. The scripts themselves run in the `js` crate's XFA object model; the
  engine runs initialize and calculate on open, change, exit, validate and calculate after a
  field changes, click for buttons, and preSign and postSign around signing a signature box
  (preSign first, so what it changes is signed too). Every generated copy of a page-master button resolves
  its own PDF field to the shared XFA click script, so clicking an early copy works as well
  as the last, including through `js_run` and after save/reopen.
  While this XFA layout is active, the engine does not
  initialize Acrobat JavaScript with the PDF container's document-level scripts (including
  non-XFA-viewer warnings). They stay available for inspection and saving; explicit console
  scripts and XFA messages still run. Static XFA keeps its document scripts.

  Private keys PdfCraft writes (other viewers ignore them):

  | Key | Where | Holds |
  | --- | --- | --- |
  | `/PCSom` | generated fields | the field's SOM path, so values go back to the data |
  | `/PCXfaLayout` | AcroForm | what laying out produced, so a saved form is not laid out again; `/Numbering 2` in it when same-named objects were numbered through unnamed subforms and areas (see Data) |
  | `/PCXfaOverrides` | AcroForm | `<< /Presence << /som (hidden) … >> /Access << /som (readOnly) … >> /Props 12 0 R >>`, the object `/Props` names being `<< /som << /border#0/fill#0/color#0@value (255,0,0) … >> … >>`: presence and access scripts set, by SOM path (instance 0 of a repeating subform stands for all), and the property changes scripts made to objects the template makes once (by the object's SOM path, then the property's path from it and the attribute, `=` in front for a copy of a drawn edge or corner; in an object of their own, as they can run to a megabyte, written over in place only when the document added it for them); applied to the template before every layout, so undo, save and reopen keep them. Adobe's viewers draw from the XFA packets and don't read it; at most 10 000 presence or access entries, and 10 000 property changes in 1 MiB (64 on one object, 16 KiB a value), are read, kept and written (a script's change past them is not kept: the console names one its object has no room for, one message says when the form has none, and the script that made it reads its own value until it ends, the next one the form's); an item list's entries are changed, never added. The object `/Props` names holds each path's dictionary and each value directly, as PdfCraft writes them: a reference inside it isn't followed, a value longer than any that is kept isn't decoded, and reading stops at twice the entries that may be kept. Entries a file holds past them, that a script couldn't make, named by a reference inside `/Props`, or kept by a SOM path that is not one object's the template makes once, aren't applied (a layout note says so) and stay in the file until the overrides are next written, by a script's change of a property, presence or access |
  | `/PCXfaDate` | generated date fields | `true`: text the field's date pattern doesn't read is kept, and shown, as typed rather than refused, as an XFA form keeps it; the forms layer reads it |
  | `/PCXfaNode` | generated fields above a signature field | `true`: the field names a step of the signature field's SOM path; a new layout replaces it with the fields it holds |
  | `/PCXfaClick` | generated push buttons | `true`: the template has a click script for this button. Such buttons carry no `/A`: XFA JavaScript is not Acrobat JavaScript, so it is never written as a `/S /JavaScript` action other viewers would run. PdfCraft finds the script by the field's `/PCSom` |

## API sketch

```rust
if pdfcraft_xfa::is_dynamic(&doc) {
    let report = pdfcraft_xfa::render_into(&mut doc)?;   // pages, fields, warnings
    for f in pdfcraft_forms::fields(&doc) { pdfcraft_forms::redraw_field(&mut doc, &f.name)?; }
}
let form = pdfcraft_xfa::layout_xml(template_xml)?;       // pages of items, for tests
```

## Deliberately not done (yet)

- **Data binding** is the default one only: explicit `bind ref` expressions, global binding and
  data descriptions are not followed (a data description is kept as written, not checked).
- **Scripting.** JavaScript (boa) and FormCalc (a native interpreter, `pdfcraft_js::formcalc`)
  share one object model, one set of effects and one set of budgets. FormCalc covers the
  language and the common built-ins (arithmetic, logical, string, date/time, financial, unit);
  not locale-aware pictures beyond simple number and date ones, or `Get`/`Post`/`Put` (refused).
  The object model covers what forms commonly use (`xfa.form`
  navigation and SOM resolution, `rawValue`, `presence`, `access`, instance managers,
  `xfa.host` messages, reset, print, focus and URLs, `xfa.layout` page and sheet numbers,
  `xfa.event`);
  property objects (`border`, `font`, `para`, `margin`, `ui` and its `oneOfChild`, `validate`,
  `calculate`, `occur`, `break`, `breakBefore`, `breakAfter`, `assist`, `format`, `bind`,
  `desc`, `extras`, `keep`, `caption` and a field's `items`), read as the template writes them
  (the parser keeps each object's property elements, shared by every instance and every
  script's snapshot) with the spec's defaults for what forms read, `getElement`,
  `isPropertySpecified`, `getAttribute`, and a node's `mandatory`, validation messages and
  colour shorthands. FormCalc reads and writes the same property objects (`$.font.fill.color.value`,
  `$.caption.value.text.value`, and a SOM string that runs into properties,
  `resolveNode("f.ui.#textEdit.border.fill.color")`). What a script writes to them takes effect
  (`restyle`) on an object the template makes once: each write is a property change of that
  object, kept in `/PCXfaOverrides /Props` and applied to the template before the layout; the
  property group it falls under is read again by the functions that read the template
  (`parse::restyle_from`), so the border, fill, edges and corners, font, paragraph, margins,
  the widget's border, multi-line, scrolling and check box shape, a choice list taking typed
  text, caption (font, reserve, label), item lists, the Required flag, tooltip, maxChars,
  pictures, the validation script's message and page breaks follow
  it. The rules a change must meet (paths, colours,
  measurements, whole numbers, sizes) are one crate, `pdfcraft-xfa-rules` (re-exported here as
  `prop_rules`), that this crate and `pdfcraft-js` both depend on, so a script never reads back a
  value the form drops. Same-named objects are numbered through unnamed subforms and areas,
  which add no path segment (XFA 3.3 ch. 3, "Transparent Nodes", pp. 94-95, Example 3.12): the
  numbers are worked out once, when the template is read (`numbering`, `Common::som_index`),
  and the layout, the live form scripts run on, the Tab order and the template look-ups all
  read them, so two `verified` subforms, each in an unnamed subform of one container, are
  `verified[0]` and `verified[1]` and keep a change each. Scripts resolve names the same way
  (`form1.yes[1]` is the second `yes` of `form1`, through its unnamed subforms and areas). A
  property change is kept only for an object the template makes once (`som_made_once`): its
  path starts at the root subform and each segment names one object that occurs once. So none
  is kept inside a subform that may repeat (a row's path names another row once one goes), for
  page-area content (each page laid out from the area has a copy), or at a SOM path several
  objects have: an unnamed subform, area or draw takes its parent's path, unnamed fields and
  exclusion groups of one container are each `…field[0]` or `…group[0]`, and the later
  instances of a named subform that may repeat count on from its number, which a same-named
  object after it in the template has too. A write to any of these is refused with a console
  note, by the script and by the form, which ask one record of the template (`SomPaths`), so a
  script never reads back a change the form won't keep; such a change a file holds is left out
  with a layout note. How often a subform occurs (`occur`) is read but not changed by scripts.
  Presence and access are kept by path alone, as they were: set through a path several objects
  have they are every object's that has it. Who owns which path is worked out once per
  template. Numbering starts again in a named area while what the area holds binds under the
  area's container (an area is no data scope), so a field in a named area and a same-named
  field beside the area have paths of their own and one data value. An unnamed exclusion group's buttons are named under `group[n]` by the layout and
  the Tab order, as scripts name them. An event's work
  doesn't grow with the changes the form already keeps: the template keeps (`memo`) the changes
  last read, with the object they came from, the property tree each changed object was given,
  and each field whose changes reach more than its tree (its validation, pictures or items), so
  the next event neither checks the changes one by one nor builds those trees or reads those
  fields again (two generations of each at most, each within 20,000 entries and 16 MiB, so a
  script that gives an object new values event after event doesn't grow it without end). A
  change makes at most what one object's budget allows; an item list's entries, outside that
  budget, are the template's, as a change sets an entry but never adds one, and the memo counts
  each copy of them.
  Not `xfa.template`, data descriptions, `xfa.connectionSet`, the choice-list methods
  (`addItem`, `clearItems`, `boundItem`; `selectedIndex` reads give a sink that accepts
  writes), a node's `value` as its value element, `traversal` and `overflow`, `execEvent`, or
  the change event per keystroke. Kept but not drawn: `assist.speak` (only the tooltip maps to
  `/TU`), barcode `dataLength` (barcodes are drawn as text), `keep` on a subform.
  Validate failures show their message and keep the value, as Acrobat does for scripts.
  A hidden instance of a repeating subform hides every instance (overrides apply to the template).
  A repeating subform shows what its data holds once the data holds any instance, else its
  `initial` count, and never fewer than one (`occur min="0"` still shows one row).
- **Script limits.** Forms run their scripts on open without being asked, so the engine bounds
  each event: a script's effects (values set again on the same object merge, the last wins;
  10 000 effects, 100 message boxes, 1 000 console lines per script and per event), its loop
  iterations (100 000 per call frame for initialize, calculate and validate, 1 000 000 for
  click and change), 2 000 scripts and 50 relayouts per event, and 3 s (open, changes) or 5 s
  (click) of scripts per event, after which the rest are skipped and reported. Only a click may
  print, save, open a link or move the focus; other events asking are noted in the console.
  All the scripts of one event (open, a change, a click) run on one thread, each in a fresh
  JavaScript context (or FormCalc interpreter) on a copy of the form as the engine holds it
  then: scripts share nothing, a script that fails halfway leaves nothing behind, and what a
  script changed reaches the next one only through the engine, which applies the effects and
  keeps its live form up to date in place for values (rebuilding it only when the structure
  changed). A form with hundreds of calculations runs them all well within the open budget,
  where each used to pay for a thread of its own and a rebuild of the whole form.
  What open-time scripts change is noted in the document's XFA warnings. Known gaps: the
  engine's loop limit is per call frame, so loops inside nested calls can run far longer; such
  a script is abandoned after 1 s (3 s for a click) on its thread, which keeps running until the
  engine's own limits end it, and the document's scripts are turned off. Memory a script
  allocates is not capped (the same holds for AcroForm JavaScript).
- **Static XFA forms** (`/NeedsRendering` absent, AcroForm fields present) keep their AcroForm;
  only their data is read and written. A form with no fields is also static when its `config`
  packet says `<dynamicRender>forbidden</dynamicRender>` (Designer's static PDF form): its pages
  are the form and are not laid out again (#3180). Without that, no fields means dynamic.
  The other way round, a form with fields is dynamic when its `config` packet says
  `<dynamicRender>required</dynamicRender>`: a viewer saved it with its pages drawn and only its
  signature boxes as fields, so its other fields live in the template. Once one of those boxes
  is signed it stays as saved, since laying it out would change the pages the signature covers.
- **Flattening and converting.** `strip` takes the XFA out of a document: the packets,
  `/NeedsRendering`, the layout mark, the overrides and the private keys on the fields. The
  engine calls it after flattening an XFA form's fields (so Adobe's viewers show the baked
  pages instead of laying the form out again from the template) and for "convert to a static
  form" (`xfa_to_static`), which keeps the laid-out pages and the fields with their values as
  an ordinary AcroForm that no viewer lays out again and whose scripts no longer run.
- **Field kinds.** Choice lists become combo boxes (editable with `textEntry`) or list boxes
  (`open="always"`, multi-select with `open="multiSelect"`), with the shown items and the saved
  values of `<items save="1">` as the options; the data holds saved values, several on
  separate lines. Password fields are password text fields. Signature fields are `/Sig` fields
  the app can sign. Image fields show the picture the data or template holds (JPEG, PNG, GIF)
  and are buttons that pick a new one, kept in the data as base64 with its `xfa:contentType`
  (`write_data_image`); barcode fields show their value as text, not as bars.
- **Data files.** `export_data` writes the data as Acrobat's Export Data does: an XML document
  holding the data alone (the form's root data node at the root, its namespaces declared) or
  an XDP holding the whole datasets and a reference to the PDF. `import_data` takes an XDP, a
  datasets or data element, or a data document whose root is the form's root data node, and
  makes it the form's whole data, keeping the rest of the datasets (data descriptions). The
  file's data is held as a tree and written with the packet's own namespace prefix, never as
  the file's markup, and every rewrite of the packet is parsed back before it is written; the
  engine then lays a dynamic form out again from it and runs its calculations.
- **Prototypes in other documents** (`usehref="file.xdp#…"`) are not followed: that would
  mean reading files or the network on opening a form. The reference is left out with a
  warning. SOM references cover names, `#class` and `[n]`, not `[*]`, `..` or relative forms;
  traversal declarations are merged like other children, not knitted together as "Resolving
  Prototypes with Traversals" describes.
- Missing: `keep` constraints, `subformSet` relations, `rl-tb` is mirrored `lr-tb`, font
  metrics are the approximate Helvetica ones, and line heights are 1.15 × size.
- Acrobat cannot be an oracle here (clean-room rules): layout follows the specification, and
  fidelity has been checked by eye on real government forms, not pixel-compared.
