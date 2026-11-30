//! A named-layer signature appearance (layers n0–n4) in the real shell: the state drawn into it
//! follows trust and the interface language, the page redraws without a zoom change, and the page
//! badge stays whatever the state.

use std::sync::Arc;

use egui::{Pos2, Rect, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_engine::SignatureStatus;
use pdfcraft_ui_egui::PdfCraftApp;

use crate::gpu;
use crate::support::AppHarness as _;

/// A 400×300 page whose unsigned signature field (object 4) carries the named layers in the
/// geometry of a real layered appearance scaled by 4; every word and drawing is synthetic. n1, a
/// yellow question mark, is drawn into the square (146, 106)–(254, 214) of the page.
fn fixture() -> Vec<u8> {
    fixture_with(1)
}

/// [`fixture`], followed by blank pages up to `pages`.
fn fixture_with(pages: usize) -> Vec<u8> {
    fn form(bbox: &str, resources: &str, ops: &str) -> String {
        format!("<< /Type /XObject /Subtype /Form /BBox {bbox} /Resources {resources} /Length {} >>\nstream\n{ops}\nendstream", ops.len())
    }
    let helv = "<< /Font << /F1 13 0 R >> >>";
    let glyph = "1.08 0 0 1.08 46 6 cm";
    let blank: Vec<String> = (1..pages).map(|i| format!("{} 0 R", 14 + i)).collect();
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 5 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [3 0 R {}] /Count {pages} >>", blank.join(" ")),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 300] /Contents 14 0 R /Resources << /Font << /F1 13 0 R >> >> /Annots [4 0 R] >>"
            .to_string(),
        "<< /FT /Sig /T (Signature1) /Type /Annot /Subtype /Widget /F 132 /Rect [100 100 300 220] /P 3 0 R /AP << /N 6 0 R >> >>".to_string(),
        "<< /Fields [4 0 R] /SigFlags 3 >>".to_string(),
        form("[0 0 200 120]", "<< /XObject << /FRM 7 0 R >> >>", "q 1 0 0 1 0 0 cm /FRM Do Q"),
        form(
            "[0 0 200 120]",
            "<< /XObject << /n0 8 0 R /n1 9 0 R /n2 10 0 R /n3 11 0 R /n4 12 0 R >> >>",
            &format!("q /n0 Do Q q {glyph} /n1 Do Q q /n2 Do Q q {glyph} /n3 Do Q q /n4 Do Q"),
        ),
        form("[0 0 100 100]", "<< >>", "% DSBlank"),
        form(
            "[0 0 100 100]",
            "<< >>",
            "q 1 0.84 0.2 rg 0.55 0.4 0 RG 3 w 30 72 m 30 88 42 98 56 98 c 72 98 84 88 84 74 c 66 50 l 58 28 l 44 28 l 44 48 l h B 44 6 14 14 re B Q",
        ),
        form("[0 0 200 120]", helv, "BT /F1 13.6 Tf 1 0 0 1 8 62.4 Tm (Digitally signed by) Tj 1 0 0 1 8 48.8 Tm (Test Signer) Tj ET"),
        form("[0 0 100 100]", "<< >>", "% DSBlank"),
        form("[0 84 200 120]", helv, "BT /F1 18.8 Tf 1 0 0 1 8 93.2 Tm (Signature Not Verified) Tj ET"),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        "<< /Length 44 >>\nstream\nBT /F1 14 Tf 20 270 Td (Contract text) Tj ET\nendstream".to_string(),
    ];
    objs.extend((1..pages).map(|_| "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 300] >>".to_string()));
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (k, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", k + 1).as_bytes());
    }
    let start = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in &offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF", objs.len() + 1).as_bytes());
    out
}

/// Sign the fixture's field without touching its appearance: reserve `/ByteRange` and
/// `/Contents`, hash the ranges and embed a detached CMS.
fn signed(id: &pdfcraft_engine::sign::pkcs12::DigitalId) -> Vec<u8> {
    sign(id, fixture(), |_| {})
}

