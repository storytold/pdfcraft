/// Told every frame whether any tab has unsaved work, or an OCR review is not yet accepted or
/// rejected, so a host page can warn before leaving.
pub type HostDirtyFn = Box<dyn FnMut(bool)>;

/// Delivers a saved document to an embedding web page: name, bytes, and the write intent.
pub type HostSaveFn = Box<dyn Fn(&str, &[u8], craft::host::WriteIntent) -> Result<(), String>>;
