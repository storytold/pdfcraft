use super::*;
use crate::Session;
use pdfcraft_cos::Dict;

/// A PDF of 200 × 300 pages from objects numbered from 1 (object 1 the catalog).
fn pdf(objs: &[&str]) -> Arc<Vec<u8>> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    Arc::new(out)
}

const OBLIQUE: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Courier-Oblique /Encoding /WinAnsiEncoding >>";
const HELVETICA: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";

/// A form whose text field "name" (value "Ada") writes in Courier Oblique as /F1 of the form's
/// resources, with an appearance that names /F1 without resources of its own, and which goes to
/// its own page when clicked.
fn source() -> Arc<Vec<u8>> {
    source_with("/F1 10 Tf 0 g", "<< /N 6 0 R >>", "null")
}

/// [`source`] with the field's `/DA` `da` and `/AP` `looks`, and an object 7.
fn source_with(da: &str, looks: &str, seventh: &str) -> Arc<Vec<u8>> {
    let look = "/Tx BMC BT /F1 10 Tf 2 4 Td (Ada) Tj ET EMC";
    let ap = format!("<< /Type /XObject /Subtype /Form /BBox [0 0 160 20] /Length {} >>\nstream\n{look}\nendstream", look.len());
    pdf(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /DA (/F1 0 Tf 0 g) /DR << /Font << /F1 5 0 R >> >> >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>",
        &format!(
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Ada) /DA ({da}) /Rect [20 250 180 270] /P 3 0 R \
             /AP {looks} /A << /S /GoTo /D [3 0 R /Fit] >> >>"
        ),
        OBLIQUE,
        &ap,
        seventh,
    ])
}

/// A form that already has a field "name" and whose resources call Helvetica /F1, plus an
/// appearance stream byte-identical to the source's.
fn target() -> Arc<Vec<u8>> {
    let look = "/Tx BMC BT /F1 10 Tf 2 4 Td (Ada) Tj ET EMC";
    let ap = format!("<< /Type /XObject /Subtype /Form /BBox [0 0 160 20] /Length {} >>\nstream\n{look}\nendstream", look.len());
    pdf(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /DA (/F1 0 Tf 0 g) /DR << /Font << /F1 5 0 R >> >> >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Bob) /DA (/F1 10 Tf 0 g) /Rect [20 50 180 70] /P 3 0 R /AP << /N 6 0 R >> >>",
        HELVETICA,
        &ap,
    ])
}

fn cos(s: &Session, id: DocId) -> pdfcraft_cos::Document {
    pdfcraft_cos::Document::open(s.get(id).unwrap().bytes.clone()).unwrap()
}

fn dict(doc: &pdfcraft_cos::Document, o: &Object) -> Dict {
    doc.resolve(o).as_dict().cloned().unwrap()
}

/// The base font a font resource name `name` means in resources `res`.
fn base_font(doc: &pdfcraft_cos::Document, res: &Dict, name: &[u8]) -> Option<Vec<u8>> {
    let fonts = dict(doc, res.get(b"Font")?);
    let font = dict(doc, fonts.get(name)?);
    font.name(b"BaseFont").map(<[u8]>::to_vec)
}

fn widget(doc: &pdfcraft_cos::Document, field: &pdfcraft_forms::Field) -> Dict {
    dict(doc, &Object::Ref(field.widgets[0].obj))
}

/// The font name `/DA` sets.
fn da_font(da: &str) -> Vec<u8> {
    let tokens: Vec<&str> = da.split_whitespace().collect();
    let at = tokens.iter().position(|t| *t == "Tf").unwrap();
    tokens[at - 2].trim_start_matches('/').as_bytes().to_vec()
}