/// [`signed`] for `file`, with `more` entries in the signature dictionary.
fn sign(id: &pdfcraft_engine::sign::pkcs12::DigitalId, file: Vec<u8>, more: impl FnOnce(&mut pdfcraft_cos::Dict)) -> Vec<u8> {
    use pdfcraft_cos::{Dict, ObjRef, Object, PdfString};
    const MARK: &str = "0 1111111111 2222222222 3333333333";
    const RESERVE: usize = 8192;
    let mut doc = pdfcraft_cos::Document::open(Arc::new(file)).unwrap();
    let mut v = Dict::new();
    v.set(b"Type".to_vec(), Object::name("Sig"));
    v.set(b"SubFilter".to_vec(), Object::name("ETSI.CAdES.detached"));
    v.set(b"ByteRange".to_vec(), Object::Array([0, 1_111_111_111, 2_222_222_222, 3_333_333_333].map(Object::Int).to_vec()));
    v.set(b"Contents".to_vec(), Object::String(PdfString { bytes: vec![0; RESERVE], hex: true }));
    v.set(b"M".to_vec(), PdfString::literal(b"D:20261002120000+01'00'".to_vec()));
    more(&mut v);
    let certifies = v.get(b"Reference").is_some();
    let sig = doc.add(Object::Dict(v));
    doc.update_dict(ObjRef::new(4, 0), |d| d.set(b"V".to_vec(), Object::Ref(sig))).unwrap();
    if certifies {
        // A certification is the signature the catalog's /Perms /DocMDP names (ISO 32000-2, 12.8.2.2).
        let mut perms = Dict::new();
        perms.set(b"DocMDP".to_vec(), Object::Ref(sig));
        let root = doc.root().unwrap();
        doc.update_dict(root, |c| c.set(b"Perms".to_vec(), Object::Dict(perms))).unwrap();
    }
    let save = pdfcraft_cos::SaveOptions { object_streams: false, ..Default::default() };
    let mut out = pdfcraft_cos::write_incremental(&doc, &save).unwrap();
    let br = out.windows(MARK.len()).position(|w| w == MARK.as_bytes()).unwrap();
    let cstart = br + out[br..].windows(8).position(|w| w == b"<0000000").unwrap();
    let cend = cstart + RESERVE * 2 + 2;
    let mut range = format!("0 {cstart} {cend} {}", out.len() - cend).into_bytes();
    range.resize(MARK.len(), b' ');
    out[br..br + MARK.len()].copy_from_slice(&range);
    let alg = id.key.preferred_digest();
    let digest = alg.digest(&[&out[..cstart], &out[cend..]]);
    let cms = pdfcraft_engine::sign::cms::sign_detached(&id.key, &id.certificate, &id.chain, alg, &digest).unwrap();
    let hex: Vec<u8> = cms.iter().flat_map(|b| format!("{b:02X}").into_bytes()).collect();
    out[cstart + 1..cstart + 1 + hex.len()].copy_from_slice(&hex);
    out
}

