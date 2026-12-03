# Wingman capability map — PDFCraft

[Guide](wingman.md) · [Command index](wingman-commands.md) · [Capability map](wingman-parity.md)

**Live references:** `@document`, `@page`, `@selection`, `@attachment`. Type a reference in the composer to include it in the request.

| Editor workflow | What Wingman can do | Relevant tools |
| --- | --- | --- |
| Organize pages | Describe a local attachment, insert selected source pages or create a blank page. | `pdf_attachment`, `page_mergeAttachment`, `page_insertBlank` |
| Page boxes and content | Crop an existing page, place an attached picture or add text. | `page_crop`, `page_addImage`, `page_addText` |
| Review | Inspect bookmarks and change review state using stable paths and page indices. | `bookmark_list`, `comment_status` |
| Scanned pages | Choose an image-capable agent and approve the rendered page for transcription. The result is text in the conversation, not an OCR layer in the PDF. | Editor UI |

**Try it:** “Attach a second PDF, inspect its page count, and insert its second page before page 3. Use Undo to remove the inserted page.”

## Maintaining the contract

From this checkout, run `cargo test --locked -p pdfcraft-ui-egui --lib wingman`. The parity fixture compares this editor’s advertised tools with the command index and checks the documented access classifications. Update both when deliberately changing the contract. No provider, credentials, or sibling checkout is needed for the fixture.