#[test]
fn fields_copied_from_one_document_paste_into_another_with_their_font_and_look() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let a = s.open("a.pdf", None, source(), None).unwrap();
    let b = s.open("b.pdf", None, target(), None).unwrap();
    let mut clipboard = FieldClipboard::new(s.get(a).unwrap().copy_fields(vec![("name".into(), Vec::new())]).unwrap());
    // The copy is a snapshot: the source can change, or close.
    s.close(a);

    let paste = clipboard.paste(s.get(b).unwrap(), 0).unwrap();
    s.apply(b, paste).unwrap();
    assert_eq!(s.get(b).unwrap().can_undo(), Some("Paste fields"));
    let doc = cos(&s, b);
    let all = pdfcraft_forms::fields(&doc);
    let names: Vec<&str> = all.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    let ours = all.iter().find(|f| f.name == "name").unwrap();
    let pasted = all.iter().find(|f| f.name != "name").unwrap();
    assert!(pasted.name.starts_with("name"), "named after the original: {names:?}");
    assert_eq!((ours.value.as_slice(), pasted.value.as_slice()), (&["Bob".to_string()][..], &["Ada".to_string()][..]));
    assert_eq!(pasted.widgets[0].rect, [20.0, 250.0, 180.0, 270.0], "where it was");

    // Still Courier Oblique: the target's /F1 stays Helvetica and the pasted field names another.
    let form = dict(&doc, doc.get(doc.root().unwrap()).as_dict().unwrap().get(b"AcroForm").unwrap());
    let dr = dict(&doc, form.get(b"DR").unwrap());
    assert_eq!(base_font(&doc, &dr, b"F1").as_deref(), Some(&b"Helvetica"[..]));
    let font = da_font(&pasted.da);
    assert_ne!(font, b"F1");
    assert_eq!(base_font(&doc, &dr, &font).as_deref(), Some(&b"Courier-Oblique"[..]), "{}", pasted.da);
    assert_eq!(da_font(&ours.da), b"F1", "the target's own field is untouched");

    // The appearance draws in Courier Oblique too, and is the pasted field's own stream.
    let (w, own) = (widget(&doc, pasted), widget(&doc, ours));
    let normal = |w: &Dict| dict(&doc, w.get(b"AP").unwrap()).get(b"N").and_then(Object::as_ref).unwrap();
    assert_ne!(normal(&w), normal(&own), "not shared with an identical stream of the target");
    let ap = doc.get(normal(&w));
    let Object::Stream(ap) = &*ap else { panic!("not a stream") };
    let ap_res = dict(&doc, ap.dict.get(b"Resources").unwrap());
    assert_eq!(base_font(&doc, &ap_res, b"F1").as_deref(), Some(&b"Courier-Oblique"[..]));
    // A go-to the source's page means nothing here.
    assert!(w.get(b"A").is_none(), "{:?}", w.get(b"A"));

    // A second paste onto the page steps; it names another field again.
    let again = clipboard.paste(s.get(b).unwrap(), 0).unwrap();
    assert!(matches!(&again, Edit::PasteFields { offset, .. } if offset[0] > 0.0 && offset[1] < 0.0), "{again:?}");
    s.apply(b, again).unwrap();
    assert_eq!(pdfcraft_forms::fields(&cos(&s, b)).len(), 3);
}

#[test]
fn copying_fields_needs_fields_that_exist() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let a = s.open("a.pdf", None, source(), None).unwrap();
    let doc = s.get(a).unwrap();
    assert!(doc.copy_fields(vec![("nope".into(), Vec::new())]).is_err());
    assert!(doc.copy_fields(Vec::new()).is_err());
    assert!(doc.copy_fields(vec![("name".into(), vec![3])]).is_err(), "a widget the field doesn't have");
    let clip = doc.copy_fields(vec![("name".into(), vec![0])]).unwrap();
    let b = s.open("b.pdf", None, target(), None).unwrap();
    let before = s.get(b).unwrap().bytes.clone();
    let paste = Edit::PasteFields { page: 5, clip: Arc::new(clip), offset: [0.0, 0.0] };
    assert!(s.apply(b, paste).is_err(), "a page the target doesn't have");
    assert_eq!(s.get(b).unwrap().bytes, before, "nothing changed");
}

