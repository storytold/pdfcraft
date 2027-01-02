//! A hidden layer's content isn't drawn, but the state it sets still applies after it (ISO 32000-2
//! §8.11.3.2). Removing the layer must leave the rest of the page looking as it did.

use super::*;
use crate::sanitize::{Hidden, remove_hidden};

/// One page of `content`, whose `/OC /L` blocks are on a layer that is off.
fn off_layer_page(content: &str) -> Document {
    let mut doc = one_page(content.as_bytes(), "/Properties << /L 7 0 R >>", vec![b"<< /Type /OCG /Name (Off) >>".to_vec()]);
    let layers = || Object::Array(vec![Object::Ref(ObjRef::new(7, 0))]);
    let config = Object::Dict(Dict::from_iter([(b"OFF".to_vec(), layers())]));
    let root = doc.root().unwrap();
    doc.update_dict(root, |d| {
        d.set(b"OCProperties".to_vec(), Object::Dict(Dict::from_iter([(b"OCGs".to_vec(), layers()), (b"D".to_vec(), config)])));
    })
    .unwrap();
    doc
}

fn pixels(doc: &Document) -> Vec<u8> {
    let bytes = write_full(doc, &SaveOptions::default()).unwrap();
    let mut r = pdfcraft_render::PageRenderer::new(Arc::new(bytes), pdfcraft_render::RenderConfig::default());
    let out = r.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() });
    assert!(out.error.is_none(), "{:?}", out.error);
    out.rgba.to_vec()
}

/// `content` once its hidden layer is removed, having checked that the page looks the same and
/// isn't blank, and that nothing the layer showed is left.
fn removed(content_before: &str) -> String {
    let mut doc = off_layer_page(content_before);
    let before = pixels(&doc);
    assert!(before.chunks(4).any(|p| p[..3] != [255, 255, 255]), "the page shows something: {content_before}");
    remove_hidden(&mut doc, &[Hidden::HiddenLayers]).unwrap();
    let after = content(&doc, 0);
    assert!(pixels(&doc) == before, "the page changed: {content_before}\nbecame {after}");
    assert!(!after.contains("SECRET") && !after.contains("BDC"), "{after}");
    after
}

#[test]
fn what_follows_a_removed_layer_looks_the_same() {
    for content in [
        // Colour, line width and position set in the layer.
        "/OC /L BDC 1 0 0 rg 0 0 1 RG 9 w 1 0 0 1 60 40 cm 0 0 20 20 re f BT /F1 10 Tf (SECRET) Tj ET EMC 30 30 50 50 re B",
        // A text object that goes on after the layer, with the font and line set in it.
        "BT /OC /L BDC /F1 20 Tf 14 TL 20 200 Td (SECRET) Tj EMC 0 -50 Td (AB) Tj ET",
        // A font and a leading from a text object that ends in the layer.
        "/OC /L BDC BT /F1 20 Tf 20 200 TD 0 -30 TD (SECRET) Tj ET EMC BT 20 100 Td (AB) Tj T* (CD) Tj ET",
        // The quote operators move to the next line, and `"` sets the spacings.
        "BT /F1 20 Tf 30 TL 20 200 Td /OC /L BDC (SECRET) ' 4 6 (SECRET) \" EMC T* (A B) Tj ET",
        // A clipping path, painted by the layer as it is set.
        "/OC /L BDC 40 40 60 60 re W f EMC 1 0 0 rg 0 0 300 300 re f",
        // A saved state restored after the layer, and one restored in it.
        "/OC /L BDC q 0 1 0 rg EMC 20 20 40 40 re f Q 80 20 40 40 re f",
        "q 1 0 0 rg 2 0 0 2 0 0 cm /OC /L BDC 0 1 0 rg Q EMC 20 20 40 40 re f",
        // The layer paints a path begun before it: the next paint must not draw that path.
        "10 10 30 30 re /OC /L BDC f EMC 1 0 0 rg 100 100 30 30 re f",
        // Nor when a `Q` in the layer undoes what came with that paint.
        "10 10 30 30 re /OC /L BDC f Q EMC 1 0 0 rg 100 100 30 30 re f",
        "10 10 30 30 re /OC /L BDC q f Q EMC 1 0 0 rg 100 100 30 30 re f",
        // A `Q` gives back the place in the text, whichever text objects the layer ended and began.
        "BT /F1 20 Tf 20 100 Td /OC /L BDC q ET BT Q EMC (AB) Tj ET 20 20 40 40 re f",
        // Without a `q` it gives nothing back, and with one before the layer it does.
        "BT /F1 20 Tf 20 100 Td /OC /L BDC ET BT Q EMC (AB) Tj ET 20 20 40 40 re f",
        "BT /F1 20 Tf 20 100 Td q /OC /L BDC ET BT Q EMC (AB) Tj ET 20 20 40 40 re f",
        "BT /F1 20 Tf 20 100 Td /OC /L BDC q ET BT 9 9 Td (SECRET) Tj ET BT Q EMC (AB) Tj ET 20 20 40 40 re f",
    ] {
        removed(content);
    }
}

/// A layer whose state ends with it leaves nothing behind, neither its place nor its shapes.
#[test]
fn a_layer_that_restores_its_state_goes_whole() {
    let kept = "20 20 40 40 re f";
    for block in [
        "q 1 0 0 rg 2 0 0 2 0 0 cm 77 77 11 11 re W n BT /F1 10 Tf 77 77 Td (SECRET) Tj ET Q",
        "77 77 11 11 re f 77 77 m 99 99 l S",
        "BT 77 77 Td (SECRET) Tj ET",
    ] {
        let after = removed(&format!("/OC /L BDC {block} EMC {kept}"));
        assert_eq!(after.split_whitespace().collect::<Vec<_>>().join(" "), kept, "{block}");
    }
}

/// `q` and `Q` may cross the ends of a text object in the layer: its `BT` and `ET` stay paired.
#[test]
fn a_restore_across_a_text_object_leaves_it_balanced() {
    for (block, left) in
        [("BT q ET Q", "BT ET"), ("q BT Q ET", ""), ("BT q ET BT Q ET", ""), ("BT q ET BT ET Q", "BT ET"), ("BT Q ET Q", "BT Q ET Q")]
    {
        let after = removed(&format!("/OC /L BDC {block} EMC 20 20 40 40 re f"));
        assert_eq!(after.split_whitespace().collect::<Vec<_>>().join(" "), format!("{left} 20 20 40 40 re f").trim_start(), "{block}");
    }
}

/// Text before the operands an operator takes is ignored when drawing, so it must not stay with it.
#[test]
fn surplus_text_before_a_kept_operator_goes() {
    let after = removed("/OC /L BDC (SECRET) 1 0 0 rg [(SECRET)] 4 w EMC 20 20 40 40 re B");
    assert!(after.contains("1 0 0 rg") && after.contains("4 w"), "{after}");
}
