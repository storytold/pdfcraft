# Wingman

Enable **Show Wingman pane** in Preferences → General, then open Wingman from the mode toolbar with a PDF active.

Use `@document`, `@page`, or `@selection` to specify context. Ask for page text or comment threads, add a bookmark, place a sticky note, reply to a reviewer, or move, rotate or duplicate pages. Pages are numbered from 1; annotation indices start at 0. Sticky-note coordinates are PDF user-space points as reported by the page tool, not screen coordinates.

Content and page-image reads honor the PDF’s copy permissions. Edits use the same permission checks, view updates and undo history as manual edits. Scanned pages without a text layer do not yield editable lines.

For example: “Reply to the reviewer on @page and bookmark the page as Final review.”

Configure an endpoint using the pane’s configuration button. The app stores `wingman.json` in its own settings directory; a Nightly profile uses its own copy. Use read-only access for inspection, and switch to edit access to change the document. A visual request captures the document page or slide, never the desktop.

