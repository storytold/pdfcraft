//! What a page's paths paint, as fills ([`page_fills`]), drawings ([`crate::page_paths`]) and
//! ruled lines ([`crate::painted_rules`]).

use super::*;

/// A page whose content is `content`, with `resources`.
fn painted(content: &str, resources: Dict) -> Document {
    page_with(|doc| (Object::Ref(doc.add(Stream::flate(Dict::new(), content.as_bytes()))), resources))
}

fn fill_rects(doc: &Document) -> Vec<[f64; 4]> {
    page_fills(doc, 0).unwrap().iter().map(|f| f.rect).collect()
}

/// A path whose four points go out along two edges and back along one of them encloses nothing:
/// it is not a box, however upright its edges are.
#[test]
fn a_path_back_along_its_own_edge_is_no_fill() {
    let doc = painted("0 g 0 0 m 20 0 l 20 20 l 20 0 l h f 100 100 m 120 100 l 120 120 l 100 120 l h f", Dict::new());
    assert_eq!(fill_rects(&doc), [[100.0, 100.0, 120.0, 120.0]], "only the real box is a fill");
}
