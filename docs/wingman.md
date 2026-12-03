# Wingman

[Command index](wingman-commands.md) · [Capability map](wingman-parity.md)

Wingman is available in the native desktop app. Web builds do not show the **Show Wingman pane** setting.

Enable **Show Wingman pane** in Preferences → General, then select the labeled **Wingman** tile at the right of the mode toolbar. You can configure a model and chat from Home; opening a PDF makes its page and editing tools available. Drag the pane’s left edge to resize it.

Use `@document`, `@page`, or `@selection` to specify context. Ask to find a phrase on a page (optionally case-sensitive or whole words), read page text or comment threads, add a bookmark, place a sticky note, reply to a reviewer, or move, rotate or duplicate pages. Pages are numbered from 1; annotation indices start at 0. Sticky-note coordinates are PDF user-space points as reported by the page tool, not screen coordinates.

Content and page-image reads honor the PDF’s copy permissions. Edits use the same permission checks, view updates and undo history as manual edits. Scanned pages without a text layer do not yield editable lines.

For example: “Reply to the reviewer on @page and bookmark the page as Final review.”

Configure an endpoint using the pane’s configuration button. The app stores `wingman.json` in its own settings directory; a Nightly profile uses its own copy. Use read-only access for inspection, and switch to edit access to change the document. A visual request captures the document page or slide, never the desktop.

**Attach PDF or image…** selects a local PDF or a picture supported by PdfCraft’s image importer. Ask to insert source pages before a numbered page, append them at the end, or place a picture inside displayed page coordinates. Wingman uses the same merge, edit permissions and undo stack as Organize Pages. For scans, use an agent with images and tool calling enabled and approve a preview of a named page for transcription. This returns text to chat; it does not silently create a searchable text layer. Original text blocks and images can be inspected and edited independently of added content. Forms, added content, bookmarks, page boxes and review annotations have their own editing tools.

## Connection and access

**Open JSON** opens this profile’s `wingman.json`. Configure a chat-completions endpoint, then reload the models or choose **Find models**. Chat only sends no tools. Read only allows inspections; Read / write adds document edits. Read / write / MCP also makes explicitly connected external tools available. **Ask every time** is the initial approval policy. External actions do not become document Undo steps.

Type `@` for this editor’s context choices or `/help` for references. Use the arrow keys to select a suggestion, Tab to accept it, or Escape to dismiss it. In the composer, Ctrl+O toggles tool detail and Ctrl+T toggles reasoning. Use `/compact` to summarize earlier exchanges. **New chat** archives the current conversation for this session.
