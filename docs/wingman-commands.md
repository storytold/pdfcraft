# Wingman command index — PDFCraft

[Guide](wingman.md) · [Command index](wingman-commands.md) · [Capability map](wingman-parity.md)

`before` is one-based: use `pageCount + 1` to append. Cropping uses PDF user-space bounds (y up); added images use displayed page points (y down). The catalog below names the model-facing functions; the active section and access mode determine which ones are offered on a turn.

## Organize

| Tool | Access and arguments |
| --- | --- |
| `page_crop` | Edit · `page:index rect:rect` |
| `page_resetCrop` | Edit · `page:index` |
| `page_mergeAttachment` | Edit · `before:index pages?:ids` |
| `page_insertBlank` | Edit · `before:index width:number height:number` |
| `page_delete` | Edit · `page:index` |
| `page_rotate` | Edit · `page:index degrees:integer` |
| `page_duplicate` | Edit · `page:index` |
| `page_move` | Edit · `page:index before:index` |

## Bookmarks

| Tool | Access and arguments |
| --- | --- |
| `bookmark_rename` | Edit · `path:ids title:string` |
| `bookmark_delete` | Edit · `path:ids` |
| `bookmark_add` | Edit · `page:index title:string` |
| `bookmark_list` | Read · `start?:index` |

## Comments

| Tool | Access and arguments |
| --- | --- |
| `comment_draw` | Edit · `page:index rect:rect kind:string text?:text` |
| `comment_status` | Edit · `page:index index:index status:string` |
| `comment_delete` | Edit · `page:index index:index` |
| `page_comments` | Read · `page:index start?:index` |
| `comment_create` | Edit · `page:index x:number y:number text:text` |
| `comment_edit` | Edit · `page:index index:index text:text` |
| `comment_reply` | Edit · `page:index index:index text:text` |

## Document

| Tool | Access and arguments |
| --- | --- |
| `pdf_attachment` | Read |
| `pdf_overview` | Read |
| `page_findText` | Read · `page:index query:string caseSensitive?:boolean wholeWords?:boolean` |
| `page_read` | Read · `page:index start?:index startChar?:index`. To continue, pass `next` as `start` and `nextChar` as `startChar`. Both offsets are zero-based. |

## Content

| Tool | Access and arguments |
| --- | --- |
| `page_addImage` | Edit · `page:index rect?:rect` |
| `page_addText` | Edit · `page:index rect:rect text:text size?:number bold?:boolean italic?:boolean align?:string` |
| `page_content` | Read · `page:index start?:index` |
| `page_sourceObjects` | Read · `page:index kind:string start?:index` |
| `page_editBlock` | Edit · `page:index index:index find:string text:text` |
| `page_editImage` | Edit · `page:index index:index mode:string rect?:rect degrees?:number` |
| `page_updateContent` | Edit · `page:index index:index rect?:rect text?:text` |
| `page_deleteContent` | Edit · `page:index index:index` |
| `page_replaceImage` | Edit · `page:index index:index` |

## Forms

| Tool | Access and arguments |
| --- | --- |
| `form_fields` | Read · `start?:index` |
| `form_add` | Edit · `page:index rect:rect kind:string name:string` |
| `form_fillText` | Edit · `name:string text:text` |
| `form_check` | Edit · `name:string checked:boolean` |
