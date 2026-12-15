//! Redaction reads a PDF value through its references (#7791). Any value may be given by reference
//! (ISO 32000-2 §7.3.10) and the renderer reads every key through it, so a read that sees only a
//! value written in place lets Apply Redactions, Remove Hidden Information or the proof act on
//! something other than what the page shows. This test finds such reads in `src/` (tests left out)
//! and fails on one that [`DIRECT_READS`] doesn't list, and on a listed one that is gone.
//!
//! Read new code with `pdfcraft_cos::read::Read` (`name_of`, `int_of`, `dict_of`, `target_of`, …).

use pdfcraft_testkit::direct_reads::{Allowed, direct_reads, problems};

/// Not yet reviewed: #7791's next stage reads it through references, or writes down here why a
/// value given by reference is safe where it stands.
const STAGE_3: &str = "not reviewed yet: #7791 stage 3 reads it through references or says why it is safe";

/// A value by reference can't be read here, so the image is removed whole instead of cleared:
/// an image lost that could have been kept, never a leak.
const REMOVES_IMAGE: &str = "unread, the whole image is removed instead of cleared: never a leak";

/// The dictionary read was made just above with these values resolved and written back.
const RESOLVED_ABOVE: &str = "read from a dictionary whose values were resolved and written back just above";

/// The value is read through `Document::resolve` in the same chain before it is matched against
/// an `Object` variant; the scan reports the match without looking at what comes between.
const RESOLVED_IN_CHAIN: &str = "resolved in the same chain before it is matched: not a direct read, the scan can't tell";

/// `match d.get(key) { None => …, Some(c) => match resolve(c) … }`: the value is resolved in the
/// match arm, which the line scan doesn't read.
const RESOLVED_IN_ARM: &str = "resolved in the match arm: not a direct read, the line scan doesn't read the arms";

/// The reference is what is wanted: the code follows it, hop by hop, to the stream it names (a
/// stream is never written in place).
const CHAIN_START: &str = "the reference starts the chain followed to the stream, which is never written in place";

/// `held.or_else(|| d.get(key))`: a value given by reference was resolved into `held` just above,
/// and the closure gives the value in place only when it isn't one.
const RESOLVED_WHEN_REFERENCE: &str = "resolved just above when it is a reference; the closure gives it only when written in place";

