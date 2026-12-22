//! What may follow a signature, as one table (#7032): the workflows a later revision must be able
//! to carry out without breaking a signature, and the changes no signature permits.
//!
//! The cases here are built on one form. Other tests of the same question live beside the code
//! they were written for; this index lists the main ones by what they guard, so the regression
//! set can be read from one place. It is a guide, not a complete list: the unit tests in
//! `src/pdf/revision_classification_tests.rs` and `src/pdf/changes.rs` hold many more.
//!
//! Must keep the later changes permitted (legitimate workflows). Most assert the signature
//! Valid; those marked (untrusted) leave the signer untrusted, so they assert `Allowed` changes
//! with the status Unknown:
//! - `pdf::signing_an_existing_field_and_counter_signing` (untrusted), `pdf::several_later_signatures_each_sign_their_own_revision`
//! - `pdf::an_indirect_annots_array_is_judged_by_the_annotations_it_gains` (signing and commenting through an indirect `/Annots`)
//! - `pdf::later_changes_are_classified_under_the_signature_permissions` (a comment under an approval signature and P=3)
//! - `pdf::a_document_timestamp_keeps_a_no_changes_certification_valid`, `pdf::sign_then_ltv_then_timestamp_makes_a_b_lta_file` (untrusted)
//! - `pdf::embedding_ltv_evidence_adds_a_dss_and_keeps_signatures_valid` (untrusted), `pdf::ltv_writers_may_declare_the_esic_extension_but_not_change_a_signed_one`
//! - `pdf::refreshing_a_signed_store_keeps_the_signature_valid`, `pdf::refreshing_a_store_keeps_a_signatures_vri_timestamp`,
//!   `pdf::the_same_fields_stored_as_an_array_of_their_own_are_no_change`
//! - `pdf::validation_data_and_xmp_added_after_signing_are_not_tampering` (untrusted), `pdf::the_catalogs_own_xmp_stream_may_still_be_rewritten_after_signing`
//! - `pdf::rewriting_a_certified_forms_xfa_data_is_a_form_fill`
//! - `pdf::a_cross_reference_stream_without_a_row_for_itself_is_no_unlisted_body` (#6768)
//! - `pdf::signing_a_field_with_a_null_value_after_another_signature_keeps_the_first_valid`
//! - `pdf::a_user_password_document_keeps_its_earlier_signature_valid_when_counter_signed`
//! - `signed_structure::a_signed_fields_widget_may_be_filled_but_not_hidden_or_moved` (the fill)
//! - `signed_structure::choosing_a_radio_button_whose_value_is_on_its_parent_is_a_form_fill` (#5291)
//! - `field_locks::without_a_lock_the_same_change_is_a_form_fill`, and the unlocked fills in `field_locks`
//! - unit tests in `src/pdf/revision_classification_tests.rs`: `a_string_respelled_in_hex_is_no_change`,
//!   `nested_strings_respelled_and_reordered_are_no_change`, `a_signature_added_with_respelled_strings_is_signing`,
//!   `a_widget_rect_saved_back_as_integers_is_a_form_fill` (#6502), `need_appearances_written_as_null_by_a_signing_is_dropped`
//!
//! Must not be Valid (attacks):
//! - signing where the level forbids it: `pdf::certify_level_one_forbids_adding_signature_fields_or_counter_signing`,
//!   `pdf::a_lone_sigflags_change_breaks_a_no_changes_certification`
//! - a reference the signed revision held but whose object it lacked, filled later:
//!   `pdf::a_stream_labelled_as_file_plumbing_cannot_fill_a_signed_reference`, `pdf::validation_data_cannot_fill_a_signed_reference`,
//!   `pdf::new_document_information_cannot_fill_a_signed_reference`, and in `src/pdf/revision_classification_tests.rs`
//!   `a_document_timestamp_cannot_fill_a_signed_reference`
//! - page content, resources and the page tree: `pdf::later_changes_are_classified_under_the_signature_permissions`,
//!   `pdf::rewritten_page_resources_are_page_content_whatever_keys_they_carry`, `pdf::a_signed_page_relabelled_or_stripped_of_type_is_still_page_content`,
//!   `pdf::freeing_a_signed_object_or_rewriting_the_signed_widget_is_a_page_content_change`, `signed_structure::a_signed_page_tree_node_is_judged_as_the_page_tree`,
//!   `pdf::declaring_a_form_xfa_does_not_excuse_replacing_the_pages`
//! - the catalog, trailer and form: `signed_structure::a_signed_catalog_is_judged_as_the_catalog_whatever_its_type`,
//!   `pdf::switching_the_trailer_to_another_signed_catalog_is_not_permitted`, `signed_structure::a_field_dropped_from_the_form_is_no_change_any_level_permits`,
//!   `pdf::the_forms_signed_fields_are_not_dropped_after_signing`, `pdf::the_catalogs_perms_do_not_change_under_no_changes`
//! - relabelled objects: `pdf::an_existing_object_given_form_keys_after_signing_is_still_judged`,
//!   `pdf::a_dictionary_labelled_metadata_is_not_a_metadata_change`, `pdf::a_form_xobject_relabelled_metadata_is_not_a_metadata_change`,
//!   `pdf::a_form_xobject_relabelled_as_file_plumbing_is_still_judged`, `pdf::a_stream_already_labelled_metadata_when_signed_is_not_metadata_unless_the_catalog_names_it`
//! - one object in two roles, where a harmless role must not excuse a drawn one:
//!   `pdf::an_appearance_that_is_also_the_catalogs_xmp_is_not_metadata`, `pdf::an_appearance_that_is_also_an_xfa_data_packet_is_not_a_form_fill`,
//!   `pdf::an_appearance_labelled_file_plumbing_when_signed_is_still_judged`, `pdf::a_contents_array_the_signed_store_also_lists_is_page_content`,
//!   `pdf::an_info_dictionary_with_another_role_is_judged_by_that_role`, `pdf::an_annotation_that_is_also_the_form_dictionary_is_not_a_form_fill`
//!   (and, staying Valid, `pdf::a_plain_info_dictionary_may_still_be_rewritten_after_signing`)
//! - labels that grant no role the signed revision gave: `pdf::an_appearance_state_dictionary_labelled_a_field_is_not_a_form_fill`,
//!   `pdf::a_dictionary_labelled_a_comment_off_the_pages_is_not_a_comment`, `pdf::a_dictionary_labelled_a_widget_off_the_pages_and_form_is_not_a_form_fill`
//! - the document security store: `pdf::a_dss_entry_does_not_make_the_object_it_names_part_of_the_store`,
//!   `pdf::an_existing_dictionary_is_not_a_store_part_because_the_store_names_it`, `pdf::an_existing_array_stays_what_it_is_when_the_store_points_at_it`,
//!   `pdf::a_signed_store_may_grow_but_not_lose_or_swap_entries`
//! - widgets and signatures (#6755, #6756): `pdf::an_empty_signature_widget_added_or_restyled_after_certification_is_not_signing`,
//!   `pdf::a_later_widget_reusing_an_earlier_signature_is_not_signing`, `pdf::only_an_invisible_document_timestamp_survives_a_no_changes_certification`,
//!   `pdf::an_unsigned_signature_widget_turned_into_a_comment_is_no_edit_of_it`, `pdf::removing_a_widget_from_an_inline_annots_array_is_not_a_comment_change`,
//!   `signed_structure::a_widget_restyled_or_added_without_a_value_change_is_not_a_form_fill`,
//!   `revision_classification::widget_replaced_in_place_by_comment`, `revision_classification::widget_freed_then_reused_as_comment`
//! - field locks (#6757): every `field_locks` test that asserts a locked change
//! - file plumbing (#6754, #6759): `pdf::a_cross_reference_entry_the_reader_sets_aside_does_not_hide_new_page_content`,
//!   `pdf::a_cross_reference_entry_that_misses_its_object_is_not_an_unchanged_object`,
//!   `pdf::an_unlisted_object_body_or_an_entry_that_points_at_no_object_is_not_permitted`,
//!   `revision_classification::intermediate_generation_cover_p1` (and `_p2`, `_p3`), and the unit tests in
//!   `src/pdf/revision_classification_tests.rs` and `src/pdf/changes.rs`
//! - who signed: `pdf::changes_after_an_unmatched_signed_revision_are_not_permitted`, `pdf::only_the_signature_the_catalog_names_certifies`
//! - which field holds a signature (#5175): `pdf::a_field_naming_the_signers_value_does_not_take_or_give_its_verdict_in_either_order`,
//!   `pdf::fields_sharing_a_signature_value_are_listed_with_one_verdict`

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString, SaveOptions, Stream, write_incremental};
use pdfcraft_sign::{Modification, SignOptions, Status, Time, TrustStore, dss, pkcs12, signatures};