/// Let the page render finish.
fn settle(h: &mut Harness<'static, PdfCraftApp>) {
    for _ in 0..400 {
        h.run_steps(1);
        if !h.state().render_pending() {
            h.run_steps(2);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the page never finished rendering");
}

/// The screen point of page point (x, y) on the 400×300 page.
fn at(h: &Harness<'static, PdfCraftApp>, x: f32, y: f32) -> Pos2 {
    let r = h.state().views[0].page_screen_rect(0).expect("page 1 on screen");
    pos2(r.left() + x / 400.0 * r.width(), r.top() + (300.0 - y) / 300.0 * r.height())
}

/// How many rendered pixels in n1's square are within 40 of `rgb` on every channel.
fn in_n1_square(h: &mut Harness<'static, PdfCraftApp>, rgb: [u8; 3]) -> usize {
    let ppp = h.ctx.pixels_per_point();
    let square = Rect::from_two_pos(at(h, 146.0, 106.0), at(h, 254.0, 214.0));
    let image = h.render().unwrap();
    let (x0, y0, x1, y1) = ((square.left() * ppp) as u32, (square.top() * ppp) as u32, (square.right() * ppp) as u32, (square.bottom() * ppp) as u32);
    (y0..y1.min(image.height()))
        .flat_map(|y| (x0..x1.min(image.width())).map(move |x| (x, y)))
        .filter(|&(x, y)| image.get_pixel(x, y).0.iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= 40))
        .count()
}

/// The rendered pixels of n4's caption strip, (100, 184)–(300, 220) of the page.
fn caption_strip(h: &mut Harness<'static, PdfCraftApp>) -> Vec<u8> {
    let ppp = h.ctx.pixels_per_point();
    let strip = Rect::from_two_pos(at(h, 100.0, 184.0), at(h, 300.0, 220.0));
    let image = h.render().unwrap();
    let (x0, y0, x1, y1) = ((strip.left() * ppp) as u32, (strip.top() * ppp) as u32, (strip.right() * ppp) as u32, (strip.bottom() * ppp) as u32);
    (y0..y1.min(image.height())).flat_map(|y| (x0..x1.min(image.width())).map(move |x| (x, y))).flat_map(|(x, y)| image.get_pixel(x, y).0).collect()
}

/// Redraw the open document with `captions`, invalidate every view's page cache, and return the
/// caption's rendered pixels.
fn redraw_captions(h: &mut Harness<'static, PdfCraftApp>, captions: pdfcraft_engine::sign::StatusCaptions) -> Vec<u8> {
    let app = h.state_mut();
    app.session.set_signature_captions(captions);
    for view in &mut app.views {
        view.invalidate_content();
    }
    settle(h);
    caption_strip(h)
}

/// How many nodes read `label` while the pointer rests on the signature: the badge's tooltip adds
/// one, a widget without a badge none.
fn hovered(h: &mut Harness<'static, PdfCraftApp>, label: &str) -> usize {
    h.hover_at(at(h, 120.0, 130.0));
    h.run_steps(3);
    let n = h.query_all_by_label(label).count();
    h.hover_at(pos2(5.0, 5.0));
    h.run_steps(2);
    n
}

/// The app with `bytes` open in `lang`, the left panel closed, settled.
fn harness(bytes: Vec<u8>, lang: &'static str) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", lang).unwrap();
            app.open_bytes(&egui::Context::default(), "signed.pdf", None, bytes).expect("opens");
            app.set_option(&egui::Context::default(), "left", "closed").unwrap();
            // Field highlights tint the widget; these tests read the colours its appearance draws.
            app.set_option(&egui::Context::default(), "fields", "off").unwrap();
            app
        }
    });
    settle(&mut h);
    h
}

#[test]
fn named_layers_follow_trust_and_language_and_keep_the_badge() {
    let _gpu = gpu();
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let id = pdfcraft_engine::sign::pkcs12::open(&p12, "test").unwrap();
    let anchor = id.chain.first().cloned().unwrap_or_else(|| id.certificate.clone());
    let mut h = harness(signed(&id), "en");
    let (amber, green) = ([0xE6, 0x86, 0x19], [0x2D, 0x9D, 0x78]);
    let doc_id = h.state().views[0].id;
    // Untrusted: the appearance draws the unknown state, and the badge stays.
    assert_eq!(h.state().session.get(doc_id).unwrap().signatures[0].status, SignatureStatus::Unknown);
    let unknown = in_n1_square(&mut h, amber);
    assert!(unknown > 100, "n1 shows the unknown icon: {unknown} amber pixels");
    assert!(
        hovered(&mut h, "Signature validity is unknown") > h.query_all_by_label("Signature validity is unknown").count(),
        "an unknown signature keeps its badge"
    );
    // Trusted: the same page, at the same zoom, redraws in the valid state. The badge stays:
    // whether the layers are visible is the document's to decide.
    let zoom = h.state().views[0].zoom();
    h.state_mut().apply_trusted_certificates(vec![anchor]);
    settle(&mut h);
    assert_eq!(h.state().session.get(doc_id).unwrap().signatures[0].status, SignatureStatus::Valid);
    assert_eq!(h.state().views[0].zoom(), zoom);
    let (valid, unknown) = (in_n1_square(&mut h, green), in_n1_square(&mut h, amber));
    assert!(valid > 100 && unknown < 10, "n1 redraws in the valid state: {valid} green, {unknown} amber pixels");
    assert!(hovered(&mut h, "Signature is valid") > h.query_all_by_label("Signature is valid").count(), "a valid signature keeps its badge");
    // The interface language changes the caption, on the page as well as in the document.
    if crate::support::skip_without_catalogs("the German captions of named_layers_follow_trust_and_language_and_keep_the_badge") {
        return;
    }
    let english = caption_strip(&mut h);
    h.set_option("language", "de").unwrap();
    settle(&mut h);
    // Compared whole, not with assert_ne!: a failure would print both strips, byte by byte.
    assert!(caption_strip(&mut h) != english, "the page redraws the caption");
    let text = pdfcraft_engine::export::Exporter::new(h.state().session.get(doc_id).unwrap()).text_of(&[0]).unwrap();
    let de = pdfcraft_ui_egui::i18n::tr(pdfcraft_ui_egui::i18n::Lang::from_code("de").unwrap(), "Signature valid");
    assert!(text.contains(de), "{text:?}");
}

