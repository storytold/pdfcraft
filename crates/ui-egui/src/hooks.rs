/// Told every frame whether any tab has unsaved work, or an OCR review is not yet accepted or
/// rejected, so a host page can warn before leaving.
pub type HostDirtyFn = Box<dyn FnMut(bool)>;

/// The embedding page sets the receipt only after storing these exact bytes.
#[derive(Clone, Default)]
pub struct HostSaveReceipt(std::rc::Rc<std::cell::Cell<Option<web_time::Instant>>>);

impl HostSaveReceipt {
    /// Record the arrival time even when the next frame is delayed.
    pub fn confirm(&self) {
        self.0.set(Some(web_time::Instant::now()));
    }

    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn confirmed_before(&self, deadline: web_time::Instant) -> bool {
        self.0.get().is_some_and(|arrival| arrival < deadline)
    }
}

/// Submit a document to the embedding page: name, bytes, and whether Save As was requested.
pub type HostSaveFn = Box<dyn Fn(&str, &[u8], bool) -> Result<HostSaveReceipt, String>>;