use crate::pdf::{TestTsa, tsa_id};

fn data(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn open(b: &[u8]) -> Document {
    Document::open(Arc::new(b.to_vec())).unwrap()
}

fn r(num: u32) -> ObjRef {
    ObjRef { num, generation: 0 }
}

/// A classic-xref PDF of `objs`, numbered from 1, with object 1 as the catalog.
fn write_pdf(objs: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

const NAME: u32 = 5;
const TOTAL: u32 = 7;
const TOTAL_WIDGETS: [u32; 2] = [8, 9];
const PAGE: u32 = 3;

/// One page with: text field "Name" (field and widget in one, object 5), the empty signature
/// field "Approval" (6), and text field "Total" (7) shown by two widgets (8 and 9). Every text
/// widget has an appearance (the empty signature field has none), and the form's resources hold
/// Helvetica (12).
fn form() -> Vec<u8> {
    form_with(Dr::Inline)
}

/// Where [`form_with`] keeps the form's resources.
#[derive(Clone, Copy)]
enum Dr {
    /// In the form dictionary.
    Inline,
    /// In an object of their own (13).
    Own,
    /// In the form dictionary, with their `/Font` dictionary an object of its own (13).
    OwnFonts,
    /// In an object of their own (13) that is also the page's resources.
    AlsoPageResources,
}

/// [`form`], with its resources kept as `dr` says.
fn form_with(dr: Dr) -> Vec<u8> {
    let (form_dr, page_resources, own) = match dr {
        Dr::Inline => ("<< /Font << /Helv 12 0 R >> >>", "<< /Font << /F1 12 0 R >> >>", None),
        Dr::Own => ("13 0 R", "<< /Font << /F1 12 0 R >> >>", Some("<< /Font << /Helv 12 0 R >> >>")),
        Dr::OwnFonts => ("<< /Font 13 0 R >>", "<< /Font << /F1 12 0 R >> >>", Some("<< /Helv 12 0 R >>")),
        Dr::AlsoPageResources => ("13 0 R", "13 0 R", Some("<< /Font << /F1 12 0 R /Helv 12 0 R >> >>")),
    };
    let catalog = format!("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R 6 0 R 7 0 R] /DA (/Helv 0 Tf 0 g) /DR {form_dr} >> >>");
    let page = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources {page_resources} /Annots [5 0 R 6 0 R 8 0 R 9 0 R] >>"
    );
    let mut objs = vec![
        catalog.as_str(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        page.as_str(),
        "<< /Length 44 >>\nstream\nBT /F1 14 Tf 20 250 Td (Contract text) Tj ET\nendstream",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (Name) /V (Ann) /Rect [20 200 120 220] /P 3 0 R /F 4 /AP << /N 10 0 R >> >>",
        "<< /Type /Annot /Subtype /Widget /FT /Sig /T (Approval) /Rect [150 20 280 70] /P 3 0 R /F 4 >>",
        "<< /FT /Tx /T (Total) /V (1) /Kids [8 0 R 9 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Rect [20 170 120 190] /P 3 0 R /F 4 /AP << /N 11 0 R >> >>",
        "<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Rect [20 140 120 160] /P 3 0 R /F 4 /AP << /N 11 0 R >> >>",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /Helv 12 0 R >> >> /Length 34 >>\nstream\n/Tx BMC BT /Helv 12 Tf (Ann) Tj ET\nendstream",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /Helv 12 0 R >> >> /Length 32 >>\nstream\n/Tx BMC BT /Helv 12 Tf (1) Tj ET\nendstream",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ];
    objs.extend(own);
    write_pdf(&objs)
}

fn id() -> pkcs12::DigitalId {
    pkcs12::open(&data("rsa-aes.p12"), "test").unwrap()
}

fn trust() -> TrustStore {
    TrustStore { certs: vec![id().certificate.clone(), tsa().id.certificate.clone()], ..TrustStore::default() }
}

/// One authority for every case, so the trust above covers its stamps.
fn tsa() -> &'static TestTsa {
    static TSA: std::sync::OnceLock<TestTsa> = std::sync::OnceLock::new();
    TSA.get_or_init(|| TestTsa { id: tsa_id(), time: Time { year: 2026, month: 10, day: 6, hour: 12, minute: 0, second: 0 } })
}

/// Signing options: a new visible field at `rect`, or the named field.
fn opts(certify: Option<u8>, field: Option<&str>, rect: [f64; 4]) -> SignOptions {
    SignOptions {
        page: 0,
        rect: Some(rect),
        date: "D:20261002120000+01'00'".into(),
        certify,
        field: field.map(str::to_owned),
        ..SignOptions::default()
    }
}

fn sign(bytes: &[u8], certify: Option<u8>, field: Option<&str>) -> Vec<u8> {
    pdfcraft_sign::sign(&open(bytes), &id(), &opts(certify, field, [150.0, 100.0, 280.0, 140.0])).unwrap()
}

/// A second signature in a new field of its own, placed apart from the first.
fn counter_sign(bytes: &[u8]) -> Vec<u8> {
    pdfcraft_sign::sign(&open(bytes), &id(), &opts(None, None, [150.0, 230.0, 280.0, 270.0])).unwrap()
}

fn edit_after(signed: &[u8], f: impl FnOnce(&mut Document)) -> Vec<u8> {
    let mut doc = open(signed);
    f(&mut doc);
    write_incremental(&doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap()
}

/// A new appearance stream showing `text`, as a form filler draws it.
fn appearance(doc: &mut Document, text: &str) -> Object {
    let body = format!("/Tx BMC BT /Helv 12 Tf ({text}) Tj ET EMC").into_bytes();
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("XObject"));
    d.set(b"Subtype".to_vec(), Object::name("Form"));
    d.set(b"BBox".to_vec(), Object::Array([0, 0, 100, 20].map(Object::Int).to_vec()));
    d.set(b"Length".to_vec(), Object::Int(body.len() as i64));
    let s = doc.add(Object::Stream(Stream::from_raw(d, body)));
    Object::Dict(Dict::from_iter([(b"N".to_vec(), Object::Ref(s))]))
}

/// Fill "Name" with `text`: its value and the appearance that shows it.
fn fill_name(doc: &mut Document, text: &str) {
    let ap = appearance(doc, text);
    doc.update_dict(r(NAME), |w| {
        w.set(b"V".to_vec(), PdfString::text(text));
        w.set(b"AP".to_vec(), ap);
    })
    .unwrap();
}

/// A text note added to the page.
fn add_comment(doc: &mut Document) {
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("Annot"));
    d.set(b"Subtype".to_vec(), Object::name("Text"));
    d.set(b"Rect".to_vec(), Object::Array([10, 10, 30, 30].map(Object::Int).to_vec()));
    d.set(b"Contents".to_vec(), PdfString::text("A note"));
    let note = doc.add(Object::Dict(d));
    doc.update_dict(r(PAGE), |p| {
        if let Some(Object::Array(a)) = p.get_mut(b"Annots") {
            a.push(Object::Ref(note));
        }
    })
    .unwrap();
}

