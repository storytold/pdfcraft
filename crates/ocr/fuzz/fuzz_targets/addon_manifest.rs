//! Feeds arbitrary bytes to the OCR add-on manifest parser.
//!
//! A manifest arrives in a folder someone dropped in, so it is untrusted. The target checks that
//! no input panics and that an accepted manifest keeps the documented limits: a valid name, every
//! file path relative with no `..`, backslash or drive, no file listed twice, and a `program` that
//! is a bare file name present exactly when `kind = program`.
#![no_main]

use std::collections::HashSet;

use libfuzzer_sys::fuzz_target;
use pdfcraft_ocr::addon_manifest::{AddonKind, MAX_MANIFEST_BYTES, checked_name, parse_manifest_bytes};

fn relative(path: &str) -> bool {
    !path.starts_with('/') && !path.contains(['\\', ':']) && path.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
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
    match (m.kind, m.program.as_deref()) {
        (AddonKind::Program, Some(p)) => {
            assert!(!p.is_empty() && p != "." && p != "..");
            assert!(!p.contains(['/', '\\', ':']) && !p.chars().any(char::is_control));
        }
        (AddonKind::Data, None) => assert!(m.data.is_none()),
        (kind, program) => panic!("kind {kind:?} with program {program:?}"),
    }
    if let Some(d) = &m.data {
        assert!(relative(d), "{d:?}");
    }
});
