# Moving a PDF tab to a window on Windows and Linux (X11)

Drag a document tab out of the window and release it to move the document into a native
PdfCraft window. Horizontal drags still reorder tabs; Escape cancels a drag. A small vertical
dead zone avoids opening a window during an imprecise reorder. Drops accepted by split view
retain their existing behavior.

The tab context menu and File menu also offer **Move Tab to New Window**. The tab menu is
reachable with Shift+F10 on the focused tab. These paths and the UI control channel's
`ui.command {"id":"file.detach_tab"}` run the same registered command. The command is not
registered outside Windows and Linux. It is disabled without the native window host or
when running with a native Wayland backend.
On mixed-DPI desktops the final placement uses the new window’s reported scale.

The live document moves without saving, temporary files or reparsing. Page, zoom, unsaved
edits, Undo/Redo, uncommitted view state, pinned state and recovery safeguards stay with it.
When split view shows the same document twice, both views move together. The new window
starts outside any tab group from the source window.

Opening an already-open file again brings its owning window forward, including a minimized
window, without opening a second copy from disk. A destination or tool requested with that
open runs on the existing document in its window.
Requests for the same file while it is still loading, including a pending password prompt,
join the existing open across windows instead of starting another read. The requested
destination, display settings and tool stay with the owning window.
Links to another PDF and links to an embedded PDF also use the existing view. Reverting the
parent PDF keeps the identities of its saved attachments. A new attachment cannot take over
the view of a discarded attachment just because the PDF reused its object number.

Each window asks about its own unsaved work before closing. Closing the original window
leaves the other windows running; the original event loop stays hidden until the last window
closes. Opening a file or choosing Combine from Explorer can show the original window again.
Preferences are shared, while each window keeps its current redaction and Fill & Sign choices.
Quit asks about unsaved work in every window, including text still being edited in another
pane. Cancelling leaves the windows and their tabs open. Session restore collects saved files
from the windows open when Quit begins. Windows closed individually before Quit stay closed.
The original window retains its usual placement. Detached windows reopen as tabs.

After repeated internal errors in a detached window, **Try again** resumes the document
view. **Close** uses the usual save prompt. Other windows can still be used.

The UI control channel describes and drives the original window. Its synthetic input does
not follow OS focus into a detached window. When `ui.open` needs to switch tabs, the reply
reports `pending: true` until the requested tab is selected. A dialog such as Export keeps
its original tab active. After dismissal, check `ui.state.active.doc` before sending a
command. Reopening the selected tab reports `focused: true`.

The host permits sixteen document windows, reserving the original window's slot while it is
hidden so reopening it cannot exceed that limit. At capacity the move command is disabled
and automation receives a refusal explaining the window limit.
Close detached windows before checking for or installing an application update, so a restart
cannot bypass another window's save guard.

On Linux, detaching is available when PdfCraft runs with the X11 backend (including XWayland).
It is not available with the native Wayland backend: a compositor can suspend frame callbacks
for the main window, which would leave the detached windows unresponsive.

On X11, exit full screen before moving a tab. Full screen makes the framework embed a document
window instead of opening a native one, so the move command refuses it and keeps the document
in its source window. If the main window enters full screen while other document windows exist, PdfCraft
restores it and announces why. The document windows resume when the window system confirms
the restored state; their native windows may be recreated during this transition, while
their documents and edits remain in memory. An integration without native viewport support
also refuses the move instead of reporting an embedded layer as a new document window.

macOS and the browser keep their current lifecycle. Moving tabs between existing windows is
not part of this change.

## Implementation and accessibility

The tab list uses the existing craft-ui `TabStrip::tear_off` gesture, including its drag badge,
reordering, keyboard context menu and cancellation. `DocumentWindow` supplies native window
placement, focus, frame and close requests. The app retains one shared engine, file watcher
and autosave timer, lending them to each window's sequential pass. Documents and their
histories stay in memory. Watch notifications wait for the window that owns the affected view.

The menu alternative provides the action without dragging. Standard menu items expose their
names, roles and enabled state through AccessKit. Each native window exposes its document
title. Automated tests cover the keyboard menu, drag cancellation, reordering, document
ownership, split views and close guards. Linux-specific tests cover X11 placement, native-window
refusal and restoration, and that detaching is refused on Wayland without moving the document.
Native pointer capture, multi-monitor DPI, and screen-reader output require tests on the actual
platforms.

## Sources and scope

Behavior follows the operator's requested workflow and the existing PdfCraft request
[#1683](https://github.com/storytold/pdfcraft/issues/1683) and
[#8889](https://github.com/storytold/pdfcraft/issues/8889). Linux support extends the live-document
window host proposed in [#8747](https://github.com/storytold/pdfcraft/pull/8747), which it depends on.
The general viewport proposal [#5357](https://github.com/storytold/pdfcraft/pull/5357) is separate;
this extension keeps the existing shared engine and unsaved in-memory documents.
The earlier Windows proposal
[#3753](https://github.com/storytold/pdfcraft/pull/3753) by durtyrobbin informed the lifecycle
requirements. This implementation uses the current shared framework and retains one engine;
it does not import that proposal's obsolete UI. The operator requested an upstream pull
request for this narrower implementation; cross-window transfers and page arrangement from
the earlier proposal remain outside its scope. No other application's source or installation
was used. Test PDFs are generated by PdfCraft's existing blank-document creator, from the
synthetic dimensions in the tests; no assets, fonts, fixtures or dependencies are added.
