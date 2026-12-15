//! The font readers read a PDF value through its references (#7791). Redaction measures text with
//! [`crate::pdf`]'s metrics, and the renderer reads every key through a reference (ISO 32000-2
//! §7.3.10), so a font read that sees only a value written in place measures a font other than the
//! one drawn, and a mark can miss the glyphs it covers. This test finds such reads in `src/` (tests
//! left out) and fails on one that [`DIRECT_READS`] doesn't list, and on a listed one that is gone.
//!
//! Read new code with `pdfcraft_cos::read::Read` (`name_of`, `int_of`, `dict_of`, …).

use pdfcraft_testkit::direct_reads::{Allowed, direct_reads, problems};

/// Not yet reviewed: #7791's next stage reads it through references, or writes down here why a
/// value given by reference is safe where it stands.
const STAGE_3: &str = "not reviewed yet: #7791 stage 3 reads it through references or says why it is safe";

/// The direct reads the font readers still have: (file under `src/`, function, key, why).
const DIRECT_READS: [Allowed; 15] = [
    ("embedding.rs", "same_resource", "BaseFont", STAGE_3),
    ("pdf/thai.rs", "recovered_thai_map", "BaseFont", STAGE_3),
    ("pdf/thai.rs", "recovered_thai_map", "Subtype", STAGE_3),
    ("pdf.rs", "has_glyphless_font_name", "BaseFont", STAGE_3),
    ("pdf.rs", "has_glyphless_font_name", "FontName", STAGE_3),
    ("pdf.rs", "embedded_sfnt_within", "BaseFont", STAGE_3),
    ("pdf.rs", "embedded_sfnt_within", "Subtype", STAGE_3),
    ("pdf.rs", "base_font_name", "BaseFont", STAGE_3),
    ("pdf.rs", "base_font_name", "Subtype", STAGE_3),
    ("pdf.rs", "base_font_name", "FontName", STAGE_3),
    ("pdf.rs", "read_metrics", "Subtype", STAGE_3),
    ("pdf.rs", "read_metrics", "BaseFont", STAGE_3),
    ("pdf.rs", "unicode_map", "BaseEncoding", STAGE_3),
    ("pdf.rs", "unicode_map", "BaseFont", STAGE_3),
    ("pdf.rs", "unicode_map", "Subtype", STAGE_3),
];

#[test]
fn font_readers_read_values_through_their_references() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let found = direct_reads(&src).expect("the crate's source reads");
    let problems = problems(&found, &DIRECT_READS, "DIRECT_READS in crates/fonts/src/direct_read_tests.rs");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
