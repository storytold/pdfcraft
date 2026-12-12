# Continuous page display

> **Last updated:** 2026-12-12

To read pages as a continuous strip, open **View → Page display**, choose **Single page**,
turn **Continuous scrolling** on, and turn **Show gaps between pages** off. The Page display
button on the viewer rail opens the same choices. The command palette also offers
**Show gaps between pages** as a toggle.

Hiding gaps joins the displayed page edges and removes page shadows. It does not crop or
change the PDF: white margins already in a page remain. Pages of different widths stay
centered. In two-page view, it removes both the gutter within a row and the gap between rows.

For a document with different page sizes, choose **View → Page display → Equal page widths**.
Each page keeps its proportions and appears as wide as the widest page in the current rotation.
You can still zoom in and out. Switch the option off to return to the pages’ relative sizes.
The setting affects only the active view. The PDF and its print dimensions stay the same.

For future documents, open **Preferences → Documents and view** and uncheck
**Show gaps between pages**. This default survives a restart. Existing documents retain their
current view; the per-document toggle does not change the preference for future documents.

Desktop launch options:

```sh
pdfcraft --layout continuous --page-gaps off document.pdf
pdfcraft --default-page-gaps off
```

The opt-in UI control channel accepts `set key=page-gaps value=off` for the active document
and `set key=default-page-gaps value=off` for future documents. Its `command` method accepts
`id=view.page_gaps`, and `state` reports `active.page_gaps` and `active.continuous`.

The control channel also accepts `set key=equal-page-widths value=on` or `off`.
Its `state` response reports `active.equal_page_widths`.

Revision history: 2026-10-17 — added local gapless-display controls and documentation.

In a side-by-side comparison, the gap setting applies to both panes. Changing it in
Organize Pages keeps your document scroll position when you return to the viewer.