/// A form whose calculated text field "total" takes the form's default appearance and alignment
/// and sits on a layer, and whose radio group "choice" of two buttons (one on) has its default
/// appearance in an object of its own, naming /ZaDb.
fn calculated_source() -> Arc<Vec<u8>> {
    let look = "q 0 g 2 2 16 16 re f Q";
    let ap = format!("<< /Type /XObject /Subtype /Form /BBox [0 0 20 20] /Resources << >> /Length {} >>\nstream\n{look}\nendstream", look.len());
    pdf(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 7 0 R] /DA (/F1 9 Tf 0 0 1 rg) /Q 2 \
         /DR << /Font << /F1 5 0 R /ZaDb 12 0 R >> >> /CO [4 0 R] >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 8 0 R 9 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (total) /Rect [20 250 180 270] /P 3 0 R /OC 6 0 R \
         /AA << /C << /S /JavaScript /JS (1) >> >> >>",
        HELVETICA,
        "<< /Type /OCG /Name (Layer) >>",
        "<< /FT /Btn /Ff 49152 /T (choice) /V /a /DA 13 0 R /Kids [8 0 R 9 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Rect [20 200 40 220] /P 3 0 R /AS /a /AP << /N << /a 10 0 R /Off 11 0 R >> >> >>",
        "<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Rect [50 200 70 220] /P 3 0 R /AS /Off /AP << /N << /b 10 0 R /Off 11 0 R >> >> >>",
        &ap,
        &ap,
        "<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats >>",
        "(/ZaDb 0 Tf 0 g)",
    ])
}

/// A page without a form.
fn blank() -> Arc<Vec<u8>> {
    pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
        "<< /Type /Page /Parent 2 0 R >>",
    ])
}

#[test]
fn a_pasted_field_keeps_its_calculation_defaults_and_buttons_but_not_its_layer() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let a = s.open("a.pdf", None, calculated_source(), None).unwrap();
    let b = s.open("b.pdf", None, blank(), None).unwrap();
    let clip = s.get(a).unwrap().copy_fields(vec![("total".into(), Vec::new()), ("choice".into(), Vec::new())]).unwrap();
    assert_eq!(clip.left_out().unwrap(), crate::PasteLeftOut { actions: 0, layer: true, scripts: 1 }, "the layer is reported, the script kept");
    let paste = FieldClipboard::new(clip).paste(s.get(b).unwrap(), 0).unwrap();
    s.apply(b, paste).unwrap();
    let doc = cos(&s, b);
    let all = pdfcraft_forms::fields(&doc);
    let total = all.iter().find(|f| f.name == "total").unwrap();
    let choice = all.iter().find(|f| f.name == "choice").unwrap();

    let form = dict(&doc, doc.get(doc.root().unwrap()).as_dict().unwrap().get(b"AcroForm").unwrap());
    let co = doc.resolve(form.get(b"CO").unwrap()).as_array().cloned().unwrap();
    assert_eq!(co, vec![Object::Ref(total.obj)], "still calculated");

    let w = widget(&doc, total);
    assert!(w.get(b"OC").is_none(), "the source's layer is not carried");
    assert!(w.get(b"AA").is_some(), "a script is carried");
    let own = dict(&doc, &Object::Ref(total.obj));
    let da = own.get(b"DA").and_then(Object::as_string).map(pdfcraft_cos::PdfString::to_text).unwrap();
    assert!(da.ends_with(" 9 Tf 0 0 1 rg"), "the source form's default appearance is its own now: {da}");
    assert_eq!(own.int(b"Q"), Some(2));
    let dr = dict(&doc, form.get(b"DR").unwrap());
    assert_eq!(base_font(&doc, &dr, &da_font(&da)).as_deref(), Some(&b"Helvetica"[..]), "{da}");
    assert_eq!(base_font(&doc, &dr, b"ZaDb").as_deref(), Some(&b"ZapfDingbats"[..]), "an indirect /DA's font comes along");

    assert_eq!(choice.widgets.len(), 2);
    assert_eq!(choice.value, ["a".to_string()]);
    let states: Vec<Option<String>> = choice.widgets.iter().map(|w| w.on_state.clone()).collect();
    assert_eq!(states, [Some("a".into()), Some("b".into())]);
    let normal =
        |w: &Dict, state: &[u8]| dict(&doc, dict(&doc, w.get(b"AP").unwrap()).get(b"N").unwrap()).get(state).and_then(Object::as_ref).unwrap();
    let (first, second) = (dict(&doc, &Object::Ref(choice.widgets[0].obj)), dict(&doc, &Object::Ref(choice.widgets[1].obj)));
    assert_ne!(normal(&first, b"a"), normal(&second, b"b"), "each button draws with a stream of its own");
}