#[test]
fn a_badge_tip_stays_hidden_while_a_dialog_covers_the_page() {
    // Tips are drawn above windows, so one over a dialog would show through it.
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let id = pdfcraft_engine::sign::pkcs12::open(&p12, "test").unwrap();
    let mut h = harness(signed(&id), "en");
    h.set_option("dialog", "about").unwrap();
    h.run_steps(2);
    let label = "Signature validity is unknown";
    assert_eq!(hovered(&mut h, label), h.query_all_by_label(label).count(), "no badge tip over a dialog");
}

#[test]
fn a_badge_tip_stays_off_where_a_comment_tip_would() {
    // Fill & Sign keeps its placement clear, and a freehand stroke isn't covered as it is drawn.
    use pdfcraft_ui_egui::QuickTool;
    use pdfcraft_ui_egui::comments::CommentTool;
    use pdfcraft_ui_egui::fill_sign::FillTool;
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let id = pdfcraft_engine::sign::pkcs12::open(&p12, "test").unwrap();
    let mut h = harness(signed(&id), "en");
    let label = "Signature validity is unknown";
    for (tool, tip) in [(QuickTool::Select, true), (QuickTool::Fill(FillTool::Text), false), (QuickTool::Comment(CommentTool::Ink), false)] {
        h.state_mut().quick_tool = tool;
        h.run_steps(2);
        assert_eq!(hovered(&mut h, label) > h.query_all_by_label(label).count(), tip, "{tool:?}");
    }
}

#[test]
fn arabic_caption_keeps_logical_word_order_on_page_and_in_extracted_text() {
    let _gpu = gpu();
    if pdfcraft_fonts::document_arabic_font().is_none() {
        eprintln!("skipping Arabic status-caption rendering: build without a craft-fonts Arab face");
        return;
    }
    if crate::support::skip_without_catalogs("arabic_caption_keeps_logical_word_order_on_page_and_in_extracted_text") {
        return;
    }
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let id = pdfcraft_engine::sign::pkcs12::open(&p12, "test").unwrap();
    let anchor = id.chain.first().cloned().unwrap_or_else(|| id.certificate.clone());
    let mut h = harness(signed(&id), "ar");
    h.state_mut().apply_trusted_certificates(vec![anchor]);
    settle(&mut h);

    let from_interface = caption_strip(&mut h);
    let logical = pdfcraft_engine::sign::StatusCaptions {
        valid: "التوقيع صالح".into(),
        unknown: "الصلاحية غير معروفة".into(),
        invalid: "التوقيع غير صالح".into(),
    };
    // The same words in display order, as a catalogue preordered for the screen would hold them.
    let reversed = |s: &str| s.split(' ').rev().collect::<Vec<_>>().join(" ");
    let display_order = pdfcraft_engine::sign::StatusCaptions {
        valid: reversed(&logical.valid),
        unknown: reversed(&logical.unknown),
        invalid: reversed(&logical.invalid),
    };
    assert_ne!(logical.valid, display_order.valid, "the regression needs a multiword caption");
    let doc_id = h.state().views[0].id;
    let doc = h.state().session.get(doc_id).unwrap();
    // The caption is drawn as outlines; text extraction reads it from its /ActualText.
    let text = pdfcraft_engine::export::Exporter::new(doc).text_of(&[0]).unwrap();
    assert!(text.contains(&logical.valid), "text extraction reads the caption in logical order: {text:?}");
    assert!(!text.contains(&display_order.valid), "{text:?}");

    let logical_render = redraw_captions(&mut h, logical);
    let double_reordered_render = redraw_captions(&mut h, display_order);
    // Compared whole: assert_eq! would print both strips, byte by byte.
    assert!(from_interface == logical_render, "the interface path renders the logical-order caption");
    assert!(from_interface != double_reordered_render, "display-order input reverses the rendered word order a second time");
}

