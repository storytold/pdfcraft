//! PDF/A-2 6.2.10: a graphics state's blend mode is one ISO 32000-1 defines, and a page that
//! contains transparency, in a file without a PDF/A output intent, names its blending colour
//! space: its `/Group` dictionary has a `/CS` entry, which as any colour space in such a file is
//! not a device space without a default (6.2.4.3).
//!

use pdfcraft_cos::{Dict, Document, Object};

pub(crate) use craft_pdf::transparency::{Shared, page_draws_transparently, page_painting};

/// The default colour space resource name and component count for a device colour space name.
fn device_default_space(name: &[u8]) -> Option<(&'static [u8], i64)> {
    match name {
        b"DeviceGray" => Some((b"DefaultGray", 1)),
        b"DeviceRGB" => Some((b"DefaultRGB", 3)),
        b"DeviceCMYK" => Some((b"DefaultCMYK", 4)),
        _ => None,
    }
}

/// Whether `page` names a blending colour space PDF/A accepts without an output intent: its
/// `/Group` has a `/CS` that is a blending colour space (ISO 32000-1 and 32000-2 11.3.4:
/// `CalGray`, `CalRGB`, or an `ICCBased` space of 1, 3 or 4 components whose profile describes
/// gray, RGB or CMYK; not Lab, Indexed, Pattern, Separation or DeviceN), and not a device colour
/// space unless the page's resources give that device space a default (`DefaultGray`,
/// `DefaultRGB`, `DefaultCMYK`) that is itself such a space with as many components (ISO
/// 32000-1 8.6.5.6), as PDF/A-2 6.2.4.3 asks of any device colour.
pub(crate) fn page_names_blending_space(doc: &Document, page: &Dict) -> bool {
    let group = page.get(b"Group").map(|g| doc.resolve(g));
    let Some(cs) = group.as_deref().and_then(Object::as_dict).and_then(|g| g.get(b"CS")).map(|c| doc.resolve(c)) else { return false };
    let (default, components): (&[u8], i64) = match &*cs {
        Object::Name(n) => {
            let Some(space) = device_default_space(n) else { return false };
            space
        }
        Object::Array(a) => match a.as_slice() {
            [only] => {
                let Some(space) = doc.resolve(only).as_name().and_then(device_default_space) else {
                    return independent_blending_space(doc, a).is_some();
                };
                space
            }
            _ => return independent_blending_space(doc, a).is_some(),
        },
        _ => return false,
    };
    let resources = page.get(b"Resources").map(|r| doc.resolve(r));
    let spaces = resources.as_deref().and_then(Object::as_dict).and_then(|r| r.get(b"ColorSpace")).map(|c| doc.resolve(c));
    let space = spaces.as_deref().and_then(Object::as_dict).and_then(|s| s.get(default)).map(|d| doc.resolve(d));
    space.as_deref().and_then(Object::as_array).and_then(|a| independent_blending_space(doc, a)) == Some(components)
}