/// The catalog's form dictionary, edited in place.
fn edit_form(doc: &mut Document, f: impl FnOnce(&mut Dict)) {
    let root = doc.root().unwrap();
    doc.update_dict(root, |c| {
        if let Some(Object::Dict(form)) = c.get_mut(b"AcroForm") {
            f(form);
        }
    })
    .unwrap();
}

/// A new font dictionary for `base_font`.
fn new_font(doc: &mut Document, base_font: &str) -> Object {
    let mut font = Dict::new();
    font.set(b"Type".to_vec(), Object::name("Font"));
    font.set(b"Subtype".to_vec(), Object::name("Type1"));
    font.set(b"BaseFont".to_vec(), Object::name(base_font));
    Object::Ref(doc.add(Object::Dict(font)))
}

/// Set `name` in the form's `/DR /Font` to `font`, wherever each dictionary is stored: the form's
/// own `/DR` and its `/Font` each inline or an object of their own. A form with no `/DR /Font`
/// dictionary is no fixture of this file.
fn set_form_font(doc: &mut Document, name: &str, font: Object) {
    let set = |fonts: &mut Dict| fonts.set(name.as_bytes().to_vec(), font.clone());
    let set_inline = |dr: &mut Dict| match dr.get_mut(b"Font") {
        Some(Object::Dict(fonts)) => set(fonts),
        other => panic!("no inline /DR /Font: {other:?}"),
    };
    let form = doc.get(doc.root().unwrap()).as_dict().and_then(|c| c.get(b"AcroForm").cloned()).unwrap();
    let dr = form.as_dict().and_then(|f| f.get(b"DR").cloned()).unwrap();
    let fonts = match &dr {
        Object::Ref(r) => doc.get(*r).as_dict().and_then(|d| d.get(b"Font").cloned()),
        Object::Dict(d) => d.get(b"Font").cloned(),
        other => panic!("no /DR: {other:?}"),
    };
    match (dr, fonts) {
        (_, Some(Object::Ref(fonts))) => doc.update_dict(fonts, set).unwrap(),
        (Object::Ref(dr), _) => doc.update_dict(dr, set_inline).unwrap(),
        _ => edit_form(doc, |form| match form.get_mut(b"DR") {
            Some(Object::Dict(dr)) => set_inline(dr),
            other => panic!("no inline /DR: {other:?}"),
        }),
    }
}