#[test]
fn an_edit_on_another_page_that_changes_the_verdict_redraws_the_signature() {
    let _gpu = gpu();
    // A certification that allows no changes, on page 1. A comment on page 2 invalidates it, so
    // page 1 has to redraw although the edit was elsewhere.
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let id = pdfcraft_engine::sign::pkcs12::open(&p12, "test").unwrap();
    let anchor = id.chain.first().cloned().unwrap_or_else(|| id.certificate.clone());
    let bytes = sign(&id, fixture_with(2), |v| {
        let reference = b"[<< /Type /SigRef /TransformMethod /DocMDP /TransformParams << /Type /TransformParams /P 1 /V /1.2 >> >>]";
        v.set(b"Reference".to_vec(), pdfcraft_cos::Lexer::new(reference, 0).object().unwrap());
    });
    let mut h = harness(bytes, "en");
    h.state_mut().apply_trusted_certificates(vec![anchor]);
    settle(&mut h);
    let (green, red) = ([0x2D, 0x9D, 0x78], [0xD7, 0x37, 0x3F]);
    let doc_id = h.state().views[0].id;
    assert_eq!(h.state().session.get(doc_id).unwrap().signatures[0].status, SignatureStatus::Valid);
    let valid = in_n1_square(&mut h, green);
    assert!(valid > 100, "page 1 draws the valid state: {valid} green pixels");

    let shape = pdfcraft_engine::Shape::Rectangle { rect: [10.0, 10.0, 50.0, 50.0] };
    let note = pdfcraft_engine::NewAnnotation {
        page: 1,
        style: pdfcraft_engine::Style::default_for(&shape),
        shape,
        contents: String::new(),
        author: "Tester".into(),
    };
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::AddAnnotation(note)));
    settle(&mut h);
    assert_eq!(h.state().session.get(doc_id).unwrap().signatures[0].status, SignatureStatus::Invalid);
    let (invalid, valid) = (in_n1_square(&mut h, red), in_n1_square(&mut h, green));
    assert!(invalid > 100 && valid < 10, "page 1 redraws in the invalid state: {invalid} red, {valid} green pixels");
}

/// A text field, "name", below the signature on page 1.
const NAME_FIELD: &[u8] = b"<< /FT /Tx /T (name) /Type /Annot /Subtype /Widget /Rect [100 40 300 70] /P 3 0 R /DA (/Helv 12 Tf 0 g) >>";

/// `file` with `fields`, each one widget on page 1, added to its form.
fn with_fields(file: Vec<u8>, fields: &[&[u8]]) -> Vec<u8> {
    use pdfcraft_cos::{Lexer, ObjRef, Object};
    let mut doc = pdfcraft_cos::Document::open(Arc::new(file)).unwrap();
    for field in fields {
        let field = doc.add(Lexer::new(field, 0).object().unwrap());
        for (owner, key) in [(ObjRef::new(5, 0), &b"Fields"[..]), (ObjRef::new(3, 0), b"Annots")] {
            doc.update_dict(owner, |d| {
                if let Some(Object::Array(a)) = d.get_mut(key) {
                    a.push(Object::Ref(field));
                }
            })
            .unwrap();
        }
    }
    pdfcraft_cos::write_incremental(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap()
}

/// `file` with `field` added to the form and to `page`'s annotations.
fn with_field_on_page(file: Vec<u8>, field: &[u8], page: pdfcraft_cos::ObjRef) -> Vec<u8> {
    use pdfcraft_cos::{Lexer, ObjRef, Object};
    let mut doc = pdfcraft_cos::Document::open(Arc::new(file)).unwrap();
    let field = doc.add(Lexer::new(field, 0).object().unwrap());
    doc.update_dict(ObjRef::new(5, 0), |d| {
        if let Some(Object::Array(a)) = d.get_mut(b"Fields") {
            a.push(Object::Ref(field));
        }
    })
    .unwrap();
    doc.update_dict(page, |d| match d.get_mut(b"Annots") {
        Some(Object::Array(a)) => a.push(Object::Ref(field)),
        _ => {
            d.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(field)]));
        }
    })
    .unwrap();
    pdfcraft_cos::write_incremental(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap()
}