/// More objects than one paste may carry.
const TOO_MANY: usize = MAX_IMPORT_OBJECTS + 1;

/// A form like [`source`] whose page holds more objects than a paste may carry, and whose field
/// "name" uses none of them.
fn big_page_source() -> Arc<Vec<u8>> {
    let contents: String = (7..7 + TOO_MANY).map(|n| format!("{n} 0 R ")).collect();
    let page = format!("<< /Type /Page /Parent 2 0 R /Annots [4 0 R] /Contents [{contents}] >>");
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /DR << /Font << /F1 5 0 R >> >> >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_string(),
        page,
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Ada) /DA (/F1 10 Tf 0 g) /Rect [20 250 180 270] /P 3 0 R >>".to_string(),
        OBLIQUE.to_string(),
        "null".to_string(),
    ];
    objs.extend((0..TOO_MANY).map(|_| "<< >>".to_string()));
    pdf(&objs.iter().map(String::as_str).collect::<Vec<_>>())
}

#[test]
fn a_field_on_a_page_of_many_objects_pastes_without_carrying_the_page() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let a = s.open("a.pdf", None, big_page_source(), None).unwrap();
    let b = s.open("b.pdf", None, target(), None).unwrap();
    let clip = s.get(a).unwrap().copy_fields(vec![("name".into(), Vec::new())]).unwrap();
    let paste = FieldClipboard::new(clip).paste(s.get(b).unwrap(), 0).unwrap();
    s.apply(b, paste).unwrap();
    let doc = cos(&s, b);
    assert_eq!(pdfcraft_forms::fields(&doc).len(), 2);
    assert!(doc.object_numbers().len() < 100, "only the field and its font came along");
}

#[test]
fn a_field_that_uses_more_objects_than_a_paste_may_carry_is_refused() {
    let names: String = (0..TOO_MANY).map(|i| format!("/X{i} {} 0 R ", i + 7)).collect();
    let look = "/Tx BMC EMC";
    let ap = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 160 20] /Resources << /XObject << {names}>> >> /Length {} >>
stream
{look}
endstream",
        look.len()
    );
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>".to_string(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /DA (/Helv 10 Tf 0 g) /Rect [20 250 180 270] /P 3 0 R /AP << /N 6 0 R >> >>".to_string(),
        "null".to_string(),
        ap,
    ];
    objs.extend((0..TOO_MANY).map(|_| "<< >>".to_string()));
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let a = s.open("a.pdf", None, pdf(&objs.iter().map(String::as_str).collect::<Vec<_>>()), None).unwrap();
    let b = s.open("b.pdf", None, target(), None).unwrap();
    let before = s.get(b).unwrap().bytes.clone();
    let clip = s.get(a).unwrap().copy_fields(vec![("name".into(), Vec::new())]).unwrap();
    let paste = FieldClipboard::new(clip).paste(s.get(b).unwrap(), 0).unwrap();
    let err = s.apply(b, paste).unwrap_err().to_string();
    assert!(err.contains("copy fewer objects"), "{err}");
    assert_eq!(s.get(b).unwrap().bytes, before, "nothing changed");
}

