use super::{Session, pdf_of};
use crate::compare::OfficeFormat::{Docx, Html, HtmlSimple, Markdown, Pptx, Rtf};
use std::sync::Arc;

// Two pixels, red then green. The page alias is RGB, the Form's local alias is gray.
const RGB: &str = "BI /W 2 /H 1 /CS /Alias /BPC 8 /F [/AHx /Fl] ID 789cfbcfc0c0f09f010007fe01ff> EI";
const GRAY: &str = "BI /W 1 /H 1 /CS /Alias /BPC 8 /F /AHx ID 80> EI";

fn with_page(body: &str, form: &str, check: impl FnOnce(&crate::Document)) {
    let stream = |dict: &str, data: &str| format!("<<{dict} /Length {}>>\nstream\n{data}\nendstream", data.len());
    let spaces = "/Alias/DeviceRGB/Palette[/Indexed/DeviceRGB 1 <FF000000FF00>]/Cs1[/CalRGB<</WhitePoint[0.9505 1 1.089]>>] \
                  /Ink[/Separation/Black/DeviceGray<</FunctionType 2/Domain[0 1]/C0[1]/C1[0]/N 1>>]";
    let bytes = pdf_of(&[
        "<</Type/Catalog/Pages 2 0 R>>".into(),
        "<</Type/Pages/Kids[3 0 R]/Count 1/MediaBox[0 0 300 300]>>".into(),
        format!(
            "<</Type/Page/Parent 2 0 R/Contents 4 0 R/Resources<</Font<</F1<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>>>/ColorSpace<<{spaces}>>/XObject<</Fm 5 0 R/Im 6 0 R>>>>>>"
        ),
        stream("", body),
        stream(
            "/Type/XObject/Subtype/Form/BBox[0 0 100 100]/Resources<</ColorSpace<</Alias/DeviceGray/Local[/Indexed/DeviceRGB 1 <FF000000FF00>]>>/XObject<</Im 6 0 R>>>>",
            form,
        ),
        stream("/Type/XObject/Subtype/Image/Width 1/Height 1/BitsPerComponent 8/ColorSpace/DeviceGray", "Z"),
    ]);
    let mut session = Session::new();
    let id = session.open("inline.pdf", None, Arc::new(bytes), None).unwrap();
    check(session.get(id).unwrap());
}

#[test]
fn office_formats_keep_inline_images() {
    with_page(&format!("q 80 0 0 40 10 50 cm {RGB} Q"), "", |doc| {
        for (format, marker) in [
            (Rtf, r"\pict"),
            (Docx, "word/media/image"),
            (Pptx, "ppt/media/image"),
            (Html, "data:image/png;base64,"),
            (HtmlSimple, "data:image/png;base64,"),
        ] {
            let out = doc.export_office_checked(format);
            assert!(out.bytes.windows(marker.len()).any(|w| w == marker.as_bytes()), "{format:?}");
            assert!(out.truncated_pages.is_empty(), "{format:?}");
        }
        let pic = &doc.export_pages()[0].images[0];
        assert_eq!(image::load_from_memory(&pic.bytes).unwrap().to_rgb8().as_raw(), &[255, 0, 0, 0, 255, 0]);
    });
}

#[test]
fn inline_form_images_use_local_resources_and_keep_draw_order() {
    let body = format!("q 10 0 0 10 5 0 cm /Im Do Q q 80 0 0 40 20 0 cm {RGB} Q /Fm Do /Im Do");
    with_page(&body, &format!("0 60 -30 0 70 10 cm {GRAY}"), |doc| {
        let pics = &doc.export_pages()[0].images;
        assert_eq!(pics.len(), 4);
        assert_eq!(pics[0].rect[0], 5.0);
        assert_eq!(pics[1].rect[0], 20.0);
        assert_eq!(pics[2].rotation, 90.0);
        assert_eq!(pics[2].size, [60.0, 30.0]);
        assert_eq!(image::load_from_memory(&pics[2].bytes).unwrap().to_rgb8().as_raw(), &[128; 3]);
        assert!(Arc::ptr_eq(&pics[0].bytes, &pics[3].bytes));
    });
}

