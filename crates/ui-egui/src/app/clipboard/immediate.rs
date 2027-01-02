//! Bridge RequestPaste for eframe's immediate document viewports.
//! The regular root and Wayland paths remain owned by eframe.

use std::sync::{Arc, Mutex};

use craft::platform::clipboard::{Clipboard, SystemClipboard};
use egui::{Context, Event, FullOutput, Id, Plugin, RawInput, ViewportClass, ViewportCommand, ViewportId};

pub(in crate::app) fn install(ctx: &Context) {
    ctx.add_plugin(ImmediatePaste { pending: None, clipboard: Mutex::new(Clipboard::new(SystemClipboard::new())) });
}

pub(in crate::app) fn mark_document(ctx: &Context) {
    let viewport = ctx.viewport_id();
    if viewport != ViewportId::ROOT {
        ctx.data_mut(|data| data.insert_temp(document_id(viewport), true));
    }
}

fn document_id(viewport: ViewportId) -> Id {
    Id::unique(("pdfcraft-immediate-paste", viewport))
}

struct ImmediatePaste {
    pending: Option<ViewportId>,
    clipboard: Mutex<Clipboard>,
}

impl Plugin for ImmediatePaste {
    fn debug_name(&self) -> &'static str {
        "pdfcraft.immediate_paste"
    }

    fn output_hook(&mut self, ctx: &Context, output: &mut FullOutput) {
        for (&viewport, frame) in &mut output.viewport_output {
            if frame.class != ViewportClass::Immediate || !ctx.data(|data| data.get_temp(document_id(viewport)).unwrap_or(false)) {
                continue;
            }
            let has_paste = frame.commands.iter().any(|command| matches!(command, ViewportCommand::RequestPaste));
            if has_paste {
                frame.commands.retain(|command| !matches!(command, ViewportCommand::RequestPaste));
                self.pending = Some(viewport);
                ctx.request_repaint_of(viewport);
            }
        }
    }

    fn input_hook(&mut self, _ctx: &Context, input: &mut RawInput) {
        if self.pending != Some(input.viewport_id) {
            if input.events.iter().any(|event| matches!(event, Event::WindowFocused(true))) {
                self.pending = None;
            }
            return;
        }
        self.pending = None;
        if !input.focused
            || input.viewports.get(&input.viewport_id).is_some_and(|viewport| viewport.close_requested())
            || input.events.iter().any(|event| {
                matches!(
                    event,
                    Event::Paste(_)
                        | Event::PasteImage(_)
                        | Event::WindowFocused(false)
                        | Event::PointerButton { pressed: true, .. }
                        | Event::Key { key: egui::Key::Tab, pressed: true, .. }
                )
            })
        {
            return;
        }

        // Match egui-winit's non-Wayland priority and keep Craft's size limits.
        let clipboard = self.clipboard.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(text) = clipboard.read_text().ok().flatten().filter(|text| !text.is_empty()) {
            input.events.push(Event::Paste(text.replace("\r\n", "\n")));
        } else if let Some(image) = clipboard.read_image().ok().flatten().as_ref().and_then(super::color_image) {
            input.events.push(Event::PasteImage(Arc::new(image)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::platform::clipboard::MemoryClipboard;

    #[test]
    fn empty_alternate_text_does_not_hide_a_pasted_image_or_duplicate_native_paste() {
        use craft::platform::clipboard::{ClipboardImage, Flavor};

        let ctx = Context::default();
        let viewport = ViewportId::from_hash_of("image recipient");
        let mut clipboard = Clipboard::new(MemoryClipboard::default());
        let image = ClipboardImage { width: 2, height: 1, rgba: vec![255, 0, 0, 255, 0, 0, 255, 255] };
        let written = clipboard.write(&[Flavor::text(""), Flavor::rgba8(&image)]).unwrap();
        assert!(matches!(written, craft::platform::clipboard::Written::Written));
        let mut bridge = ImmediatePaste { pending: Some(viewport), clipboard: Mutex::new(clipboard) };
        let mut child = RawInput { viewport_id: viewport, focused: true, ..Default::default() };
        bridge.input_hook(&ctx, &mut child);
        assert!(matches!(child.events.as_slice(), [Event::PasteImage(image)] if image.size == [2, 1]));
        bridge.pending = Some(viewport);
        bridge.input_hook(&ctx, &mut child);
        assert_eq!(child.events.len(), 1);
        child.events.clear();
        bridge.input_hook(&ctx, &mut child);
        assert!(child.events.is_empty());
    }

    #[test]
    fn immediate_menu_paste_is_delivered_once_to_the_focused_child() {
        let ctx = Context::default();
        let viewport = ViewportId::from_hash_of("child");
        ctx.data_mut(|data| data.insert_temp(document_id(viewport), true));
        let mut clipboard = Clipboard::new(MemoryClipboard::default());
        assert!(matches!(clipboard.write_text("first\r\nsecond").unwrap(), craft::platform::clipboard::Written::Written));
        let mut bridge = ImmediatePaste { pending: None, clipboard: Mutex::new(clipboard) };
        let mut output = FullOutput::default();
        output.viewport_output.insert(
            viewport,
            egui::ViewportOutput {
                parent: ViewportId::ROOT,
                class: ViewportClass::Immediate,
                builder: Default::default(),
                viewport_ui_cb: None,
                commands: vec![ViewportCommand::RequestPaste],
                repaint_delay: Default::default(),
            },
        );

        bridge.output_hook(&ctx, &mut output);
        assert!(output.viewport_output[&viewport].commands.is_empty());
        let mut root = RawInput { focused: true, ..Default::default() };
        bridge.input_hook(&ctx, &mut root);
        assert!(root.events.is_empty());

        let mut child = RawInput { viewport_id: viewport, focused: true, ..Default::default() };
        bridge.input_hook(&ctx, &mut child);
        assert!(matches!(child.events.as_slice(), [Event::Paste(text)] if text == "first\nsecond"));
        child.events.clear();
        bridge.input_hook(&ctx, &mut child);
        assert!(child.events.is_empty());
    }
}