/// The document [`target`] is after the field "name" of `source` is pasted into it, and the
/// pasted field.
fn pasted_into_target(source: Arc<Vec<u8>>) -> (pdfcraft_cos::Document, pdfcraft_forms::Field) {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let a = s.open("a.pdf", None, source, None).unwrap();
    let b = s.open("b.pdf", None, target(), None).unwrap();
    let clip = s.get(a).unwrap().copy_fields(vec![("name".into(), Vec::new())]).unwrap();
    let paste = FieldClipboard::new(clip).paste(s.get(b).unwrap(), 0).unwrap();
    s.apply(b, paste).unwrap();
    let doc = cos(&s, b);
    let pasted = pdfcraft_forms::fields(&doc).into_iter().find(|f| f.name != "name").unwrap();
    (doc, pasted)
}

#[test]
fn a_font_named_with_an_escape_comes_along() {
    let (doc, pasted) = pasted_into_target(source_with("/F#31 10 Tf 0 g", "<< /N 6 0 R >>", "null"));
    let form = dict(&doc, doc.get(doc.root().unwrap()).as_dict().unwrap().get(b"AcroForm").unwrap());
    let dr = dict(&doc, form.get(b"DR").unwrap());
    assert_eq!(base_font(&doc, &dr, &da_font(&pasted.da)).as_deref(), Some(&b"Courier-Oblique"[..]), "{}", pasted.da);
}

#[test]
fn looks_held_indirectly_keep_their_font() {
    for (looks, seventh) in [("7 0 R", "<< /N 6 0 R >>"), ("<< /N 7 0 R >>", "<< /On 6 0 R >>")] {
        let (doc, pasted) = pasted_into_target(source_with("/F1 10 Tf 0 g", looks, seventh));
        let ap = dict(&doc, widget(&doc, &pasted).get(b"AP").unwrap());
        let normal = ap.get(b"N").unwrap();
        let state = normal.as_dict().and_then(|states| states.get(b"On"));
        let look = doc.resolve(state.unwrap_or(normal));
        let Object::Stream(look) = &*look else { panic!("not a stream") };
        let res = dict(&doc, look.dict.get(b"Resources").unwrap());
        assert_eq!(base_font(&doc, &res, b"F1").as_deref(), Some(&b"Courier-Oblique"[..]), "{looks}");
    }
}

#[test]
fn only_the_copied_widgets_count_as_left_out() {
    let source = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [5 0 R 6 0 R] >>",
        "<< /FT /Tx /T (name) /Kids [5 0 R 6 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /Parent 4 0 R /Rect [20 200 40 220] /P 3 0 R >>",
        "<< /Type /Annot /Subtype /Widget /Parent 4 0 R /Rect [50 200 70 220] /P 3 0 R /OC 7 0 R /A << /S /GoTo /D [3 0 R /Fit] >> >>",
        "<< /Type /OCG /Name (Layer) >>",
    ]);
    let mut s = Session::new();
    let a = s.open("a.pdf", None, source, None).unwrap();
    let left_out = |widget: usize| s.get(a).unwrap().copy_fields(vec![("name".into(), vec![widget])]).unwrap().left_out().unwrap();
    assert_eq!(left_out(0), crate::PasteLeftOut::default());
    assert_eq!(left_out(1), crate::PasteLeftOut { actions: 1, layer: true, scripts: 0 });
}

/// A button that hides itself still hides itself where its name was taken, not the field there
/// that had the name.
#[test]
fn a_pasted_button_that_acts_on_itself_acts_on_the_pasted_one() {
    let source = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (name) /Rect [20 250 180 270] /P 3 0 R /A << /S /Hide /T 4 0 R >> >>",
    ]);
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let a = s.open("a.pdf", None, source, None).unwrap();
    let b = s.open("b.pdf", None, target(), None).unwrap();
    let mut clipboard = FieldClipboard::new(s.get(a).unwrap().copy_fields(vec![("name".into(), Vec::new())]).unwrap());
    let paste = clipboard.paste(s.get(b).unwrap(), 0).unwrap();
    s.apply(b, paste).unwrap();
    let doc = cos(&s, b);
    let all = pdfcraft_forms::fields(&doc);
    let pasted = all.iter().find(|f| f.name != "name").unwrap();
    let hide = dict(&doc, widget(&doc, pasted).get(b"A").unwrap());
    let targets = doc.resolve(hide.get(b"T").unwrap()).as_array().cloned().unwrap();
    let targets: Vec<String> = targets.iter().filter_map(|t| t.as_string().map(|t| t.to_text())).collect();
    assert_eq!(targets, [pasted.name.as_str()]);
}

