# Wingman

Enable **Show Wingman pane** in Preferences → General, then open Wingman from the mode toolbar with a PDF active.

Use `@document`, `@page`, or `@selection` to specify context. Ask for page text or comment threads, add a bookmark, place a sticky note, reply to a reviewer, or move, rotate or duplicate pages. Pages are numbered from 1; annotation indices start at 0. Sticky-note coordinates are PDF user-space points as reported by the page tool, not screen coordinates.

Content and page-image reads honor the PDF’s copy permissions. Edits use the same permission checks, view updates and undo history as manual edits. Scanned pages without a text layer do not yield editable lines.

For example: “Reply to the reviewer on @page and bookmark the page as Final review.”

Configure an endpoint using the pane’s configuration button. The app stores `wingman.json` in its own settings directory; a Nightly profile uses its own copy. Use read-only access for inspection, and switch to edit access to change the document. A visual request captures the document page or slide, never the desktop.

**Attach PDF or image…** selects a local PDF, PNG or JPEG. Ask to insert source pages before a numbered page, append them at the end, or place a picture inside displayed page coordinates. Wingman uses the same merge, edit permissions and undo stack as Organize Pages. For scans, use an agent with images and tool calling enabled and approve a preview of a named page for transcription. This returns text to chat; it does not silently create a searchable text layer. Original text blocks and images can be inspected and edited independently of added content. Forms, added content, bookmarks, page boxes and review annotations have their own editing tools.