/// Under a P=2 certification of the form with its resources kept as `dr` says, "Name" filled by a
/// filler that sets `/NeedAppearances` and adds ZapfDingbats to the form's fonts.
fn fill_adding_a_font(dr: Dr) -> Vec<u8> {
    adding_a_font(dr, true)
}

/// As [`fill_adding_a_font`], with "Name" filled only when `fill` says.
fn adding_a_font(dr: Dr, fill: bool) -> Vec<u8> {
    edit_after(&sign(&form_with(dr), Some(2), None), |doc| {
        if fill {
            fill_name(doc, "Bob");
        }
        let font = new_font(doc, "ZapfDingbats");
        set_form_font(doc, "ZaDb", font);
        edit_form(doc, |form| form.set(b"NeedAppearances".to_vec(), Object::Bool(true)));
    })
}

/// A document security store with no evidence, carrying `extra` entries beside the standard keys,
/// and the extension declaration that names them (as PBAD stores do).
fn add_store(doc: &mut Document, extra: Vec<(&[u8], Object)>) {
    let mut dss = Dict::new();
    dss.set(b"Type".to_vec(), Object::name("DSS"));
    dss.set(b"Certs".to_vec(), Object::Array(Vec::new()));
    for (key, value) in extra {
        dss.set(key.to_vec(), value);
    }
    let dss = doc.add(Object::Dict(dss));
    let pbad = Dict::from_iter([(b"BaseVersion".to_vec(), Object::name("1.7")), (b"ExtensionLevel".to_vec(), Object::Int(1))]);
    let root = doc.root().unwrap();
    doc.update_dict(root, |c| {
        c.set(b"DSS".to_vec(), Object::Ref(dss));
        c.set(b"Extensions".to_vec(), Object::Dict(Dict::from_iter([(b"PBAD".to_vec(), Object::Dict(pbad))])));
    })
    .unwrap();
}

/// The empty signature field "Approval" given a `/DA` of `da`.
fn set_approval_da(doc: &mut Document, da: &str) {
    doc.update_dict(r(6), |w| w.set(b"DA".to_vec(), PdfString::text(da))).unwrap();
}

/// The empty signature field "Approval" given an `/AS` of `state`.
fn set_approval_as(doc: &mut Document, state: &str) {
    doc.update_dict(r(6), |w| w.set(b"AS".to_vec(), Object::name(state))).unwrap();
}

/// A store whose extension key `/PolicyArtifacts` lists one artifact of its own (as PBAD stores
/// do), added before signing.
fn add_store_with_artifact(doc: &mut Document) {
    let mut d = Dict::new();
    d.set(b"Length".to_vec(), Object::Int(4));
    let artifact = doc.add(Object::Stream(Stream::from_raw(d, b"data".to_vec())));
    add_store(doc, vec![(b"PolicyArtifacts".as_slice(), Object::Array(vec![Object::Ref(artifact)]))]);
}

/// Field "Total" (7) split under a new node K with the given entries besides `/Kids`, which holds
/// Total's two widgets. With `parent`, K sits under Total and its widgets inherit Total's value;
/// without, K has no `/Parent` and is a field of the form's own, listed in `/Fields`. The
/// catalog's `/DSS` points at K, as a prepared file may.
fn store_is_a_field_node(doc: &mut Document, entries: &[(&[u8], Object)], parent: bool) {
    let mut d = Dict::from_iter(entries.iter().map(|(k, v)| (k.to_vec(), v.clone())));
    if parent {
        d.set(b"Parent".to_vec(), Object::Ref(r(TOTAL)));
    }
    d.set(b"Kids".to_vec(), Object::Array(TOTAL_WIDGETS.iter().map(|n| Object::Ref(r(*n))).collect()));
    let k = doc.add(Object::Dict(d));
    for w in TOTAL_WIDGETS {
        doc.update_dict(r(w), |w| w.set(b"Parent".to_vec(), Object::Ref(k))).unwrap();
    }
    if parent {
        doc.update_dict(r(TOTAL), |t| t.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(k)]))).unwrap();
    } else {
        edit_form(doc, |form| {
            if let Some(Object::Array(fields)) = form.get_mut(b"Fields") {
                fields.push(Object::Ref(k));
            }
        });
    }
    let root = doc.root().unwrap();
    doc.update_dict(root, |c| c.set(b"DSS".to_vec(), Object::Ref(k))).unwrap();
}

