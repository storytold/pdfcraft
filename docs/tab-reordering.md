# Tab movement commands and cancellation

PdfCraft's shared tab strip handles drag placement, insertion feedback, overflow scrolling, and keyboard navigation. Move Tab Left and Move Tab Right add non-drag ways to reorder the active document from the command palette or to move the specific tab named by its context menu. Moves stay within the tab's pane and pinned partition. They preserve the active view and document state.

Escape cancels an in-progress reorder. Focus loss or opening a modal also cancels it, and a canceled release cannot reorder tabs or drop one into another pane. The cancellation latch clears on release so the next drag works normally.

The implementation uses the existing `move_tab_in_strip` path. It does not reopen documents or change PDF contents. The command palette exposes the active-tab commands to the authenticated UI control channel.

## Accessibility

The existing tab strip remains keyboard navigable. The move commands are available from the command palette and tab context menu, so moving a tab does not require dragging. The added tests cover command movement and Escape cancellation in the egui test harness. They do not establish screen-reader behavior on native platforms.
