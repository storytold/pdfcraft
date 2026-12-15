//! Scaling pages that share a measuring scale with pages left as they are.

use std::sync::Arc;

use crate::{Edit, ScaleMode, ScaleOrientation, ScaleRequest, Session, SharedMeasures};
use pdfcraft_cos::{Document, ObjRef, Object};

/// Two 300×600 pages sharing scale 5 (1 pt = 1 ft), the second also using 6 (1 pt = 2 ft).
fn two_pages() -> Vec<u8> {
    let page = |vp: &str| format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 600] /VP [{vp}] >>");
    let vp = |m: u32| format!("<< /BBox [0 0 100 100] /Measure {m} 0 R >>");
    let rl = |c: u32| {
        format!("<< /Type /Measure /Subtype /RL /R (1 pt = {c} ft) /X [<< /U (ft) /C {c} >>] /D [<< /U (ft) /C 1 >>] /A [<< /U (sq ft) /C 1 >>] >>")
    };
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string(),
        page(&vp(5)),
        page(&format!("{} {}", vp(5), vp(6))),
        rl(1),
        rl(2),
    ];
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

fn halve(shared: SharedMeasures) -> ScaleRequest {
    ScaleRequest { width: 150.0, height: 300.0, mode: ScaleMode::Fit, orientation: ScaleOrientation::Exact, shared }
}

/// The scale each page's first viewport uses, and its `/X` factor, in the saved file.
fn scales(s: &Session, id: crate::DocId) -> Vec<(Object, f64)> {
    let doc = Document::open(Arc::clone(&s.get(id).unwrap().bytes)).unwrap();
    let pages = pdfcraft_organize::pages(&doc).unwrap();
    pages
        .iter()
        .map(|p| {
            let page = doc.get(p.obj).as_dict().cloned().unwrap();
            let vp = doc.resolve(page.get(b"VP").unwrap()).as_array().unwrap()[0].clone();
            let m = doc.resolve(&vp).as_dict().unwrap().get(b"Measure").unwrap().clone();
            let x = doc.resolve(doc.resolve(&m).as_dict().unwrap().get(b"X").unwrap()).as_array().unwrap()[0].clone();
            (m, doc.resolve(&x).as_dict().unwrap().get(b"C").unwrap().as_f64().unwrap())
        })
        .collect()
}

#[test]
fn the_document_lists_a_shared_scale_and_reusing_a_match_undoes_whole() {
    let mut s = Session::new();
    let id = s.open("scales.pdf", None, Arc::new(two_pages()), None).unwrap();
    let shared = s.get(id).unwrap().shared_scales(&[0], &halve(SharedMeasures::Split)).unwrap();
    let [one] = shared.as_slice() else { panic!("one shared scale: {shared:?}") };
    assert_eq!((one.measure, one.matches.iter().map(|m| m.measure).collect::<Vec<_>>()), (ObjRef::new(5, 0), vec![ObjRef::new(6, 0)]));
    let before = scales(&s, id);
    s.apply(id, Edit::ScalePages { pages: vec![0], request: halve(SharedMeasures::Reuse(vec![(ObjRef::new(5, 0), ObjRef::new(6, 0))])) }).unwrap();
    let after = scales(&s, id);
    assert_eq!(after[0], (Object::Ref(ObjRef::new(6, 0)), 2.0), "the halved page uses the matching scale");
    assert_eq!(after[1], before[1], "the page left alone keeps its scale");
    s.undo(id).unwrap();
    assert_eq!(scales(&s, id), before, "one undo gives both pages their scales back");
}