#[test]
fn copying_a_field_on_another_page_that_breaks_a_certification_redraws_the_signature() {
    let _gpu = gpu();
    // The certification on page 1 allows no changes; copying a field on page 2 invalidates it, so
    // page 1 must redraw although the copy was elsewhere.
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let id = pdfcraft_engine::sign::pkcs12::open(&p12, "test").unwrap();
    let anchor = id.chain.first().cloned().unwrap_or_else(|| id.certificate.clone());
    let field = b"<< /FT /Tx /T (name2) /Type /Annot /Subtype /Widget /Rect [100 40 300 70] /P 15 0 R /DA (/Helv 12 Tf 0 g) >>";
    let bytes = sign(&id, with_field_on_page(fixture_with(2), field, pdfcraft_cos::ObjRef::new(15, 0)), |v| {
        let reference = b"[<< /Type /SigRef /TransformMethod /DocMDP /TransformParams << /Type /TransformParams /P 1 /V /1.2 >> >>]";
        v.set(b"Reference".to_vec(), pdfcraft_cos::Lexer::new(reference, 0).object().unwrap());
    });
    let mut h = harness(bytes, "en");
    h.state_mut().apply_trusted_certificates(vec![anchor]);
    settle(&mut h);
    let (green, red) = ([0x2D, 0x9D, 0x78], [0xD7, 0x37, 0x3F]);
    let doc_id = h.state().views[0].id;
    assert_eq!(h.state().session.get(doc_id).unwrap().signatures[0].status, SignatureStatus::Valid);
    assert!(in_n1_square(&mut h, green) > 100, "page 1 draws the valid state");

    let ctx_h = h.ctx.clone();
    let copy = pdfcraft_engine::Edit::CopyField { name: "name2".into(), widget: 0, page: 1, count: 1, offset: [12.0, -12.0] };
    assert!(h.state_mut().apply_edit(&ctx_h, copy));
    settle(&mut h);
    assert_eq!(h.state().session.get(doc_id).unwrap().signatures[0].status, SignatureStatus::Invalid);
    let (invalid, valid) = (in_n1_square(&mut h, red), in_n1_square(&mut h, green));
    assert!(invalid > 100 && valid < 10, "page 1 redraws in the invalid state: {invalid} red, {valid} green pixels");
}

#[test]
fn a_value_typed_against_a_certification_shows_while_every_page_redraws() {
    // A certification that allows no changes: filling a field breaks it, so every page redraws,
    // the field's own included. Until that page's raster arrives, the value typed is drawn over it.
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let id = pdfcraft_engine::sign::pkcs12::open(&p12, "test").unwrap();
    let anchor = id.chain.first().cloned().unwrap_or_else(|| id.certificate.clone());
    let bytes = sign(&id, with_fields(fixture(), &[NAME_FIELD]), |v| {
        let reference = b"[<< /Type /SigRef /TransformMethod /DocMDP /TransformParams << /Type /TransformParams /P 1 /V /1.2 >> >>]";
        v.set(b"Reference".to_vec(), pdfcraft_cos::Lexer::new(reference, 0).object().unwrap());
    });
    let mut h = harness(bytes, "en");
    h.state_mut().apply_trusted_certificates(vec![anchor]);
    settle(&mut h);
    let doc_id = h.state().views[0].id;
    assert_eq!(h.state().session.get(doc_id).unwrap().signatures[0].status, SignatureStatus::Valid);

    let value = pdfcraft_engine::FieldValue::Text("Ada".into());
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::SetFieldValue { name: "name".into(), value }));
    assert_eq!(h.state().session.get(doc_id).unwrap().signatures[0].status, SignatureStatus::Invalid);
    assert!(h.state().views[0].session.forms.unbaked.contains(&("name".to_string(), 0)), "the value typed is pending until page 1 redraws");
}

