//! Edit a PDF ▸ Group: Image and Form artwork drawn as one Form.

use std::sync::Arc;

use pdfcraft_cos::Document;

use crate::images::{self, ImageChange};
use crate::tests::page_content_bytes;
use crate::{ObjectKind, ObjectTarget, group_objects};

fn image(index: usize) -> ObjectTarget {
    ObjectTarget { kind: ObjectKind::Image, index }
}

/// One page drawing `content`, with a 4x2 gray image as /Im0 and Helvetica as /F1.
fn page(content: &str) -> Document {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Im0 6 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        "<< /Type /XObject /Subtype /Image /Width 4 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 8 >>\nstream\n\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\u{0}\nendstream".into(),
    ];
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
    Document::open(Arc::new(out)).unwrap()
}

fn reopen(doc: &Document) -> Document {
    let bytes = pdfcraft_cos::write_incremental(doc, &pdfcraft_cos::SaveOptions::default()).unwrap();
    Document::open(Arc::new(bytes)).unwrap()
}

fn rects(doc: &Document) -> Vec<[f64; 4]> {
    images::page_images(doc, 0).unwrap().iter().map(|i| i.rect).collect()
}

fn near(a: [f64; 4], b: [f64; 4], slack: f64) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() <= slack)
}

const THREE: &str = "q 100 0 0 100 100 100 cm /Im0 Do Q q 150 0 0 150 300 300 cm /Im0 Do Q q 50 0 0 50 10 10 cm /Im0 Do Q";

#[test]
fn grouping_two_images_leaves_one_form_around_both_and_the_third_alone() {
    let mut doc = page(THREE);
    let group = group_objects(&mut doc, 0, &[image(0), image(1)]).unwrap();
    let now = images::page_images(&doc, 0).unwrap();
    assert_eq!(now.len(), 2, "two members became one item: {:?}", now.iter().map(|i| i.rect).collect::<Vec<_>>());
    let grouped = now.get(group.index).unwrap();
    assert!(grouped.is_form);
    assert!(near(grouped.rect, [100.0, 100.0, 450.0, 450.0], 2.0), "the form covers both members: {:?}", grouped.rect);
    assert_eq!(now.iter().filter(|i| !i.is_form).count(), 1, "the third stays a plain image");

    // Saved and reopened, it is still one form and the bytes name one form Do.
    let doc = reopen(&doc);
    assert_eq!(images::page_images(&doc, 0).unwrap().iter().filter(|i| i.is_form).count(), 1);
    let text = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    assert_eq!(text.matches(" Do").count(), 2, "one group and the third image: {text}");
}

#[test]
fn ungroup_restores_the_members_where_they_were() {
    let mut doc = page(THREE);
    let before = rects(&doc);
    let group = group_objects(&mut doc, 0, &[image(0), image(1)]).unwrap();
    images::change_image(&mut doc, 0, group.index, &ImageChange::Ungroup).unwrap();
    let after = rects(&doc);
    assert_eq!(after.len(), before.len());
    for rect in &before {
        assert!(after.iter().any(|a| near(*a, *rect, 1e-6)), "{rect:?} is back in {after:?}");
    }
}

#[test]
fn the_group_is_drawn_where_the_front_most_member_was() {
    let mut doc = page("q 100 0 0 100 100 100 cm /Im0 Do Q BT /F1 12 Tf 72 700 Td (Between) Tj ET q 150 0 0 150 300 300 cm /Im0 Do Q");
    group_objects(&mut doc, 0, &[image(0), image(1)]).unwrap();
    let text = String::from_utf8_lossy(&page_content_bytes(&doc, 0)).into_owned();
    let words = text.find("Between").unwrap();
    let group = text.find("PCGroup1 Do").unwrap();
    assert!(words < group, "the text that sat between the members is now behind the group: {text}");
    assert!(crate::text::text_blocks(&doc, 0).unwrap().iter().any(|b| b.editor_text.contains("Between")), "text between members stays editable");
}

fn refused(content: &str, targets: &[ObjectTarget]) -> String {
    let mut doc = page(content);
    let before = page_content_bytes(&doc, 0);
    let err = group_objects(&mut doc, 0, targets).unwrap_err().to_string();
    assert_eq!(page_content_bytes(&doc, 0), before, "a refusal changes nothing");
    err
}

#[test]
fn state_changes_between_members_refuse_the_group() {
    for between in ["0.5 g", "1 0 0 1 5 5 cm", "10 10 50 50 re W n", "/GS0 gs", "2 w"] {
        let content = format!("q 100 0 0 100 100 100 cm /Im0 Do Q {between} q 150 0 0 150 300 300 cm /Im0 Do Q");
        refused(&content, &[image(0), image(1)]);
    }
}

#[test]
fn members_in_different_graphics_states_refuse_the_group() {
    refused("q 100 0 0 100 100 100 cm /Im0 Do Q q 1 0 0 1 0 0 cm q 50 0 0 50 10 10 cm /Im0 Do Q Q", &[image(0), image(1)]);
}

#[test]
fn a_member_clipped_from_outside_refuses_the_group() {
    refused("0 0 400 400 re W n q 100 0 0 100 100 100 cm /Im0 Do Q q 150 0 0 150 300 300 cm /Im0 Do Q", &[image(0), image(1)]);
}

#[test]
fn bad_selections_are_refused() {
    refused(THREE, &[image(0)]);
    refused(THREE, &[image(0), image(0)]);
    refused(THREE, &[image(0), image(9)]);
    let with_text = format!("{THREE} BT /F1 12 Tf 72 700 Td (Words) Tj ET");
    refused(&with_text, &[image(1), ObjectTarget { kind: ObjectKind::Text, index: 0 }]);
}