#[test]
fn inline_stencil_inherits_the_saved_fill_in_a_form() {
    let body = "1 0 0 rg q 0 1 0 rg Q /Fm Do";
    with_page(body, "20 0 0 10 5 15 cm BI /W 2 /H 1 /IM true /F /AHx ID 40> EI", |doc| {
        let pics = &doc.export_pages()[0].images;
        assert_eq!(pics.len(), 1);
        let pixels = image::load_from_memory(&pics[0].bytes).unwrap().to_rgba8();
        assert_eq!(pixels.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(pixels.get_pixel(1, 0).0[3], 0);
    });
}

#[test]
fn broken_inline_data_leaves_the_other_pictures_without_reporting_a_limit() {
    // One gray sample is too short for the page's RGB colour space.
    let body = format!("/Im Do {GRAY} q 60 0 0 20 10 30 cm {RGB} Q");
    with_page(&body, "", |doc| {
        let (pages, missing) = doc.export_pages_checked(true, 1 << 20);
        assert_eq!(pages[0].images.len(), 2);
        assert!(missing.is_empty());
    });
}

#[test]
fn oversized_inline_images_report_the_page_once_and_keep_other_pictures() {
    let huge = "BI /W 4096 /H 4097 /CS /RGB /BPC 8 /F /AHx ID FF> EI";
    let body = format!("/Im Do {huge} BI /W 99999999 /H 99999999 /CS /RGB /BPC 8 /F /AHx ID FF> EI q 60 0 0 20 10 30 cm {RGB} Q");
    with_page(&body, "", |doc| {
        let (pages, missing) = doc.export_pages_checked(true, 1 << 20);
        assert_eq!(missing, [0]);
        assert_eq!(pages[0].images.len(), 2);
        assert_eq!(doc.export_office_checked(Rtf).truncated_pages, [0]);
        assert!(doc.export_office_checked(Markdown).truncated_pages.is_empty());
    });
}

#[test]
fn each_inline_placement_counts_against_the_export_limits() {
    with_page("/Fm Do /Fm Do", GRAY, |doc| {
        let pics = &doc.export_pages()[0].images;
        assert_eq!(pics.len(), 2);
        let (pages, missing) = doc.export_pages_checked(true, pics[0].bytes.len());
        assert_eq!(pages[0].images.len(), 1);
        assert_eq!(missing, [0]);
        let (pages, missing) = doc.export_pages_within(true, 1 << 20, &mut pdfcraft_cos::ImageBudget::with_work(0));
        assert!(pages[0].images.is_empty());
        assert_eq!(missing, [0]);
    });
}

const STENCIL: &str = "BI /W 2 /H 1 /IM true /F /AHx ID 40> EI";

fn check_stencils(body: &str, form: &str, colors: &[[u8; 3]]) {
    with_page(body, form, |doc| {
        let (pages, missing) = doc.export_pages_checked(true, 1 << 20);
        assert!(missing.is_empty());
        let pics = &pages[0].images;
        assert_eq!(pics.len(), colors.len());
        for (pic, &[r, g, b]) in pics.iter().zip(colors) {
            let pixels = image::load_from_memory(&pic.bytes).unwrap().to_rgba8();
            assert_eq!(pixels.get_pixel(0, 0).0, [r, g, b, 255]);
            assert_eq!(pixels.get_pixel(1, 0).0[3], 0);
        }
    });
}

#[test]
fn inline_stencil_uses_the_named_fill_on_the_page_and_in_a_form() {
    let body = format!("/Cs1 cs 1 0 0 sc {STENCIL} /Fm Do 0 1 0 scn {STENCIL}");
    check_stencils(&body, STENCIL, &[[255, 0, 0], [255, 0, 0], [0, 255, 0]]);
}

#[test]
fn selecting_a_device_space_resets_the_stencil_to_black() {
    for space in ["DeviceGray", "DeviceRGB", "DeviceCMYK"] {
        check_stencils(&format!("1 0 0 rg /{space} cs {STENCIL}"), "", &[[0; 3]]);
    }
}

#[test]
fn unknown_pattern_keeps_the_inline_stencil_and_transparency() {
    check_stencils(&format!("1 0 0 rg /Pattern cs /Tiles scn {STENCIL}"), "", &[[0; 3]]);
}

#[test]
fn office_keeps_earlier_pictures_and_reports_a_clip_limit_only() {
    let body = format!("/Im Do {} /Im Do", "0 0 100 100 re W n ".repeat(257));
    with_page(&body, "", |doc| {
        let (pages, missing) = doc.export_pages_checked(true, 1 << 20);
        assert_eq!(pages[0].images.len(), 1);
        assert_eq!(missing, [0]);
    });
    with_page("/Im Do 100000000000000 0 m /Im Do", "", |doc| {
        let (pages, missing) = doc.export_pages_checked(true, 1 << 20);
        assert_eq!(pages[0].images.len(), 1);
        assert!(missing.is_empty());
    });
}

#[test]
fn inline_stencil_distinguishes_ink_tints_from_gray() {
    let body = format!("/DeviceGray cs 1 sc {STENCIL} /Ink cs 1 scn {STENCIL} 0 scn /Fm Do /DeviceCMYK cs 1 0 0 0 sc {STENCIL}");
    check_stencils(&body, STENCIL, &[[255; 3], [0; 3], [255; 3], [0, 255, 255]]);
}

#[test]
fn indexed_stencils_use_the_palette_on_the_page_and_in_forms() {
    let body = format!("/Palette cs {STENCIL} 1 sc {STENCIL} /Fm Do 0 scn {STENCIL}");
    let form = format!("{STENCIL} 0 sc {STENCIL} /Local cs {STENCIL} 1 scn {STENCIL}");
    let (red, green) = ([255, 0, 0], [0, 255, 0]);
    check_stencils(&body, &form, &[red, green, green, red, red, green, red]);
}

#[test]
fn inline_indexed_placements_pay_only_for_the_palette_they_can_address() {
    use pdfcraft_cos::{Dict, Document, ImageBudget, Object, PdfString};
    let check = |indirect: bool, extra: usize, work: u64| {
        let mut doc = Document::new_empty();
        let mut table = vec![255, 0, 0, 0, 255, 0];
        table.resize(6 + extra, 0);
        let mut colors = Dict::new();
        let value =
            Object::Array(vec![Object::name("Indexed"), Object::name("DeviceRGB"), Object::Int(1), Object::String(PdfString::literal(table))]);
        colors.set(b"Palette".to_vec(), value);
        let colors = if indirect { Object::Ref(doc.add(Object::Dict(colors))) } else { Object::Dict(colors) };
        let mut resources = Dict::new();
        resources.set(b"ColorSpace".to_vec(), colors);
        let mut params = Dict::new();
        for (key, n) in [("W", 2), ("H", 1), ("BPC", 8)] {
            params.set(key.as_bytes().to_vec(), Object::Int(n));
        }
        params.set(b"CS".to_vec(), Object::name("Palette"));
        let mut budget = ImageBudget::with_work(work);
        let mut count = 0;
        for _ in 0..32 {
            match pdfcraft_create::inline_image_file(&doc, &resources, &params, &[0, 1], [0.0; 3], &mut budget) {
                Ok((_, bytes)) => {
                    assert_eq!(image::load_from_memory(&bytes).unwrap().to_rgb8().as_raw(), &[255, 0, 0, 0, 255, 0]);
                    count += 1;
                }
                Err(pdfcraft_create::InlineError::Limit) => break,
                Err(pdfcraft_create::InlineError::Unreadable) => panic!("valid palette"),
            }
        }
        (count, work - budget.work_left())
    };
    let (count, cost) = check(false, 0, u64::MAX);
    assert_eq!(count, 32);
    assert!(cost >= 32 * (2 + 6), "each placement pays for two samples and six palette bytes");
    for indirect in [false, true] {
        assert_eq!(check(indirect, 65536, cost), (32, cost));
        assert_eq!(check(indirect, 65536, cost - 1).0, 31);
    }
}

const TEXT: &str = "/Palette cs 0 sc BT /F1 12 Tf 30 40 Td (Slide) Tj ET";

#[test]
fn unused_stencil_palette_does_not_flag_a_text_page() {
    with_page(TEXT, "", |doc| {
        let mut work = pdfcraft_cos::ImageBudget::with_work(0);
        let (pages, missing) = doc.export_pages_within(true, 1 << 20, &mut work);
        assert!(work.refused() > 0);
        assert!(pages[0].blocks.iter().any(|block| block.text == "Slide"));
        assert!(pages[0].images.is_empty());
        assert!(missing.is_empty());
    });
}

#[test]
fn refused_palette_leaves_no_work_for_a_painted_stencil() {
    with_page(&format!("{TEXT} {STENCIL}"), "", |doc| {
        assert_eq!(doc.export_pages()[0].images.len(), 1);
        for allowance in 0..6 {
            let mut work = pdfcraft_cos::ImageBudget::with_work(allowance);
            let (pages, missing) = doc.export_pages_within(true, 1 << 20, &mut work);
            assert!(work.refused() > 0);
            assert_eq!(work.work_left(), 0);
            assert!(pages[0].images.is_empty());
            assert_eq!(missing, [0]);
        }
    });
}

// Check the same operators on the page and inside a Form.
fn check_path(body: &str, images: usize, truncated: bool) {
    for (page, form) in [(body, ""), ("/Fm Do", body)] {
        with_page(page, form, |doc| {
            let (pages, missing) = doc.export_pages_checked(true, 1 << 20);
            assert_eq!(pages[0].images.len(), images, "inside form: {}", !form.is_empty());
            assert_eq!(missing, if truncated { &[0][..] } else { &[][..] });
        });
    }
}

fn long_path() -> String {
    format!("0 0 m {}", "1 1 l ".repeat(16_384))
}

#[test]
fn long_painted_paths_do_not_flag_vector_pages() {
    check_path(&format!("{} S", long_path()), 0, false);
}

#[test]
fn office_keeps_named_and_inline_pictures_after_a_long_path() {
    let body = format!("{} S /Im Do {STENCIL}", long_path());
    check_path(&body, 2, false);
    with_page(&body, "", |doc| {
        assert!(doc.page_images(0).is_empty(), "editing keeps its strict path limit");
    });
}

#[test]
fn office_lists_a_long_clip_only_if_a_picture_can_follow() {
    let clip = format!("{} W* n", long_path());
    check_path(&clip, 0, false);
    check_path(&format!("{clip} {STENCIL}"), 0, true);
    check_path(&format!("{clip} /Im Do"), 0, true);
    with_page("/Fm Do /Im Do", &clip, |doc| {
        let (pages, missing) = doc.export_pages_checked(true, 1 << 20);
        assert_eq!(pages[0].images.len(), 1);
        assert!(missing.is_empty());
    });
}

#[test]
fn office_ignores_state_limits_after_the_last_picture() {
    for state in ["0 0 20 20 re W n ".repeat(257), "q ".repeat(4097)] {
        check_path(&format!("{STENCIL} {state} Q"), 1, false);
        check_path(&format!("{state} {STENCIL}"), 0, true);
    }
}
