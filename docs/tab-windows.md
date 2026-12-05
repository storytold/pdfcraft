# Moving a PDF tab to a window on Windows and Linux

Drag a document tab out of the window and release it to move the document into a native
PdfCraft window. Horizontal drags still reorder tabs; Escape cancels a drag. A small vertical
dead zone avoids opening a window during an imprecise reorder. Drops accepted by split view
retain their existing behavior.

The tab context menu and File menu also offer **Move Tab to New Window**. The tab menu is
reachable with Shift+F10 on the focused tab. These paths and the UI control channel's
`ui.command {"id":"file.detach_tab"}` run the same registered command. Without the native
window host, the command is disabled and automation refuses it.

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

Each window asks about its own unsaved work before closing. On Linux, **Quit** asks each
window in turn and exits the application only after all save guards finish; Cancel stops
the remaining quit. The OS close button still closes only its own document window. Closing the original window
leaves the other documents running. On Windows and X11 the original event loop stays hidden
until the last window closes; a subsequent file-open request can reveal it again. Wayland
cannot hide that window, so a remaining document window moves into it instead, retaining
its live document, view, dialogs and work in progress. Preferences
are shared, and reopening a session collects saved-file entries from the windows. Window
positions and arrangements are not restored across application restarts.
The host permits sixteen document windows, reserving the original window's slot while it is
hidden so reopening it cannot exceed that limit. At capacity the move command is disabled
and automation receives a refusal explaining the window limit.
Close detached windows before checking for or installing an application update, so a restart
cannot bypass another window's save guard.

Linux uses the same shared-engine document windows as Windows, including on X11 and Wayland.
The Wayland compositor chooses a new window's position; desktop drop coordinates are not
invented or sent as placement requests. Each detached Wayland window uses its own event-based
clipboard backend, following the backend selected for the running application.

On Linux, restore the main window from full screen before moving a tab; on Wayland also restore it
from maximized. Those states make the framework embed a document window instead of opening
a native one, so the move command refuses them and keeps the document in its source window.
If the main window enters one of those states while other document windows exist, PdfCraft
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
ownership, split views and close guards. Linux-specific tests cover compositor placement,
native-window refusal and restoration, clipboard transfers, and moving a remaining window
into the root while keeping its work and file intake. Native pointer capture, multi-monitor
DPI, Wayland compositor behavior and screen-reader output require tests on the actual platforms.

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
