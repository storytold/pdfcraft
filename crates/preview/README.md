# pdfcraft-preview

First-page preview of PDF files in the Windows File Explorer preview pane (#3207).

- [`render_page_fit`] (every platform) renders a document's first page, fitted into a bounded
  rectangle, onto white, as top-down BGRA pixels. It never panics. Rendering is local to this
  crate so the preview DLL does not link `pdfcraft_thumbnails` (duplicate COM exports).
- On Windows the crate also builds `pdfcraft_preview.dll`, an `IPreviewHandler` that Explorer and
  other preview hosts load for files whose type is `PdfCraft.Document`, so PDFs show their first
  page in the preview pane while PdfCraft is the default PDF app. The MSI registers it under HKMU
  (per-user or per-machine, following the install), consistent with the thumbnail handler
  (`packaging/windows/pdfcraft.wxs`). Per machine is the tested registration; per-user activation in
  File Explorer varies between machines, and Outlook needs per machine (see below):

  ```
  HKMU\Software\Classes\CLSID\{C31A5F44-7E02-4D9A-A1B3-8F2E6D4C0A91}
      (default) = PdfCraft PDF preview
      AppID = {6d2b5079-2f0b-48dd-ab7f-97cec514d30b}   (prevhost.exe; the x86 MSI on 64-bit
                                                        Windows writes {534A1E02-D58F-44f0-B58B-36CBED287C7C},
                                                        the 32-bit prevhost.exe)
  HKMU\Software\Classes\CLSID\{C31A5F44-7E02-4D9A-A1B3-8F2E6D4C0A91}\InprocServer32
      (default) = …\pdfcraft_preview.dll, ThreadingModel = Apartment
  HKMU\Software\Classes\PdfCraft.Document\ShellEx\{8895b1c6-b41f-4c1c-a562-0d564250836f}
      (default) = {C31A5F44-7E02-4D9A-A1B3-8F2E6D4C0A91}
  HKMU\Software\Microsoft\Windows\CurrentVersion\PreviewHandlers
      {C31A5F44-7E02-4D9A-A1B3-8F2E6D4C0A91} = PdfCraft PDF preview
  ```

  Preview hosts (File Explorer, Outlook) create the handler out of process: COM starts the
  surrogate the class's `AppID` names, Windows' own `prevhost.exe`, which loads the DLL from
  `InprocServer32` (learn.microsoft.com, "How to Register a Preview Handler"). The `AppID` keys
  themselves belong to Windows; the MSI only points at them.

macOS Quick Look and Linux file managers use their own preview mechanisms; there the crate is only
linked for shared tests of the rendering helper.

Outlook lists only preview handlers registered per machine (the `PreviewHandlers` value under
`HKLM\Software\Microsoft\Windows\CurrentVersion`): Outlook's attachment preview does not offer
a handler installed per user. In File Explorer a per-user registration worked on some test machines
and did not activate on another, so per machine is the tested registration.

The page is shown in a window of the handler's own (class `PdfCraftPreviewPane`), a child of the
host's window, owned by one preview thread per process with its own message loop. The COM calls
only queue work for that thread and return at once, so rendering never blocks the host, and the
window paints itself from `WM_PAINT`, so the page survives the host's repaints. File Explorer
passes an empty rectangle to `SetWindow` and sizes its pane only after `DoPreview`; the window then
takes the host's size, or waits for `SetRect`. `SetRect` moves and re-renders the window, a new
`SetWindow` moves it into the new host, and `Unload` or the last release destroys it.

This is one of two crates where `unsafe` is allowed (the other is `pdfcraft-thumbnails`), and only
in `src/windows.rs`: a COM server's exported entry points take raw pointers, and the page is painted
through GDI.