/// The direct reads redaction still has: (file under `src/`, function, key, why).
const DIRECT_READS: [Allowed; 108] = [
    ("elsewhere.rs", "attachments", "Subtype", STAGE_3),
    ("elsewhere.rs", "comments", "Subtype", STAGE_3),
    ("globals.rs", "several_components", "N", STAGE_3),
    ("globals.rs", "readable", "Filter", RESOLVED_ABOVE),
    ("globals.rs", "without_dictionary", "Filter", RESOLVED_ABOVE),
    ("globals.rs", "entry_names", "JBIG2Globals", CHAIN_START),
    ("image.rs", "components", "N", REMOVES_IMAGE),
    ("image.rs", "decode_and_clear", "Filter", REMOVES_IMAGE),
    ("image.rs", "decode_and_clear", "Width", REMOVES_IMAGE),
    ("image.rs", "decode_and_clear", "Height", REMOVES_IMAGE),
    ("image.rs", "decode_and_clear", "ImageMask", STAGE_3),
    ("image.rs", "decode_and_clear", "BitsPerComponent", REMOVES_IMAGE),
    ("interp/layers.rs", "layer_hidden", "OCGs", STAGE_3),
    ("interp/prune.rs", "names_content_draws", "Subtype", STAGE_3),
    ("interp/prune.rs", "resource_holders", "Pages", STAGE_3),
    ("interp/prune.rs", "resource_holders", "Type", STAGE_3),
    ("interp/prune.rs", "unlink_undrawn", "Subtype", STAGE_3),
    ("interp/prune.rs", "drawn_through", "Subtype", STAGE_3),
    ("interp/prune.rs", "drawn_through", "PatternType", STAGE_3),
    ("interp/prune.rs", "drawn_through", "G", STAGE_3),
    ("interp/prune.rs", "unlink_from_forms", "Subtype", STAGE_3),
    ("interp/prune.rs", "resource_ops", "Subtype", STAGE_3),
    ("interp/prune.rs", "unlink_pruned_patterns", "Pages", STAGE_3),
    ("interp/prune.rs", "unlink_pruned_patterns", "Parent", STAGE_3),
    ("interp/prune.rs", "unlink_pruned_patterns", "Type", STAGE_3),
    ("interp.rs", "type3_glyph_shift", "Subtype", STAGE_3),
    ("interp.rs", "type3_without_resources", "Subtype", STAGE_3),
    ("lib.rs", "overlay_look", "Q", "the overlay text's look only: a value by reference takes this function's defaults (centred, not repeated)"),
    ("lib.rs", "overlay_look", "Repeat", "the overlay text's look only: a value by reference takes this function's defaults (centred, not repeated)"),
    ("lib.rs", "named_popup", "Popup", STAGE_3),
    ("lib.rs", "page_streams_within", "Contents", RESOLVED_IN_ARM),
    ("lib.rs", "resource_source", "Parent", STAGE_3),
    ("lib.rs", "apply_within", "IRT", STAGE_3),
    ("lib.rs", "apply_within", "Parent", STAGE_3),
    ("lib.rs", "remove_page_annotations", "IRT", STAGE_3),
    ("lib.rs", "remove_page_annotations", "Parent", STAGE_3),
    ("pattern_guard.rs", "normalized_stream", "Predictor", RESOLVED_ABOVE),
    ("pattern_guard.rs", "normalized_stream", "Colors", RESOLVED_ABOVE),
    ("pattern_guard.rs", "normalized_stream", "Columns", RESOLVED_ABOVE),
    ("pattern_guard.rs", "normalized_stream", "BitsPerComponent", RESOLVED_ABOVE),
    ("pattern_guard.rs", "normalized_stream", "EarlyChange", RESOLVED_ABOVE),
    ("pattern_guard.rs", "tree_holders", "Pages", STAGE_3),
    ("pattern_guard.rs", "tree_holders", "Parent", STAGE_3),
    ("pattern_guard.rs", "tree_holders", "Type", STAGE_3),
    ("pattern_guard.rs", "tree_holders", "Kids", STAGE_3),
    ("sanitize.rs", "clean_outline_item", "S", STAGE_3),
    ("sanitize.rs", "outline_action_count", "Outlines", STAGE_3),
    ("sanitize.rs", "page_thumbnails", "Type", STAGE_3),
    ("sanitize.rs", "page_thumbnails", "Pages", STAGE_3),
    ("sanitize.rs", "unreached_actions", "Subtype", STAGE_3),
    ("sanitize.rs", "strip_field_actions", "AcroForm", STAGE_3),
    ("sanitize.rs", "primary_action_only", "Subtype", STAGE_3),
    ("sanitize.rs", "has_primary_action", "Subtype", STAGE_3),
    ("sanitize.rs", "hidden_layers", "Event", STAGE_3),
    ("sanitize.rs", "hidden_layers", "OCGs", STAGE_3),
    ("sanitize.rs", "hidden_layers", "ViewState", STAGE_3),
    ("sanitize.rs", "scan_only", "Subtype", STAGE_3),
    ("sanitize.rs", "strip_outline_actions", "Outlines", STAGE_3),
    ("sanitize.rs", "drop_page_annotations", "Subtype", STAGE_3),
    ("sanitize.rs", "drop_page_annotations", "Parent", STAGE_3),
    ("sanitize.rs", "remove_counted", "PageMode", STAGE_3),
    ("sanitize.rs", "remove_counted", "OCGs", RESOLVED_IN_CHAIN),
    ("sanitize.rs", "remove_counted", "Configs", RESOLVED_IN_CHAIN),
    ("tags.rs", "by_mcid", "Properties", RESOLVED_WHEN_REFERENCE),
    ("tags.rs", "by_mcid", "MCID", STAGE_3),
    ("tags.rs", "mcid_of", "Type", STAGE_3),
    ("tags.rs", "mcid_of", "Pg", STAGE_3),
    ("tags.rs", "mcid_of", "Stm", STAGE_3),
    ("tags.rs", "clean_within", "Pg", STAGE_3),
    ("tags.rs", "clean_within", "StmOwn", STAGE_3),
    ("tags.rs", "inherited_page", "P", STAGE_3),
    ("tags.rs", "inherited_page", "Pg", STAGE_3),
    ("tags.rs", "clear_ancestors", "P", STAGE_3),
    ("tags.rs", "refers_to", "Type", STAGE_3),
    ("tags.rs", "refers_to", "Obj", STAGE_3),
    ("type3.rs", "type3_code_to_glyph", "BaseEncoding", STAGE_3),
    ("type3.rs", "resolve_font_in_res", "Subtype", STAGE_3),
    ("type3.rs", "resolve_extgstate_font", "Subtype", STAGE_3),
    ("type3.rs", "prune_font_forms", "Subtype", STAGE_3),
    ("type3.rs", "scan_xobject", "Subtype", STAGE_3),
    ("type3.rs", "scan_soft_mask", "G", STAGE_3),
    ("type3.rs", "add_soft_mask_ops", "G", STAGE_3),
    ("type3.rs", "add_soft_mask_ops", "Subtype", STAGE_3),
    ("type3.rs", "is_type3", "Subtype", STAGE_3),
    ("type3.rs", "unlink_type3", "Pages", STAGE_3),
    ("type3.rs", "unlink_type3", "Type", STAGE_3),
    ("type3.rs", "reachable_form_holders", "Subtype", STAGE_3),
    ("type3.rs", "collect_type3_fonts", "Subtype", STAGE_3),
    ("verify/extract.rs", "new", "Subtype", STAGE_3),
    ("verify/extract.rs", "new", "BaseFont", STAGE_3),
    ("verify/extract.rs", "page_content", "Contents", RESOLVED_IN_ARM),
    ("verify/extract.rs", "scope", "Subtype", STAGE_3),
    (
        "verify/geometry.rs",
        "appearances",
        "Subtype",
        "an unrecognised mark has its appearance checked, not exempted: the proof fails rather than passes",
    ),
    ("verify/geometry.rs", "run", "Subtype", STAGE_3),
    ("verify/geometry.rs", "hidden_images", "SMask", RESOLVED_IN_CHAIN),
    ("verify/geometry.rs", "hidden_images", "Subtype", STAGE_3),
    ("verify/geometry.rs", "has_image", "Subtype", STAGE_3),
    ("verify/geometry.rs", "image_cleared", "Width", STAGE_3),
    ("verify/geometry.rs", "image_cleared", "Height", STAGE_3),
    ("verify/geometry.rs", "image_cleared", "ImageMask", STAGE_3),
    ("verify/geometry.rs", "image_cleared", "N", STAGE_3),
    ("verify/geometry.rs", "image_cleared", "BitsPerComponent", STAGE_3),
    ("verify/sweep.rs", "binary_stream", "Subtype", STAGE_3),
    ("verify/sweep.rs", "binary_stream", "Type", STAGE_3),
    ("verify/sweep.rs", "id_spellings", "ID", RESOLVED_IN_CHAIN),
    ("verify/sweep.rs", "sweep_objects", "Type", STAGE_3),
    ("verify/sweep.rs", "sweep_objects", "EF", STAGE_3),
    ("verify/util.rs", "filter_names", "Filter", STAGE_3),
];

#[test]
fn redaction_reads_values_through_their_references() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let found = direct_reads(&src).expect("the crate's source reads");
    let problems = problems(&found, &DIRECT_READS, "DIRECT_READS in crates/redact/tests/it/direct_reads.rs");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