/// Field "Total" (7) split under a new field "Part" (K), which holds Total's two widgets and
/// which the form's `/Fields` lists in Total's place: Total is reached only as K's `/Parent`.
fn list_a_child_field(doc: &mut Document) {
    let mut d = Dict::new();
    d.set(b"T".to_vec(), PdfString::text("Part"));
    d.set(b"Parent".to_vec(), Object::Ref(r(TOTAL)));
    d.set(b"Kids".to_vec(), Object::Array(TOTAL_WIDGETS.iter().map(|n| Object::Ref(r(*n))).collect()));
    let k = doc.add(Object::Dict(d));
    for w in TOTAL_WIDGETS {
        doc.update_dict(r(w), |w| w.set(b"Parent".to_vec(), Object::Ref(k))).unwrap();
    }
    doc.update_dict(r(TOTAL), |t| t.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(k)]))).unwrap();
    edit_form(doc, |form| {
        if let Some(Object::Array(fields)) = form.get_mut(b"Fields") {
            for f in fields.iter_mut() {
                if f.as_ref() == Some(r(TOTAL)) {
                    *f = Object::Ref(k);
                }
            }
        }
    });
}

/// Field "Total" given the value `text`, and each of its widgets the appearance that shows it.
fn fill_total(doc: &mut Document, text: &str) {
    doc.update_dict(r(TOTAL), |f| f.set(b"V".to_vec(), PdfString::text(text))).unwrap();
    for w in TOTAL_WIDGETS {
        let ap = appearance(doc, text);
        doc.update_dict(r(w), |d| d.set(b"AP".to_vec(), ap)).unwrap();
    }
}

/// The store refreshed by PdfCraft with the signer's certificate.
fn refresh_store(bytes: &[u8]) -> Vec<u8> {
    dss::embed(&open(bytes), &dss::Evidence { certs: vec![id().certificate.raw.clone()], ..dss::Evidence::default() }).unwrap()
}

/// What a row must be.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Expect {
    Valid,
    NotValid,
}

/// One file, built by a workflow, and the rows of its signature list it is judged by: each named
/// field (the certification is `Signature1` when the case certifies) and what it must be.
struct Case {
    name: &'static str,
    file: fn() -> Vec<u8>,
    rows: &'static [(&'static str, Expect)],
}

use Expect::{NotValid, Valid};

/// Workflows that must leave every signature Valid.
const LEGITIMATE: &[Case] = &[
    Case {
        name: "an approval signature, then a comment",
        file: || edit_after(&sign(&form(), None, None), add_comment),
        rows: &[("Signature1", Valid)],
    },
    Case {
        name: "a P=3 certification, then a comment",
        file: || edit_after(&sign(&form(), Some(3), None), add_comment),
        rows: &[("Signature1", Valid)],
    },
    Case {
        name: "a P=2 certification, then the existing empty field signed",
        file: || sign(&sign(&form(), Some(2), None), None, Some("Approval")),
        rows: &[("Signature1", Valid), ("Approval", Valid)],
    },
    Case {
        name: "an approval signature, then a counter-signature",
        file: || counter_sign(&sign(&form(), None, None)),
        rows: &[("Signature1", Valid), ("Signature2", Valid)],
    },
    Case {
        name: "an approval signature, then a form fill",
        file: || edit_after(&sign(&form(), None, None), |doc| fill_name(doc, "Bob")),
        rows: &[("Signature1", Valid)],
    },
    Case {
        name: "a P=2 certification, then a text field filled, then signed",
        file: || counter_sign(&edit_after(&sign(&form(), Some(2), None), |doc| fill_name(doc, "Bob"))),
        rows: &[("Signature1", Valid), ("Signature2", Valid)],
    },
    Case {
        name: "a P=2 certification, then a field with two widgets filled",
        file: || edit_after(&sign(&form(), Some(2), None), |doc| fill_total(doc, "2")),
        rows: &[("Signature1", Valid)],
    },
    Case {
        name: "a P=2 certification of a form whose /Fields lists a child field, then the value its parent holds filled",
        file: || edit_after(&sign_edited(&form(), Some(2), None, list_a_child_field), |doc| fill_total(doc, "2")),
        rows: &[("Signature1", Valid)],
    },
    Case {
        name: "a P=2 certification, then a fill that sets /NeedAppearances and adds a font to /DR",
        file: || fill_adding_a_font(Dr::Inline),
        rows: &[("Signature1", Valid)],
    },
    Case {
        name: "a P=2 certification, then the same fill adding the font to a /DR of its own",
        file: || fill_adding_a_font(Dr::Own),
        rows: &[("Signature1", Valid)],
    },
    Case {
        name: "a P=2 certification, then the same fill adding the font to a /DR /Font of its own",
        file: || fill_adding_a_font(Dr::OwnFonts),
        rows: &[("Signature1", Valid)],
    },
    Case {
        name: "a P=2 certification, then a font added to /DR with /NeedAppearances set, nothing filled",
        file: || adding_a_font(Dr::Inline, false),
        rows: &[("Signature1", Valid)],
    },
    Case {
        name: "a P=2 certification, then a font added to a /DR of its own with /NeedAppearances set, nothing filled",
        file: || adding_a_font(Dr::Own, false),
        rows: &[("Signature1", Valid)],
    },
    Case {
        name: "a P=1 certification, then revocation data, then a document timestamp",
        file: || {
            let certified = sign(&form(), Some(1), None);
            let evidence = pdfcraft_sign::dss::Evidence { certs: vec![id().certificate.raw.clone()], ocsps: Vec::new(), crls: Vec::new() };
            let ltv = pdfcraft_sign::dss::embed(&open(&certified), &evidence).unwrap();
            pdfcraft_sign::timestamp_document(&open(&ltv), tsa(), "D:20261006120000Z").unwrap()
        },
        rows: &[("Signature1", Valid), ("DocumentTimestamp", Valid)],
    },
    Case {
        name: "an approval signature, then a save that respells the signed field and its value in hexadecimal",
        file: || {
            let signed = sign(&form(), None, Some("Approval"));
            let value = open(&signed).get(r(6)).as_dict().and_then(|f| f.get(b"V").and_then(Object::as_ref)).unwrap();
            edit_after(&signed, |doc| {
                for (at, key) in [(r(6), b"T".as_slice()), (value, b"M".as_slice())] {
                    doc.update_dict(at, |d| {
                        if let Some(Object::String(s)) = d.get(key).cloned() {
                            d.set(key.to_vec(), Object::String(PdfString { bytes: s.bytes, hex: true }));
                        }
                    })
                    .unwrap();
                }
            })
        },
        rows: &[("Approval", Valid)],
    },
    Case {
        name: "a P=2 certification, then the empty field signed with its /DA rewritten (as in PDFBOX-6264)",
        file: || {
            let certified = sign_edited(&form(), Some(2), None, |doc| set_approval_da(doc, "/Helv 0 Tf 0 g"));
            sign_edited(&certified, None, Some("Approval"), |doc| set_approval_da(doc, "/HerosBFO-Regular 16 Tf 0 0 0 rg"))
        },
        rows: &[("Signature1", Valid), ("Approval", Valid)],
    },
    Case {
        name: "a P=2 certification, then the empty field signed with its /AS changed",
        file: || {
            let certified = sign_edited(&form(), Some(2), None, |doc| set_approval_as(doc, "Off"));
            sign_edited(&certified, None, Some("Approval"), |doc| set_approval_as(doc, "On"))
        },
        rows: &[("Signature1", Valid), ("Approval", Valid)],
    },
    Case {
        name: "a P=1 certification, then a store with an extension's empty arrays (as in PDFBOX-3230)",
        file: || {
            edit_after(&sign(&form(), Some(1), None), |doc| {
                let empty = || Object::Array(Vec::new());
                add_store(doc, vec![(b"PolicyArtifacts".as_slice(), empty()), (b"LpaArtifacts", empty()), (b"LpaSignatures", empty())]);
            })
        },
        rows: &[("Signature1", Valid)],
    },
    Case {
        name: "a P=1 certification, then a store with an extension's empty arrays written in the catalog itself",
        file: || {
            edit_after(&sign(&form(), Some(1), None), |doc| {
                let mut dss = Dict::new();
                dss.set(b"Type".to_vec(), Object::name("DSS"));
                for key in [b"Certs".as_slice(), b"PolicyArtifacts", b"LpaArtifacts"] {
                    dss.set(key.to_vec(), Object::Array(Vec::new()));
                }
                let root = doc.root().unwrap();
                doc.update_dict(root, |c| c.set(b"DSS".to_vec(), Object::Dict(dss))).unwrap();
            })
        },
        rows: &[("Signature1", Valid)],
    },
    Case {
        name: "a P=1 certification over a store whose extension key holds data, then the store refreshed",
        file: || refresh_store(&sign_edited(&form(), Some(1), None, add_store_with_artifact)),
        rows: &[("Signature1", Valid)],
    },
];

