//! The order in which the desktop app tries renderers at start-up.
//!
//! `run` starts one renderer and returns when the window closes, or at once with the error that
//! stopped it, so a fake can stand in for it.

use super::{RendererChoice, retry_with_gl};
use eframe::Renderer::{Glow, Wgpu};

/// Which adapters a wgpu run may choose from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Adapters {
    All,
    /// Without software adapters.
    Hardware,
    /// Software adapters alone when there are any, otherwise all. The GPU has already failed by
    /// then, and one with only OpenGL would be ranked above the software adapter and declined.
    Software,
}

impl Adapters {
    /// Whether an adapter may be chosen, given whether any of them draws in software.
    pub(crate) fn allows(self, software: bool, any_software: bool) -> bool {
        match self {
            Self::All => true,
            Self::Hardware => !software,
            Self::Software => software || !any_software,
        }
    }
}

/// Whether the first wgpu run leaves out software adapters (Windows' WARP). They start, but draw
/// and present the whole window on the processor, so a machine whose GPU has only an OpenGL
/// driver is faster on native OpenGL. `WGPU_POWER_PREF` hands the choice to wgpu, which this
/// cannot filter.
pub(crate) fn hardware_first(choice: RendererChoice, windows: bool, power_chosen: bool) -> bool {
    windows && choice == RendererChoice::Auto && !power_chosen
}

/// Runs the renderers in order until one starts.
///
/// - `PDFCRAFT_RENDERER=gl`: OpenGL only. `wgpu`: wgpu only.
/// - Automatic: wgpu, then native OpenGL when wgpu could not start.
/// - Automatic and `hardware_first`: wgpu without software adapters, then native OpenGL, then
///   wgpu on a software adapter, when OpenGL could not start either. When that fails too, the
///   error returned is OpenGL's, if it gave one: it is about the machine's own graphics driver.
///
/// A renderer that fails after the app was created is never retried. In the hardware-first order,
/// a panic while OpenGL starts (eframe expects a matching GL config, and a machine with only
/// Windows' generic OpenGL 1.1 offers none) counts as a failure to start, not a crash. Elsewhere
/// OpenGL's result, error or panic, is returned unchanged.
pub(crate) fn run_ladder(
    choice: RendererChoice,
    hardware_first: bool,
    started: impl Fn() -> bool,
    mut run: impl FnMut(eframe::Renderer, Adapters) -> eframe::Result,
) -> eframe::Result {
    if choice == RendererChoice::Gl {
        return run(Glow, Adapters::All);
    }
    match run(Wgpu, first_adapters(hardware_first)) {
        Err(e @ eframe::Error::Wgpu(_)) if retry_with_gl(choice, started()) => {
            if hardware_first {
                log::warn!(
                    "the GPU renderer (wgpu) found no hardware GPU that can draw to the window: {e}. Trying native OpenGL before a software adapter."
                );
            } else {
                // Old or unusual GPUs and drivers (#461, #435, #392) can't give wgpu a device; OpenGL
                // usually still works there, so that's better than quitting.
                log::error!("the GPU renderer (wgpu) didn't start: {e}. Starting with OpenGL instead; set PDFCRAFT_RENDERER=gl to skip wgpu.");
            }
        }
        result => return result,
    }
    if !hardware_first {
        return run(Glow, Adapters::All);
    }
    let opengl = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(Glow, Adapters::All)));
    let (failure, opengl_error) = match opengl {
        Ok(Err(e @ (eframe::Error::Glutin(_) | eframe::Error::NoGlutinConfigs(..) | eframe::Error::OpenGL(_)))) if !started() => {
            (e.to_string(), Some(e))
        }
        Ok(result) => return result,
        Err(payload) if started() => std::panic::resume_unwind(payload),
        Err(payload) => (format!("it panicked: {}", panic_message(payload.as_ref())), None),
    };
    log::warn!("native OpenGL didn't start: {failure}. Trying wgpu on a software adapter.");
    match run(Wgpu, Adapters::Software) {
        Err(e @ eframe::Error::Wgpu(_)) if !started() => {
            log::error!("wgpu didn't start on a software adapter either: {e}");
            Err(opengl_error.unwrap_or(e))
        }
        result => result,
    }
}