/// The number of components of the colour space array `a` when it is a device-independent
/// blending colour space: `CalGray` (1), `CalRGB` (3), or `ICCBased` with 1, 3 or 4 components
/// whose profile header, where it can be read (within the output intent's profile cap), says
/// gray, RGB or CMYK to match.
fn independent_blending_space(doc: &Document, a: &[Object]) -> Option<i64> {
    let family = a.first().map(|f| doc.resolve(f));
    // A CalGray or CalRGB space needs its dictionary, with the required `/WhitePoint` [X Y Z]: X
    // and Z positive, Y 1 (ISO 32000-1 Tables 63 and 64).
    let calibrated = || {
        let params = a.get(1).map(|p| doc.resolve(p));
        let white = params.as_deref().and_then(Object::as_dict).and_then(|d| d.get(b"WhitePoint")).map(|w| doc.resolve(w));
        let values: Option<Vec<f64>> = white.as_deref().and_then(Object::as_array).and_then(|w| w.iter().map(|v| doc.resolve(v).as_f64()).collect());
        matches!(values.as_deref(), Some(&[x, y, z]) if x > 0.0 && y == 1.0 && z > 0.0)
    };
    match family.as_deref().and_then(Object::as_name)? {
        b"CalGray" => calibrated().then_some(1),
        b"CalRGB" => calibrated().then_some(3),
        b"ICCBased" => {
            let profile = a.get(1).map(|p| doc.resolve(p));
            let Some(Object::Stream(s)) = profile.as_deref() else { return None };
            let components = s.dict.get(b"N").and_then(|n| doc.resolve(n).as_int())?;
            // ICC.1 header: the data colour space is bytes 16–19.
            let header: Option<i64> = match s.decoded_within(crate::MAX_ICC_PROFILE).ok().and_then(|data| data.get(16..20).map(<[u8]>::to_vec)) {
                Some(space) => match space.as_slice() {
                    b"GRAY" => Some(1),
                    b"RGB " => Some(3),
                    b"CMYK" => Some(4),
                    _ => return None,
                },
                None => None,
            };
            (matches!(components, 1 | 3 | 4) && header.is_none_or(|h| h == components)).then_some(components)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pdfcraft_cos::Document;

    use super::{Shared, page_draws_transparently, page_names_blending_space, page_painting};
    use crate::{Level, verify};

    fn build(objs: &[&str]) -> Document {
        let mut out = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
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
        let id = "/ID [<00112233445566778899AABBCCDDEEFF> <00112233445566778899AABBCCDDEEFF>]";
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R {id} >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        Document::open(Arc::new(out)).unwrap()
    }

    #[test]
    fn walks_soft_mask_transparency_group_for_unknown_blend_modes() {
        let doc = build(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 2 0 R /Group << /S /Transparency /CS [/CalRGB << /WhitePoint [0.9505 1 1.089] >>] >> /Resources << /ExtGState << /G0 << /SMask << /Type /Mask /S /Luminosity /G 4 0 R >> >> >> >> >>",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /ExtGState << /G1 << /BM /MaskCustom >> >> >> /Length 0 >>\nstream\n\nendstream",
        ]);
        let page = &pdfcraft_model::pages(&doc)[0];
        let painting = page_painting(&doc, &page.dict, &mut Shared::default());
        assert!(painting.transparency);
        assert_eq!(painting.unknown_blend_modes, ["MaskCustom"]);
        let messages: Vec<String> = verify(&doc, Level::A2b).into_iter().filter(|i| i.clause == "6.2.10").map(|i| i.message).collect();
        assert_eq!(messages, ["A graphics state uses the blend mode MaskCustom, which ISO 32000-1 doesn't define"]);
    }

    #[test]
    fn resolves_indirect_subtypes_and_transparency_group_kinds() {
        // Indirect `/Image` subtype on an image with `/SMaskInData 1`.
        let doc = build(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 2 0 R /Resources << /XObject << /Im 4 0 R >> >> >>",
            "<< /Type /XObject /Subtype 5 0 R /Width 1 /Height 1 /SMaskInData 1 /Length 0 >>\nstream\n\nendstream",
            "/Image",
        ]);
        let page = &pdfcraft_model::pages(&doc)[0];
        assert!(page_painting(&doc, &page.dict, &mut Shared::default()).transparency);

        // Indirect `/Transparency` group kind `/S` on a form XObject.
        let doc = build(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 2 0 R /Resources << /XObject << /Fm 4 0 R >> >> >>",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Group << /S 5 0 R >> /Length 0 >>\nstream\n\nendstream",
            "/Transparency",
        ]);
        let page = &pdfcraft_model::pages(&doc)[0];
        assert!(page_painting(&doc, &page.dict, &mut Shared::default()).transparency);

        // Indirect `/Type3` subtype on a font with translucent resources and an unknown blend mode.
        let doc = build(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 2 0 R /Resources << /Font << /F0 4 0 R >> >> >>",
            "<< /Type /Font /Subtype 5 0 R /Resources << /ExtGState << /G << /ca 0.5 /BM /T3Mode >> >> >> >>",
            "/Type3",
        ]);
        let page = &pdfcraft_model::pages(&doc)[0];
        let painting = page_painting(&doc, &page.dict, &mut Shared::default());
        assert!(painting.transparency);
        assert_eq!(painting.unknown_blend_modes, ["T3Mode"]);
    }

    #[test]
    fn accepts_single_element_device_colour_array_with_default_space() {
        let cal_rgb = "[/CalRGB << /WhitePoint [0.9505 1 1.089] >>]";
        let doc = build(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R] /Count 4 /MediaBox [0 0 200 200] >>",
            &format!(
                "<< /Type /Page /Parent 2 0 R /Group << /S /Transparency /CS [/DeviceRGB] >> /Resources << /ColorSpace << /DefaultRGB {cal_rgb} >> >> >>"
            ),
            &format!(
                "<< /Type /Page /Parent 2 0 R /Group << /S /Transparency /CS [7 0 R] >> /Resources << /ColorSpace << /DefaultRGB {cal_rgb} >> >> >>"
            ),
            "<< /Type /Page /Parent 2 0 R /Group << /S /Transparency /CS [/DeviceRGB] >> /Resources << >> >>",
            &format!(
                "<< /Type /Page /Parent 2 0 R /Group << /S /Transparency /CS [/DeviceRGB /Extra] >> /Resources << /ColorSpace << /DefaultRGB {cal_rgb} >> >> >>"
            ),
            "/DeviceRGB",
        ]);
        let pages = pdfcraft_model::pages(&doc);
        assert!(page_names_blending_space(&doc, &pages[0].dict));
        assert!(page_names_blending_space(&doc, &pages[1].dict));
        assert!(!page_names_blending_space(&doc, &pages[2].dict));
        assert!(!page_names_blending_space(&doc, &pages[3].dict));
    }

    #[test]
    fn a_transparency_group_alone_does_not_paint_transparently() {
        let doc = build(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 2 0 R /Resources << /XObject << /Fm 4 0 R >> >> >>",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Group << /S /Transparency >> /Length 0 >>\nstream\n\nendstream",
        ]);
        let page = &pdfcraft_model::pages(&doc)[0];
        assert!(page_painting(&doc, &page.dict, &mut Shared::default()).transparency);
        assert!(!crate::page_uses_transparency(&doc, &page.dict));

        // The same group with a constant alpha below 1 inside it.
        let doc = build(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 2 0 R /Resources << /XObject << /Fm 4 0 R >> >> >>",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Group << /S /Transparency >> /Resources << /ExtGState << /G << /ca 0.5 >> >> >> /Length 0 >>\nstream\n\nendstream",
        ]);
        let page = &pdfcraft_model::pages(&doc)[0];
        assert!(crate::page_uses_transparency(&doc, &page.dict));
    }

    #[test]
    fn only_the_shared_resources_a_page_names_count_for_what_it_draws() {
        let doc = build(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R] /Count 4 /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 2 0 R /Resources 7 0 R /Contents 8 0 R >>",
            "<< /Type /Page /Parent 2 0 R /Resources 7 0 R /Contents [9 0 R 10 0 R] >>",
            "<< /Type /Page /Parent 2 0 R /Resources 7 0 R /Contents 11 0 R >>",
            "<< /Type /Page /Parent 2 0 R /Resources 7 0 R /Contents 9 0 R >>",
            "<< /ExtGState << /Half << /ca 0.5 >> /Opaque << /ca 1 >> >> /XObject << /Fm 12 0 R >> >>",
            "<< /Length 21 >>\nstream\n/Half gs 0 0 1 1 re f\nendstream",
            "<< /Length 23 >>\nstream\n/Opaque gs 0 0 1 1 re f\nendstream",
            "<< /Length 6 >>\nstream\n/Fm Do\nendstream",
            "<< /Filter /NoSuchFilter /Length 4 >>\nstream\nnope\nendstream",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /ExtGState << /G << /BM /Multiply >> >> >> /Length 5 >>\nstream\n/G gs\nendstream",
        ]);
        let pages = pdfcraft_model::pages(&doc);
        let draws: Vec<bool> = pages.iter().map(|p| page_draws_transparently(&doc, &p.dict)).collect();
        // Page 1 sets the translucent state; page 2 draws the blending form in its second stream;
        // page 3's content can't be read, so every entry counts; page 4 names neither.
        assert_eq!(draws, [true, true, true, false]);
        assert!(pages.iter().all(|p| crate::page_uses_transparency(&doc, &p.dict)));
    }

    #[test]
    fn only_the_shared_resources_a_drawn_form_names_count_for_what_it_draws() {
        // Each page draws one form, as a print-ready sheet does, and the forms share one resource
        // dictionary. Page 1's form sets the opaque state; page 2's the translucent one; page 3's
        // content can't be read, so every entry of its resources counts; page 4's draws a form of
        // those resources whose own content sets a blending state.
        let doc = build(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R] /Count 4 /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 2 0 R /Resources << /XObject << /P0 8 0 R >> >> /Contents 12 0 R >>",
            "<< /Type /Page /Parent 2 0 R /Resources << /XObject << /P0 9 0 R >> >> /Contents 12 0 R >>",
            "<< /Type /Page /Parent 2 0 R /Resources << /XObject << /P0 10 0 R >> >> /Contents 12 0 R >>",
            "<< /Type /Page /Parent 2 0 R /Resources << /XObject << /P0 11 0 R >> >> /Contents 12 0 R >>",
            "<< /ExtGState << /Half << /ca 0.5 >> /Opaque << /ca 1 >> >> /XObject << /Fm 13 0 R >> >>",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources 7 0 R /Length 23 >>
stream
/Opaque gs 0 0 1 1 re f
endstream",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources 7 0 R /Length 21 >>
stream
/Half gs 0 0 1 1 re f
endstream",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources 7 0 R /Filter /NoSuchFilter /Length 4 >>
stream
nope
endstream",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources 7 0 R /Length 6 >>
stream
/Fm Do
endstream",
            "<< /Length 6 >>
stream
/P0 Do
endstream",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /ExtGState << /G << /BM /Multiply >> >> >> /Length 5 >>
stream
/G gs
endstream",
        ]);
        let pages = pdfcraft_model::pages(&doc);
        let draws: Vec<bool> = pages.iter().map(|p| page_draws_transparently(&doc, &p.dict)).collect();
        assert_eq!(draws, [false, true, true, true]);
        assert!(pages.iter().all(|p| crate::page_uses_transparency(&doc, &p.dict)));
    }

    #[test]
    fn what_a_drawn_form_without_resources_names_of_the_pages_counts() {
        // Page 1 draws a form with no /Resources, which paints with the page's, and only the form
        // names the translucent state. Page 2 names the state through an escaped name.
        let doc = build(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 2 0 R /Resources 5 0 R /Contents 6 0 R >>",
            "<< /Type /Page /Parent 2 0 R /Resources 5 0 R /Contents 8 0 R >>",
            "<< /ExtGState << /Half << /ca 0.5 >> >> /XObject << /Fm 7 0 R >> >>",
            "<< /Length 6 >>
stream
/Fm Do
endstream",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length 21 >>
stream
/Half gs 0 0 1 1 re f
endstream",
            "<< /Length 23 >>
stream
/Hal#66 gs 0 0 1 1 re f
endstream",
        ]);
        let pages = pdfcraft_model::pages(&doc);
        let draws: Vec<bool> = pages.iter().map(|p| page_draws_transparently(&doc, &p.dict)).collect();
        assert_eq!(draws, [true, true]);
    }

    #[test]
    fn a_page_whose_content_is_damaged_partway_counts_every_entry() {
        // The stream breaks after naming the opaque state; the translucent one comes after the break.
        let doc = build(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 2 0 R /Resources << /ExtGState << /Half << /ca 0.5 >> /Opaque << /ca 1 >> >> >> /Contents 4 0 R >>",
            "<< /Filter /ASCIIHexDecode /Length 95 >>
stream
2F4F70617175652067732030203020312031207265206620zz202F48616C6620677320302030203120312072652066>
endstream",
        ]);
        let page = &pdfcraft_model::pages(&doc)[0];
        assert!(page_draws_transparently(&doc, &page.dict));
    }

    #[test]
    fn a_type3_font_a_graphics_state_selects_counts() {
        // `/G gs` selects the Type 3 font, listed as `/F` but never named by `Tf`, whose glyphs paint
        // translucently.
        let doc = build(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
            "<< /Type /Page /Parent 2 0 R /Resources << /ExtGState << /G << /Font [5 0 R 12] >> >> /Font << /F 5 0 R >> >> /Contents 4 0 R >>",
            "<< /Length 18 >>
stream
/G gs BT (A) Tj ET
endstream",
            "<< /Type /Font /Subtype /Type3 /Resources << /ExtGState << /H << /ca 0.5 >> >> >> >>",
        ]);
        let page = &pdfcraft_model::pages(&doc)[0];
        assert!(page_draws_transparently(&doc, &page.dict));
    }
}
