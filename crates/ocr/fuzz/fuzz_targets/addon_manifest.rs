//! Feeds arbitrary bytes to the OCR add-on manifest parser.
//!
//! A manifest arrives in a folder someone dropped in, so it is untrusted. The target checks that
//! no input panics and that an accepted manifest keeps the documented limits: a valid name, every
//! file path relative with no `..`, backslash, drive or trailing dot or space, and no file listed
//! twice.
#![no_main]

use std::collections::HashSet;

use libfuzzer_sys::fuzz_target;
use pdfcraft_ocr::addon_manifest::{MAX_MANIFEST_BYTES, checked_name, parse_manifest_bytes};

fn relative(path: &str) -> bool {
    !path.starts_with('/') && !path.contains(['\\', ':']) && path.split('/').all(|c| !c.is_empty() && !c.ends_with(['.', ' ']))
}

fuzz_target!(|data: &[u8]| {
    let Ok(m) = parse_manifest_bytes(data) else {
        return;
    };
    assert!(data.len() <= MAX_MANIFEST_BYTES);
    assert_eq!(checked_name(&m.name).as_deref(), Ok(m.name.as_str()));
    assert!(!m.engine.is_empty());
    let mut seen = HashSet::new();
    for f in &m.files {
        assert!(relative(&f.file), "{:?}", f.file);
        assert!(seen.insert(f.file.as_str()));
    }
});
