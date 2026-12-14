//! Drawable queue depth for the root AppKit window.

#[derive(Default)]
pub(crate) struct MetalFullscreen {
    fullscreen: bool,
    raised_latency: bool,
}

impl MetalFullscreen {
    #[cfg(target_os = "macos")]
    pub(super) fn apply(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let Some(fullscreen) = ctx.input(|i| i.viewport().fullscreen) else { return };
        if self.fullscreen == fullscreen {
            return;
        }
        let Some(mut surface) = frame.wgpu_surface_config() else {
            self.fullscreen = fullscreen;
            return;
        };
        let latency = surface.desired_maximum_frame_latency;
        if let Some(depth) = self.next_latency(Some(fullscreen), latency, || {
            frame.wgpu_render_state().is_some_and(|state| state.adapter.get_info().backend == eframe::wgpu::Backend::Metal)
        }) {
            surface.desired_maximum_frame_latency = Some(depth);
            frame.set_wgpu_surface_config(surface);
        }
    }

    fn next_latency(&mut self, fullscreen: Option<bool>, latency: Option<u32>, is_metal: impl FnOnce() -> bool) -> Option<u32> {
        let fullscreen = fullscreen?;
        if self.fullscreen == fullscreen {
            return None;
        }
        self.fullscreen = fullscreen;
        if fullscreen {
            // With two CAMetalLayer drawables, nextDrawable can wait for the compositor
            // to return the previous frame. Allow a third while in native fullscreen.
            self.raised_latency = latency == Some(1) && is_metal();
            self.raised_latency.then_some(2)
        } else {
            (std::mem::take(&mut self.raised_latency) && latency == Some(2)).then_some(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_fullscreen_uses_a_third_metal_drawable_then_restores_windowed_latency() {
        let mut state = MetalFullscreen::default();
        assert_eq!(state.next_latency(Some(false), Some(1), || true), None);
        assert_eq!(state.next_latency(Some(true), Some(1), || true), Some(2));
        assert_eq!(state.next_latency(None, Some(2), || true), None);
        assert_eq!(state.next_latency(Some(true), Some(2), || true), None);
        assert_eq!(state.next_latency(Some(false), Some(2), || true), Some(1));
        for (latency, metal) in [(Some(2), true), (None, true), (Some(1), false)] {
            assert_eq!(state.next_latency(Some(true), latency, || metal), None);
            assert_eq!(state.next_latency(Some(false), latency, || metal), None);
        }
    }
}
