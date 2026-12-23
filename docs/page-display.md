# Page display

> **Last updated:** 2026-12-23 · Viewer: right-to-left page order.

How pages are laid out in the viewer: a continuous strip without gaps between pages, and
two-page spreads read right to left for books bound on the right.

To read pages as a continuous strip, open **View → Page display**, choose **Single page**,
turn **Continuous scrolling** on, and turn **Show gaps between pages** off. The Page display
button on the viewer rail opens the same choices. The command palette also offers
**Show gaps between pages** as a toggle.

Hiding gaps joins the displayed page edges and removes page shadows. It does not crop or
change the PDF: white margins already in a page remain. Pages of different widths stay
centered. In two-page view, it removes both the gutter within a row and the gap between rows.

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

Revision history: 2026-10-17 — added local gapless-display controls and documentation.

In a side-by-side comparison, the gap setting applies to both panes. Changing it in
Organize Pages keeps your document scroll position when you return to the viewer.

## Right-to-left page order

For books bound on the right, turn on **View → Page display → Right-to-left page order** in
two-page view (also on the rail's Page display button and in the command palette). The earlier
page of each spread moves to the right, the mirror image of left to right. With **Show cover
page in two-page view** on, the cover sits alone on the left of the centre line; a last page on
its own is centred, as it is left to right. Left then turns to the next spread and Right to the
previous one (zoomed in past the window, an arrow scrolls across the spread first, and a turn
starts the new spread at the edge the arrow came from); Page Up, Page Down, Home and End keep
document order, and so do Next page and Previous page (Ctrl or Cmd with Right and Left). It is
a view setting and does not change the PDF. A file whose viewer preferences say it is bound on
the right (`/Direction /R2L`) opens with it on, also with **Always use my default zoom and page
layout** on. The UI control channel accepts `set key=rtl value=on` (two-page view only), and
`state` reports `active.rtl`.

Revision history: 2026-12-23 — added right-to-left page order and documentation.