/// The adapters of the first wgpu run.
pub(crate) fn first_adapters(hardware_first: bool) -> Adapters {
    if hardware_first { Adapters::Hardware } else { Adapters::All }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> &str {
    payload.downcast_ref::<&str>().copied().or_else(|| payload.downcast_ref::<String>().map(String::as_str)).unwrap_or("no message")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    fn no_wgpu() -> eframe::Error {
        eframe::Error::Wgpu(eframe::egui_wgpu::WgpuError::CustomNativeAdapterSelectionError("no hardware".into()))
    }

    fn no_opengl() -> eframe::Error {
        eframe::Error::OpenGL(eframe::egui_glow::PainterError::from("no config".to_string()))
    }

    /// The (renderer, adapters) steps tried, given what each renderer does when asked.
    fn steps(
        choice: RendererChoice,
        hardware_first: bool,
        started: &Cell<bool>,
        mut answer: impl FnMut(eframe::Renderer, Adapters) -> eframe::Result,
    ) -> (Vec<(eframe::Renderer, Adapters)>, eframe::Result) {
        let tried = RefCell::new(Vec::new());
        let result = run_ladder(
            choice,
            hardware_first,
            || started.get(),
            |renderer, adapters| {
                tried.borrow_mut().push((renderer, adapters));
                answer(renderer, adapters)
            },
        );
        (tried.into_inner(), result)
    }

    #[test]
    fn hardware_wgpu_failing_leads_to_opengl_before_a_software_adapter() {
        let started = Cell::new(false);
        let (tried, result) =
            steps(
                RendererChoice::Auto,
                true,
                &started,
                |r, adapters| if r == Wgpu && adapters == Adapters::Hardware { Err(no_wgpu()) } else { Ok(()) },
            );
        assert!(result.is_ok());
        assert_eq!(tried, [(Wgpu, Adapters::Hardware), (Glow, Adapters::All)]);
    }

    #[test]
    fn a_software_adapter_is_the_last_resort() {
        let started = Cell::new(false);
        let (tried, result) = steps(RendererChoice::Auto, true, &started, |r, adapters| match (r, adapters) {
            (Wgpu, Adapters::Hardware) => Err(no_wgpu()),
            (Glow, _) => Err(no_opengl()),
            _ => Ok(()),
        });
        assert!(result.is_ok());
        assert_eq!(tried, [(Wgpu, Adapters::Hardware), (Glow, Adapters::All), (Wgpu, Adapters::Software)]);
    }

    #[test]
    fn a_panic_while_opengl_starts_falls_through_to_wgpu_with_software() {
        let started = Cell::new(false);
        let (tried, result) = steps(RendererChoice::Auto, true, &started, |r, adapters| match (r, adapters) {
            (Wgpu, Adapters::Hardware) => Err(no_wgpu()),
            (Glow, _) => panic!("simulated: no matching GL config"),
            _ => Ok(()),
        });
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(tried.last(), Some(&(Wgpu, Adapters::Software)));
    }

    #[test]
    fn nothing_starting_reports_the_opengl_error() {
        let started = Cell::new(false);
        let (tried, result) = steps(RendererChoice::Auto, true, &started, |r, _| if r == Glow { Err(no_opengl()) } else { Err(no_wgpu()) });
        assert!(matches!(result, Err(eframe::Error::OpenGL(_))), "{result:?}");
        assert_eq!(tried.len(), 3);
    }

    #[test]
    fn when_opengl_panicked_the_software_adapters_error_is_reported() {
        let started = Cell::new(false);
        let (tried, result) =
            steps(RendererChoice::Auto, true, &started, |r, _| if r == Glow { panic!("simulated: no matching GL config") } else { Err(no_wgpu()) });
        assert!(matches!(result, Err(eframe::Error::Wgpu(_))), "{result:?}");
        assert_eq!(tried.len(), 3);
    }

    #[test]
    fn without_hardware_first_wgpu_is_followed_by_opengl_and_nothing_more() {
        let started = Cell::new(false);
        let (tried, result) = steps(RendererChoice::Auto, false, &started, |_, _| Err(no_wgpu()));
        assert!(result.is_err());
        assert_eq!(tried, [(Wgpu, Adapters::All), (Glow, Adapters::All)]);
        let (tried, result) = steps(RendererChoice::Auto, false, &started, |r, _| if r == Wgpu { Err(no_wgpu()) } else { Err(no_opengl()) });
        assert!(result.is_err());
        assert_eq!(tried, [(Wgpu, Adapters::All), (Glow, Adapters::All)]);
    }

    #[test]
    fn without_hardware_first_the_opengl_error_is_returned_as_it_came() {
        let started = Cell::new(false);
        let (_, result) = steps(RendererChoice::Auto, false, &started, |r, _| if r == Wgpu { Err(no_wgpu()) } else { Err(no_opengl()) });
        assert!(matches!(result, Err(eframe::Error::OpenGL(_))), "{result:?}");
    }

    #[test]
    fn a_panic_after_the_app_was_created_is_not_swallowed() {
        let started = Cell::new(false);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            steps(RendererChoice::Auto, true, &started, |r, _| {
                if r == Glow {
                    started.set(true);
                    panic!("simulated: failure after the app started");
                }
                Err(no_wgpu())
            })
        }));
        assert!(outcome.is_err());
    }

    #[test]
    fn a_chosen_renderer_is_the_only_one_tried() {
        let started = Cell::new(false);
        let (tried, result) = steps(RendererChoice::Wgpu, false, &started, |_, _| Err(no_wgpu()));
        assert!(result.is_err());
        assert_eq!(tried, [(Wgpu, Adapters::All)]);
        let (tried, result) = steps(RendererChoice::Gl, false, &started, |_, _| Err(no_opengl()));
        assert!(result.is_err());
        assert_eq!(tried, [(Glow, Adapters::All)]);
    }

    #[test]
    fn nothing_is_retried_once_the_app_was_created() {
        let started = Cell::new(false);
        let (tried, result) = steps(RendererChoice::Auto, true, &started, |_, _| {
            started.set(true);
            Err(no_wgpu())
        });
        assert!(result.is_err());
        assert_eq!(tried.len(), 1);
    }

    #[test]
    fn only_a_windows_automatic_run_without_a_power_preference_starts_on_hardware() {
        assert!(hardware_first(RendererChoice::Auto, true, false));
        assert!(!hardware_first(RendererChoice::Auto, true, true));
        assert!(!hardware_first(RendererChoice::Auto, false, false));
        assert!(!hardware_first(RendererChoice::Wgpu, true, false));
        assert!(!hardware_first(RendererChoice::Gl, true, false));
    }
}
