# Moving a PDF tab to a window on macOS

Drag a document tab away from its strip and release it to move the live document into a
native PdfCraft window. File and the tab context menu also offer **Move Tab to New Window**;
the context menu is reachable with Shift+F10 on a focused tab. The UI control channel can
run the same registered command with `ui.command {"id":"file.detach_tab"}`.

The document stays in the shared engine. Unsaved edits, Undo/Redo, page, zoom, drafts and
recovery ownership move with it; no save or temporary PDF is needed. Split views of the
same document move together. Reopening its path activates its existing window, preserving
that window's live edits. The host retains the existing sixteen-window limit.

The process has one native menu bar. Its document list, enabled actions and menu clicks
follow the focused window, including after the original window closes. AppKit's Window
menu also lists the native windows. Command-W closes the current tab, or its empty window.
Command-Q, the Quit menu item and an operating-system Quit request ask each window's save
guard in turn. Quit keeps all windows and tabs open until the last decision. Cancel or a failed
save leaves them open, including tabs in windows already approved. A file saved in response
to a prompt stays saved. Closing the original window by itself leaves other windows running.

Opening another native window is refused while the framework cannot supply one, including
from full screen. Leave full screen and try again. If the original window enters full screen
with detached documents already open, PdfCraft leaves full screen before mounting their
windows again. Their views and unsaved work remain in memory during the transition; native
windows may be recreated. The app does not replace them with embedded document layers.

This reuses the shared document-window design proposed for Windows in
[#8747](https://github.com/storytold/pdfcraft/pull/8747) and extends it to the macOS desktop app.
It covers the macOS part of [#8889](https://github.com/storytold/pdfcraft/issues/8889).
[#5357](https://github.com/storytold/pdfcraft/pull/5357) separately proposes general
multi-viewport support. This change specifically moves live views between window-owned app
states while retaining one engine and its existing unsaved-work guards. Cross-window tab
transfers, saved window arrangements and support for Linux and the browser are outside this change.

The existing keyboard menu and standard command controls expose their names, roles and
enabled state through AccessKit. The regression tests cover focused-menu ownership with a
modeled native menu, continued menu dispatch after the original window closes, sequential
save guards and cancellation, and retaining views when native windows are unavailable.
Native pointer capture, mixed-DPI displays, AppKit fullscreen transitions, Apple Quit delivery
and VoiceOver still require testing on macOS. No source or installation of another app was
used, and no new assets, fonts, fixtures or dependencies are added.