#[test]
fn values_still_waiting_on_their_page_stay_pending_when_a_later_edit_redraws_every_page() {
    // A certification that allows filling in fields: the fill leaves every state as it was. Each
    // second edit changes the list, deleting the unsigned signature field or breaking the
    // certification with a comment, so every page redraws; neither moves a page, so the value typed
    // first stays pending, drawn over page 1's old raster until the new one arrives.
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let id = pdfcraft_engine::sign::pkcs12::open(&p12, "test").unwrap();
    let anchor = id.chain.first().cloned().unwrap_or_else(|| id.certificate.clone());
    let unsigned: &[u8] = b"<< /FT /Sig /T (Signature2) /Type /Annot /Subtype /Widget /Rect [100 230 300 280] /P 3 0 R >>";
    let shape = pdfcraft_engine::Shape::Rectangle { rect: [320.0, 20.0, 380.0, 80.0] };
    let style = pdfcraft_engine::Style::default_for(&shape);
    let comment = pdfcraft_engine::NewAnnotation { page: 0, style, shape, contents: String::new(), author: "Tester".into() };
    for second in [pdfcraft_engine::Edit::DeleteField { name: "Signature2".into() }, pdfcraft_engine::Edit::AddAnnotation(comment)] {
        let bytes = sign(&id, with_fields(fixture(), &[NAME_FIELD, unsigned]), |v| {
            let reference = b"[<< /Type /SigRef /TransformMethod /DocMDP /TransformParams << /Type /TransformParams /P 2 /V /1.2 >> >>]";
            v.set(b"Reference".to_vec(), pdfcraft_cos::Lexer::new(reference, 0).object().unwrap());
        });
        let mut h = harness(bytes, "en");
        h.state_mut().apply_trusted_certificates(vec![anchor.clone()]);
        settle(&mut h);
        let doc_id = h.state().views[0].id;
        let states = |h: &Harness<'static, PdfCraftApp>| {
            h.state().session.get(doc_id).unwrap().signatures.iter().map(|s| (s.field.clone(), s.status, s.verdict_shown)).collect::<Vec<_>>()
        };
        let before = states(&h);
        let value = pdfcraft_engine::FieldValue::Text("Ada".into());
        let ctx_h = h.ctx.clone();
        assert!(h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::SetFieldValue { name: "name".into(), value }));
        assert_eq!(states(&h), before, "the certification allows filling in a field");
        assert!(h.state().views[0].session.forms.unbaked.contains(&("name".to_string(), 0)));

        let label = second.label();
        let ctx_h = h.ctx.clone();
        assert!(h.state_mut().apply_edit(&ctx_h, second), "{label}");
        assert_ne!(states(&h), before, "{label} changes the list");
        assert!(h.state().views[0].session.forms.unbaked.contains(&("name".to_string(), 0)), "{label}: the value typed first is still pending");
    }
}

#[test]
fn a_file_opened_before_the_first_frame_is_drawn_in_the_interface_language() {
    // Files named at startup open before any frame, which is when the interface language used to
    // reach the captions: drawn in English, then again.
    if crate::support::skip_without_catalogs("a_file_opened_before_the_first_frame_is_drawn_in_the_interface_language") {
        return;
    }
    let p12 = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../sign/tests/data/ec-p256.p12")).unwrap();
    let id = pdfcraft_engine::sign::pkcs12::open(&p12, "test").unwrap();
    let mut app = crate::control::new_app();
    app.set_option(&egui::Context::default(), "language", "de").unwrap();
    app.open_bytes(&egui::Context::default(), "named.pdf", None, signed(&id)).expect("opens");
    let doc = app.session.get(app.views[0].id).unwrap();
    let text = pdfcraft_engine::export::Exporter::new(doc).text_of(&[0]).unwrap();
    assert!(text.contains("Gültigkeit unbekannt"), "{text:?}");
}