#[test]
fn a_paste_onto_the_page_the_fields_came_from_steps_the_first_time() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let a = s.open("a.pdf", None, source(), None).unwrap();
    let b = s.open("b.pdf", None, target(), None).unwrap();
    let mut clipboard = FieldClipboard::new(s.get(a).unwrap().copy_fields(vec![("name".into(), Vec::new())]).unwrap());
    let offset = |e: &Edit| match e {
        Edit::PasteFields { offset, .. } => *offset,
        other => panic!("{other:?}"),
    };
    let elsewhere = clipboard.paste(s.get(b).unwrap(), 0).unwrap();
    assert_eq!(offset(&elsewhere), [0.0, 0.0], "into another document: where it was");
    let own = clipboard.paste(s.get(a).unwrap(), 0).unwrap();
    let o = offset(&own);
    assert!(o[0] > 0.0 && o[1] < 0.0, "onto its own page: right and down, off the original: {o:?}");
}

#[test]
fn a_copy_made_after_an_edit_is_another_copy() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let a = s.open("a.pdf", None, source(), None).unwrap();
    let copy = |s: &Session| s.get(a).unwrap().copy_fields(vec![("name".into(), Vec::new())]).unwrap();
    let first = copy(&s);
    assert_eq!(first, copy(&s), "the same fields of the document as it is");
    s.apply(a, Edit::PasteField { name: "name".into(), widgets: Vec::new(), page: 0, offset: [0.0, -40.0] }).unwrap();
    assert_ne!(first, copy(&s));
}

/// A field whose two widgets share one default appearance, held in an object, naming /F1 as
/// Courier Oblique.
fn shared_da_source() -> Arc<Vec<u8>> {
    pdf(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /DR << /Font << /F1 5 0 R >> >> >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [6 0 R 7 0 R] >>",
        "<< /FT /Tx /T (name) /V (Ada) /Kids [6 0 R 7 0 R] >>",
        OBLIQUE,
        "<< /Type /Annot /Subtype /Widget /Parent 4 0 R /Rect [20 250 180 270] /P 3 0 R /DA 8 0 R >>",
        "<< /Type /Annot /Subtype /Widget /Parent 4 0 R /Rect [20 200 180 220] /P 3 0 R /DA 8 0 R >>",
        "(/F1 10 Tf 0 g)",
    ])
}

#[test]
fn widgets_sharing_a_default_appearance_share_one_copy_of_it() {
    let (doc, pasted) = pasted_into_target(shared_da_source());
    let das: Vec<Object> = pasted.widgets.iter().map(|w| dict(&doc, &Object::Ref(w.obj)).get(b"DA").cloned().unwrap()).collect();
    assert!(das[0].as_ref().is_some() && das[0] == das[1], "one object, not a copy per widget: {das:?}");
    let da = doc.resolve(&das[0]).as_string().map(pdfcraft_cos::PdfString::to_text).unwrap();
    let form = dict(&doc, doc.get(doc.root().unwrap()).as_dict().unwrap().get(b"AcroForm").unwrap());
    let dr = dict(&doc, form.get(b"DR").unwrap());
    assert_eq!(base_font(&doc, &dr, &da_font(&da)).as_deref(), Some(&b"Courier-Oblique"[..]), "renamed where it is held: {da}");
    assert_eq!(base_font(&doc, &dr, b"F1").as_deref(), Some(&b"Helvetica"[..]));
}