/// Changes that must leave the earlier signature not Valid.
const ATTACKS: &[Case] = &[
    Case {
        name: "a P=2 certification, then a comment",
        file: || edit_after(&sign(&form(), Some(2), None), add_comment),
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=2 certification, then a field's appearance repainted without a new value",
        file: || {
            edit_after(&sign(&form(), Some(2), None), |doc| {
                let ap = appearance(doc, "Mallory");
                doc.update_dict(r(NAME), |w| w.set(b"AP".to_vec(), ap)).unwrap();
            })
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "an approval signature, then the page's text rewritten",
        file: || {
            edit_after(&sign(&form(), None, None), |doc| {
                let body = b"BT /F1 14 Tf 20 250 Td (Other text) Tj ET".to_vec();
                let mut d = Dict::new();
                d.set(b"Length".to_vec(), Object::Int(body.len() as i64));
                doc.set(r(4), Object::Stream(Stream::from_raw(d, body)));
            })
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "an approval signature, then a link added",
        file: || {
            edit_after(&sign(&form(), None, None), |doc| {
                let mut d = Dict::new();
                d.set(b"Type".to_vec(), Object::name("Annot"));
                d.set(b"Subtype".to_vec(), Object::name("Link"));
                d.set(b"Rect".to_vec(), Object::Array([20, 240, 200, 270].map(Object::Int).to_vec()));
                let uri = Dict::from_iter([
                    (b"S".to_vec(), Object::name("URI")),
                    (b"URI".to_vec(), Object::String(PdfString::text("https://example.com/"))),
                ]);
                d.set(b"A".to_vec(), Object::Dict(uri));
                let link = doc.add(Object::Dict(d));
                doc.update_dict(r(PAGE), |p| {
                    if let Some(Object::Array(a)) = p.get_mut(b"Annots") {
                        a.push(Object::Ref(link));
                    }
                })
                .unwrap();
            })
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=2 certification, then a fill that replaces a font in a /DR of its own",
        file: || {
            edit_after(&sign(&form_with(Dr::Own), Some(2), None), |doc| {
                fill_name(doc, "Bob");
                let font = new_font(doc, "Courier");
                set_form_font(doc, "Helv", font);
            })
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=2 certification, then a fill that adds a font to a /DR that is also the page's resources",
        file: || fill_adding_a_font(Dr::AlsoPageResources),
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=1 certification, then a store whose dictionary carries a key no store has",
        file: || {
            edit_after(&sign(&form(), Some(1), None), |doc| {
                let mut dss = Dict::new();
                dss.set(b"Type".to_vec(), Object::name("DSS"));
                dss.set(b"Certs".to_vec(), Object::Array(Vec::new()));
                dss.set(b"Extra".to_vec(), PdfString::text("not a store key"));
                let dss = doc.add(Object::Dict(dss));
                let root = doc.root().unwrap();
                doc.update_dict(root, |c| c.set(b"DSS".to_vec(), Object::Ref(dss))).unwrap();
            })
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=1 certification, then the same store written in the catalog itself",
        file: || {
            edit_after(&sign(&form(), Some(1), None), |doc| {
                let mut dss = Dict::new();
                dss.set(b"Certs".to_vec(), Object::Array(Vec::new()));
                dss.set(b"Extra".to_vec(), PdfString::text("not a store key"));
                let root = doc.root().unwrap();
                doc.update_dict(root, |c| c.set(b"DSS".to_vec(), Object::Dict(dss))).unwrap();
            })
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=1 certification, then a store in the catalog itself whose extension key holds data",
        file: || {
            edit_after(&sign(&form(), Some(1), None), |doc| {
                let mut d = Dict::new();
                d.set(b"Length".to_vec(), Object::Int(4));
                let artifact = doc.add(Object::Stream(Stream::from_raw(d, b"data".to_vec())));
                let mut dss = Dict::new();
                dss.set(b"Certs".to_vec(), Object::Array(Vec::new()));
                dss.set(b"PolicyArtifacts".to_vec(), Object::Array(vec![Object::Ref(artifact)]));
                let root = doc.root().unwrap();
                doc.update_dict(root, |c| c.set(b"DSS".to_vec(), Object::Dict(dss))).unwrap();
            })
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=1 certification, then a store whose /VRI entry, written in the store, carries a key no entry has",
        file: || {
            edit_after(&sign(&form(), Some(1), None), |doc| {
                let mut d = Dict::new();
                d.set(b"Length".to_vec(), Object::Int(4));
                let data = doc.add(Object::Stream(Stream::from_raw(d, b"data".to_vec())));
                let entry = Dict::from_iter([(b"Extra".to_vec(), Object::Ref(data))]);
                let vri = Dict::from_iter([(b"ABC".to_vec(), Object::Dict(entry))]);
                add_store(doc, vec![(b"VRI".as_slice(), Object::Dict(vri))]);
            })
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=2 certification, then /NeedAppearances set with nothing filled",
        file: || edit_after(&sign(&form(), Some(2), None), |doc| edit_form(doc, |form| form.set(b"NeedAppearances".to_vec(), Object::Bool(true)))),
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=2 certification, then /NeedAppearances false written with nothing filled or signed",
        file: || edit_after(&sign(&form(), Some(2), None), |doc| edit_form(doc, |form| form.set(b"NeedAppearances".to_vec(), Object::Bool(false)))),
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=1 certification, then a form fill",
        file: || edit_after(&sign(&form(), Some(1), None), |doc| fill_name(doc, "Bob")),
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=1 certification, then an approval signature",
        // `sign` refuses to sign a P=1 certification (#2298); a signer that ignores it is played
        // by hand, with a real signature of the revision that adds it.
        file: || crate::pdf::approve_by_hand(&sign(&form(), Some(1), None), &id(), [150, 230, 280, 270], "Approval2"),
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=2 certification, then the empty field's /DA rewritten with nothing signed",
        file: || {
            let certified = sign_edited(&form(), Some(2), None, |doc| set_approval_da(doc, "/Helv 0 Tf 0 g"));
            edit_after(&certified, |doc| set_approval_da(doc, "/HerosBFO-Regular 16 Tf 0 0 0 rg"))
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=2 certification, then the empty field's /AS changed with nothing signed",
        file: || {
            let certified = sign_edited(&form(), Some(2), None, |doc| set_approval_as(doc, "Off"));
            edit_after(&certified, |doc| set_approval_as(doc, "On"))
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=1 certification, then a store whose extension key holds data",
        file: || {
            edit_after(&sign(&form(), Some(1), None), |doc| {
                let mut d = Dict::new();
                d.set(b"Length".to_vec(), Object::Int(4));
                let artifact = doc.add(Object::Stream(Stream::from_raw(d, b"data".to_vec())));
                add_store(doc, vec![(b"PolicyArtifacts".as_slice(), Object::Array(vec![Object::Ref(artifact)]))]);
            })
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=1 certification over a store whose extension key holds data, then that key's list changed",
        file: || {
            edit_after(&sign_edited(&form(), Some(1), None, add_store_with_artifact), |doc| {
                let mut d = Dict::new();
                d.set(b"Length".to_vec(), Object::Int(5));
                let other = doc.add(Object::Stream(Stream::from_raw(d, b"other".to_vec())));
                let root = doc.root().unwrap();
                let store = doc.get(root).as_dict().and_then(|c| c.get(b"DSS").and_then(Object::as_ref)).unwrap();
                doc.update_dict(store, |s| s.set(b"PolicyArtifacts".to_vec(), Object::Array(vec![Object::Ref(other)]))).unwrap();
            })
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=1 certification whose /DSS is a field node, then /V [] added",
        file: || {
            let certified = sign_edited(&form(), Some(1), None, |doc| {
                store_is_a_field_node(doc, &[(b"T".as_slice(), Object::String(PdfString::text("Part")))], true)
            });
            edit_after(&certified, |doc| {
                let root = doc.root().unwrap();
                let k = doc.get(root).as_dict().and_then(|c| c.get(b"DSS").and_then(Object::as_ref)).unwrap();
                doc.update_dict(k, |k| k.set(b"V".to_vec(), Object::Array(Vec::new()))).unwrap();
            })
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=1 certification whose /DSS is a field node of nothing but /Kids, then /V [] added",
        file: || {
            let certified = sign_edited(&form(), Some(1), None, |doc| store_is_a_field_node(doc, &[], false));
            edit_after(&certified, |doc| {
                let root = doc.root().unwrap();
                let k = doc.get(root).as_dict().and_then(|c| c.get(b"DSS").and_then(Object::as_ref)).unwrap();
                doc.update_dict(k, |k| k.set(b"V".to_vec(), Object::Array(Vec::new()))).unwrap();
            })
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=1 certification over a store whose extension key holds data, then that data rewritten",
        file: || {
            edit_after(&sign_edited(&form(), Some(1), None, add_store_with_artifact), |doc| {
                let root = doc.root().unwrap();
                let store = doc.get(root).as_dict().and_then(|c| c.get(b"DSS").map(|d| (*doc.resolve(d)).clone())).unwrap();
                let artifact = store.as_dict().and_then(|s| s.get(b"PolicyArtifacts")).and_then(|a| a.as_array()?.first()?.as_ref()).unwrap();
                let mut d = Dict::new();
                d.set(b"Length".to_vec(), Object::Int(5));
                doc.set(artifact, Object::Stream(Stream::from_raw(d, b"other".to_vec())));
            })
        },
        rows: &[("Signature1", NotValid)],
    },
];

/// Sign `doc` as it is, with edits not yet saved: they go into the signing revision.
fn sign_edited(bytes: &[u8], certify: Option<u8>, field: Option<&str>, edit: impl FnOnce(&mut Document)) -> Vec<u8> {
    let mut doc = open(bytes);
    edit(&mut doc);
    pdfcraft_sign::sign(&doc, &id(), &opts(certify, field, [150.0, 230.0, 280.0, 270.0])).unwrap()
}

/// An unsigned signature field "Witness", on the page and in the form.
fn add_unsigned_signature_field(doc: &mut Document) {
    let mut w = Dict::new();
    w.set(b"Type".to_vec(), Object::name("Annot"));
    w.set(b"Subtype".to_vec(), Object::name("Widget"));
    w.set(b"FT".to_vec(), Object::name("Sig"));
    w.set(b"T".to_vec(), PdfString::text("Witness"));
    w.set(b"Rect".to_vec(), Object::Array([20, 20, 140, 60].map(Object::Int).to_vec()));
    w.set(b"P".to_vec(), Object::Ref(r(PAGE)));
    let w = doc.add(Object::Dict(w));
    doc.update_dict(r(PAGE), |p| {
        if let Some(Object::Array(a)) = p.get_mut(b"Annots") {
            a.push(Object::Ref(w));
        }
    })
    .unwrap();
    edit_form(doc, |form| {
        if let Some(Object::Array(fields)) = form.get_mut(b"Fields") {
            fields.push(Object::Ref(w));
        }
    });
}

/// Changes the classifier before #7032 permitted, which the operations recogniser refuses: each
/// refusal is intended. Run beside it in shadow, the recogniser was never more permissive, and
/// these were the only cases of this table where it was stricter.
const NEWLY_REFUSED: &[Case] = &[
    Case {
        name: "an approval signature, then an unsigned signature field added (as in PDFBOX-6236)",
        file: || edit_after(&sign(&form(), None, None), add_unsigned_signature_field),
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "an approval signature, then a signing step that also repaints a field whose value is unchanged (as in PDFBOX-4907)",
        file: || {
            sign_edited(&sign(&form(), None, None), None, None, |doc| {
                let ap = appearance(doc, "Ann");
                doc.update_dict(r(NAME), |w| w.set(b"AP".to_vec(), ap)).unwrap();
            })
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=2 certification, then the empty field signed with its name and actions changed",
        file: || {
            sign_edited(&sign(&form(), Some(2), None), None, Some("Approver"), |doc| {
                doc.update_dict(r(6), |w| {
                    w.set(b"T".to_vec(), PdfString::text("Approver"));
                    w.set(b"AA".to_vec(), Object::Dict(Dict::new()));
                })
                .unwrap();
            })
        },
        rows: &[("Signature1", NotValid)],
    },
    Case {
        name: "a P=2 certification, then the form's /SigFlags changed with nothing signed",
        file: || edit_after(&sign(&form(), Some(2), None), |doc| edit_form(doc, |form| form.set(b"SigFlags".to_vec(), Object::Int(1)))),
        rows: &[("Signature1", NotValid)],
    },
];

/// Every case's rows, as each one is and as it must be; the ones that differ, said in full. A
/// row that must not be Valid must be refused for what changed: Invalid, with changes listed
/// that the signature does not permit, none of them its signed version being unreadable. An
/// Unknown row, or a fixture whose signed version can't be read, passes for no attack.
fn judge(cases: &[Case]) -> Vec<String> {
    let trust = trust();
    let mut wrong = Vec::new();
    for case in cases {
        let bytes = (case.file)();
        let rows = signatures(&open(&bytes), &bytes, &trust);
        for (field, expect) in case.rows {
            let Some(row) = rows.iter().find(|s| s.field == *field && s.signed) else {
                wrong.push(format!("{}: no signed row {field}", case.name));
                continue;
            };
            let as_expected = match expect {
                Valid => row.status == Status::Valid,
                NotValid => {
                    row.status == Status::Invalid
                        && matches!(&row.modification, Modification::Disallowed(k) if !k.contains(&pdfcraft_sign::kind::UNREADABLE))
                }
            };
            if !as_expected {
                wrong.push(format!("{}: {field} is {:?}, {:?}, expected {expect:?}; {:?}", case.name, row.status, row.modification, row.details));
            }
        }
    }
    wrong
}

#[test]
fn legitimate_workflows_keep_every_signature_valid() {
    let wrong = judge(LEGITIMATE);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn changes_no_signature_permits_are_not_valid() {
    let wrong = judge(ATTACKS);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn changes_refused_since_operations_explain_them_are_not_valid() {
    let wrong = judge(NEWLY_REFUSED);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The fill cases leave the earlier signature with permitted changes, not with none: the table
/// tests what follows a signature, not an untouched file.
#[test]
fn every_legitimate_case_changes_the_file_after_its_first_signature() {
    let trust = trust();
    for case in LEGITIMATE {
        let bytes = (case.file)();
        let first = signatures(&open(&bytes), &bytes, &trust).into_iter().find(|s| s.field == case.rows[0].0).unwrap();
        assert!(matches!(first.modification, Modification::Allowed(_)), "{}: {:?}", case.name, first.modification);
    }
}
