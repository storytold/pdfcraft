use super::area::{MARK_SIDE_SHARE, mark_anchor, verdict_mark_rect};
use super::cache::grayscale;
use super::*;
use craft::pages::ui::PlacedPage;
use craft::ui::primitives::textures::{LoadFailure, Revision, TextureState, TextureStore, TextureStoreOptions};

/// #5141: a selection becomes the search phrase on one line; white space alone, or a selection too
/// long to be a search, is none.
#[test]
fn a_selection_is_a_search_phrase_on_one_line() {
    assert_eq!(super::find::find_phrase("sample"), Some("sample".into()));
    assert_eq!(super::find::find_phrase("  two\n  lines \t here "), Some("two lines here".into()));
    assert_eq!(super::find::find_phrase(" \n\t "), None);
    assert_eq!(super::find::find_phrase(""), None);
    let limit = "a".repeat(200);
    assert_eq!(super::find::find_phrase(&limit), Some(limit.clone()));
    assert_eq!(super::find::find_phrase(&format!("{limit}b")), None, "past the limit");
    // Counted in characters, not bytes.
    assert!(super::find::find_phrase(&"é".repeat(200)).is_some());
    // No space where the page search reads none at a line end, and one where it reads one.
    assert_eq!(super::find::find_phrase("装置の検知\n機構です"), Some("装置の検知機構です".into()));
    assert_eq!(super::find::find_phrase("Mitar\u{AD}\nbeiter"), Some("Mitar\u{AD}beiter".into()));
    assert_eq!(super::find::find_phrase("exam-\nple"), Some("exam- ple".into()));
}

/// Three one-page-at-a-time pages whose text, already read, is the word "needle".
fn needle_view() -> DocView {
    text_view("needle")
}

/// Three one-page-at-a-time pages whose text, already read, is `text` on one line.
fn text_view(text: &str) -> DocView {
    let info = DocInfo { pages: vec![page_info(); 3], ..Default::default() };
    let mut v = DocView::new(DocId(1), &info, ViewDefaults { display: PageDisplay::Single, continuous: false, ..Default::default() }, true);
    let glyphs: Vec<_> = text
        .chars()
        .enumerate()
        .map(|(i, c)| {
            let (x0, x1) = (20.0 + 10.0 * i as f32, 30.0 + 10.0 * i as f32);
            let quad = [[x0, 112.0], [x1, 112.0], [x1, 100.0], [x0, 100.0]];
            pdfcraft_render::TextGlyph { text: c.to_string(), rect: [x0, 100.0, x1, 112.0], quad, direction: [1.0, 0.0] }
        })
        .collect();
    let len = glyphs.len();
    let text = std::sync::Arc::new(PageText { glyphs, line_of: vec![0; len], space_before: vec![false; len], truncated: false });
    for page in 0..3 {
        v.session.texts.insert(page, text.clone());
    }
    v
}

/// #5141: a selection's search starts from the page the reader is on now, not from the page an
/// earlier search began on.
#[test]
fn find_for_a_selection_searches_from_the_page_the_reader_is_on() {
    let mut v = needle_view();
    v.open_find();
    v.find.as_mut().unwrap().query = "need".into();
    v.rerun_find();
    assert_eq!(v.find.as_ref().unwrap().matches.from(), Some(0), "the earlier search began on page 1");
    v.view.current = 2;
    v.select_text(2, 0, 5);
    v.open_find_for_selection();
    let f = v.find.as_ref().unwrap();
    assert_eq!(f.query, "needle");
    assert_eq!(f.matches.from(), Some(2));
    assert_eq!(f.matches.current_match().map(|m| m.page), Some(2));
}

/// #5141: in a view that shows two pages the selection can be on another page than the current one;
/// the search starts from the selection's.
#[test]
fn find_for_a_selection_searches_from_the_selections_page() {
    let mut v = needle_view();
    v.select_text(1, 0, 5);
    assert_eq!(v.current(), 0);
    v.open_find_for_selection();
    let f = v.find.as_ref().unwrap();
    assert_eq!(f.matches.from(), Some(1));
    assert_eq!(f.matches.current_match().map(|m| m.page), Some(1));
}

/// #5141: a selection already taken as the search is not taken again over what was typed since,
/// until the selection changes.
#[test]
fn find_for_a_selection_keeps_a_search_typed_since() {
    let mut v = needle_view();
    v.select_text(0, 0, 3);
    v.open_find_for_selection();
    assert_eq!(v.find.as_ref().unwrap().query, "need");
    v.find.as_mut().unwrap().query = "needle".into();
    v.rerun_find();
    v.find_step(true);
    let current = v.find.as_ref().unwrap().matches.current();
    v.open_find_for_selection();
    let f = v.find.as_ref().unwrap();
    assert_eq!(f.query, "needle");
    assert_eq!(f.matches.current(), current);
    // A different selection is taken.
    v.select_text(0, 0, 1);
    v.open_find_for_selection();
    assert_eq!(v.find.as_ref().unwrap().query, "ne");
}

/// #5141: the search runs on each page alone, so a selection across pages is no phrase: the bar
/// opens with the last search.
#[test]
fn find_for_a_selection_across_pages_keeps_the_last_search() {
    let mut v = needle_view();
    v.open_find();
    v.find.as_mut().unwrap().query = "ed".into();
    v.rerun_find();
    v.session.text.selection = Some(craft::pages::ui::TextSelection::new(0, craft::pages::ui::TextSpan::run(0, 1, 5)));
    assert!(v.selected_text().is_some_and(|t| t.contains('\n')), "the selection reads across both pages");
    v.open_find_for_selection();
    assert_eq!(v.find.as_ref().unwrap().query, "ed");
}

/// #5141: the match that covers the selection is the current one, not the first on its page.
#[test]
fn find_for_a_selection_starts_at_the_selected_match() {
    let mut v = text_view("abc abc");
    v.select_text(0, 4, 6);
    v.open_find_for_selection();
    let f = v.find.as_ref().unwrap();
    assert_eq!(f.query, "abc");
    assert_eq!(f.matches.current_match().map(|m| (m.page, m.range.clone())), Some((0, 4..7)));
}

#[test]
fn typed_zoom_percentages_parse() {
    for (typed, zoom) in [("150", 1.5), ("150%", 1.5), (" 62.5 % ", 0.625), ("6400%", 64.0)] {
        assert_eq!(DocView::parse_zoom_percent(typed), Some(zoom), "{typed}");
    }
    for typed in ["", "%", "abc", "0", "-50", "NaN", "inf", "1e40", "150%%x", "%150"] {
        assert_eq!(DocView::parse_zoom_percent(typed), None, "{typed}");
    }
}

fn signature(signed: bool, visible: bool, page: Option<usize>, rect: Option<[f64; 4]>) -> pdfcraft_engine::SignatureInfo {
    pdfcraft_engine::SignatureInfo {
        field: "Signature1".into(),
        signed,
        read_only: false,
        page,
        rect,
        visible,
        signer: None,
        certificate: None,
        chain: Vec::new(),
        date: None,
        signing_time: None,
        reason: None,
        location: None,
        contact: None,
        sub_filter: None,
        doc_timestamp: false,
        certify: None,
        revision: 1,
        signed_len: 0,
        digest: None,
        algorithm: None,
        timestamp: false,
        timestamp_time: None,
        status: pdfcraft_engine::SignatureStatus::Valid,
        modification: pdfcraft_engine::sign::Modification::None,
        verdict_shown: false,
        details: Vec::new(),
    }
}

#[test]
fn signature_states_change_with_a_verdict_or_what_draws_it() {
    let shown = signature(true, true, Some(0), Some([10.0, 10.0, 100.0, 50.0]));
    let before = vec![shown.clone()];
    assert!(!signature_states_changed(&before, &before), "identical lists report no change");
    let mut invalid = shown.clone();
    invalid.status = pdfcraft_engine::SignatureStatus::Invalid;
    let mut drawn = shown.clone();
    drawn.verdict_shown = true;
    let mut other = shown.clone();
    other.field = "Signature2".into();
    for (after, why) in [(vec![invalid], "verdict"), (vec![drawn], "drawn"), (vec![other], "field"), (Vec::new(), "count")] {
        assert!(signature_states_changed(&before, &after), "{why}");
    }
}

#[test]
fn signature_badges_keep_signed_visible_widgets_on_the_page() {
    let rect = [10.0, 10.0, 100.0, 50.0];
    let signatures =
        vec![signature(true, true, Some(0), Some(rect)), signature(true, true, Some(1), Some(rect)), signature(true, true, Some(0), Some(rect))];
    let badges = signature_badges(&signatures, 0);
    assert_eq!(badges.len(), 2);
    assert_eq!(badges[0].rect, rect);
}

#[test]
fn signature_badges_skip_unsigned_invisible_and_unplaced_fields() {
    let rect = [10.0, 10.0, 100.0, 50.0];
    let signatures = vec![
        signature(false, true, Some(0), Some(rect)),
        signature(true, false, Some(0), Some(rect)),
        signature(true, true, Some(0), None),
        signature(true, true, Some(0), Some(rect)),
    ];
    let badges = signature_badges(&signatures, 0);
    assert_eq!(badges.len(), 1);
    assert_eq!(badges[0].rect, rect);
}

#[test]
fn signature_badges_skip_rectangles_that_cannot_reach_the_screen() {
    let hostile = vec![
        [f64::NAN, 10.0, 100.0, 50.0],
        [10.0, f64::INFINITY, 100.0, 50.0],
        [10.0, 10.0, f64::NEG_INFINITY, 50.0],
        [10.0, 10.0, 1e300, 50.0],
        [10.0, 10.0, 100.0, 50.0],
    ];
    let signatures: Vec<_> = hostile.into_iter().map(|rect| signature(true, true, Some(0), Some(rect))).collect();
    let badges = signature_badges(&signatures, 0);
    assert_eq!(badges.len(), 1);
}

#[test]
fn signature_badges_keep_every_verdict_the_appearance_shows() {
    // Whether the redrawn layers are visible (not clipped or painted over) is not known, so a
    // valid verdict keeps its badge as well.
    use pdfcraft_engine::SignatureStatus::{Invalid, Unknown, Valid};
    for status in [Valid, Unknown, Invalid] {
        let mut shown = signature(true, true, Some(0), Some([10.0, 10.0, 100.0, 50.0]));
        (shown.verdict_shown, shown.status) = (true, status);
        assert_eq!(signature_badges(&[shown.clone()], 0).len(), 1, "{status:?}");
        shown.verdict_shown = false;
        assert_eq!(signature_badges(&[shown], 0).len(), 1, "{status:?}");
    }
}

#[test]
fn the_verdict_mark_takes_the_corner_nearest_its_anchor() {
    let widget = Rect::from_min_max(pos2(40.0, 60.0), pos2(540.0, 760.0));
    let centre = widget.center();
    for anchor in [widget.left_top(), widget.right_top(), widget.right_bottom(), widget.left_bottom()] {
        let mark = verdict_mark_rect(widget, Rect::EVERYTHING, anchor).expect("a widget this size carries a mark");
        assert!(widget.contains_rect(mark), "{mark:?} in {widget:?}");
        assert!(!mark.contains(centre), "the mark covers the artwork it annotates: {mark:?}");
        let (right, below) = (mark.center().x > centre.x, mark.center().y > centre.y);
        assert_eq!((right, below), (anchor.x > centre.x, anchor.y > centre.y), "{mark:?} for {anchor:?}");
    }
    // Without a usable anchor it sits bottom-right.
    let mark = verdict_mark_rect(widget, Rect::EVERYTHING, pos2(f32::NAN, f32::NAN)).unwrap();
    assert!(mark.min.x > centre.x && mark.min.y > centre.y, "{mark:?}");
}

#[test]
fn the_verdict_mark_turns_with_the_page_and_the_view() {
    // A named-layer caption runs across the widget's top on the page; the mark takes the
    // opposite corner however the page's /Rotate and the view turn the two.
    let rect = [100.0, 100.0, 300.0, 220.0];
    for page_turn in [0_u16, 90, 180, 270] {
        for view_turn in [0_u16, 90, 180, 270] {
            let page =
                pdfcraft_render::PageInfo { width: 612.0, height: 792.0, label: "1".into(), crop: [0.0, 0.0, 612.0, 792.0], rotation: page_turn };
            let info = DocInfo { pages: vec![page], ..Default::default() };
            let xf = PageXform { rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 800.0)), rot: view_turn, pw: 612.0, ph: 792.0 };
            let widget = xf.user_rect(&info, 0, rect.map(|v: f64| v as f32));
            let mark = verdict_mark_rect(widget, xf.rect, mark_anchor(&xf, &info, 0, rect)).expect("a widget this size carries a mark");
            let (right, below) = (mark.center().x > widget.center().x, mark.center().y > widget.center().y);
            let expected = match (page_turn + view_turn) % 360 {
                0 => (true, true),
                90 => (false, true),
                180 => (false, false),
                _ => (true, false),
            };
            assert_eq!((right, below), expected, "page /Rotate {page_turn}, view {view_turn}");
        }
    }
}

#[test]
fn the_verdict_mark_stays_inside_its_widget_at_every_finite_size() {
    // 50 and 56 are where a mark always taking the 48pt cap would no longer fit.
    let sizes = [0.5, 3.0, 6.0, 12.0, 20.0, 32.0, 40.0, 50.0, 56.0, 90.0, 200.0, 500.0, 5_000.0];
    for &w in &sizes {
        for &h in &sizes {
            let widget = Rect::from_min_max(pos2(10.0, 10.0), pos2(10.0 + w, 10.0 + h));
            for anchor in [widget.left_top(), widget.right_bottom()] {
                let Some(mark) = verdict_mark_rect(widget, Rect::EVERYTHING, anchor) else { continue };
                assert!(widget.contains_rect(mark), "{mark:?} is not inside {widget:?} for a {w}x{h} widget");
            }
            let Some(mark) = verdict_mark_rect(widget, Rect::EVERYTHING, widget.right_bottom()) else { continue };
            // A quarter of the shorter side each way: at most 6.25% of a square widget.
            let share = mark.width() * mark.height() / (widget.width() * widget.height());
            assert!(share <= MARK_SIDE_SHARE * MARK_SIDE_SHARE * 1.0001, "the mark covers {:.2}% of a {w}x{h} widget", share * 100.0);
        }
    }
}

#[test]
fn the_verdict_mark_stays_on_the_page_when_its_widget_crosses_the_edge() {
    let page = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 300.0));
    let widget = Rect::from_min_max(pos2(200.0, 150.0), pos2(600.0, 450.0));
    let mark = verdict_mark_rect(widget, page, widget.right_bottom()).expect("the part on the page holds a mark");
    assert!(page.contains_rect(mark), "{mark:?} is off {page:?}");
    assert!(mark.max.x > 350.0 && mark.max.y > 250.0, "the corner of the part on the page nearest the anchor: {mark:?}");
    // Wholly off the page, or a sliver on it too thin for a legible mark: none.
    let off = widget.translate(vec2(400.0, 0.0));
    assert_eq!(verdict_mark_rect(off, page, off.right_bottom()), None);
    let sliver = Rect::from_min_max(pos2(390.0, 0.0), pos2(600.0, 300.0));
    assert_eq!(verdict_mark_rect(sliver, page, sliver.right_bottom()), None);
}

#[test]
fn snapshot_tabs_read_like_their_source_plus_the_suffix() {
    let snap = Snapshot { kind: SnapshotKind::SignedVersion, revision: 1, from: "report.pdf".into() };
    assert_eq!(snapshot_tab_name("Report", "report.pdf", &snap), "Report (signed version)");
    let rev = Snapshot { kind: SnapshotKind::Revision, revision: 2, from: "report.pdf".into() };
    assert_eq!(snapshot_tab_name("Report", "report.pdf", &rev), "Report (revision 2)");
    assert_eq!(snapshot_tab_name("report.pdf", "report.pdf", &snap), "report.pdf");
    assert_eq!(snapshot_tab_name("report (revision 2).pdf", "report (revision 2).pdf", &rev), "report (revision 2).pdf");
}

#[test]
fn grayscale_converts_colours_to_their_luminance() {
    let img = egui::ColorImage::new([2, 1], vec![Color32::from_rgb(255, 0, 0), Color32::from_rgba_premultiplied(0, 51, 102, 128)]);
    let gray = grayscale(img);
    let opaque = gray.pixels[0];
    assert_eq!(opaque.to_array(), [76, 76, 76, 255]);
    // Unmultiply RGB first, so a translucent colour keeps its paper-relative luminance.
    let translucent = gray.pixels[1];
    assert_eq!(translucent.to_array(), [42, 42, 42, 128]);
}

#[test]
fn black_white_and_transparents_are_preserved_by_grayscale() {
    let img = egui::ColorImage::new([3, 1], vec![Color32::BLACK, Color32::WHITE, Color32::TRANSPARENT]);
    let gray = grayscale(img);
    assert_eq!(gray.pixels[0].to_array(), [0, 0, 0, 255]);
    assert_eq!(gray.pixels[1].to_array(), [255, 255, 255, 255]);
    assert_eq!(gray.pixels[2].to_array(), [0, 0, 0, 0]);
}

#[test]
fn markup_on_several_pages_is_one_undo_step_named_like_one() {
    let mark = |page| {
        Edit::AddAnnotation(pdfcraft_engine::NewAnnotation {
            page,
            shape: pdfcraft_engine::Shape::TextMarkup { kind: pdfcraft_engine::Markup::Highlight, quads: vec![[0.0; 8]] },
            style: Default::default(),
            contents: String::new(),
            author: String::new(),
        })
    };
    assert!(selection::one_undo_step(Vec::new()).is_none());
    assert!(matches!(selection::one_undo_step(vec![mark(0)]), Some(Edit::AddAnnotation(_))));
    let Some(Edit::Batch { label, edits }) = selection::one_undo_step(vec![mark(0), mark(1)]) else { panic!("a batch") };
    assert_eq!((label.as_str(), edits.len()), (mark(0).label().wording, 2));
    assert!(pdfcraft_engine::EDIT_LABELS.contains(&label.as_str()), "a wording the catalogues translate");
}

/// An edit while page input is blocked (the window losing focus, a dialog or the palette open):
/// the page's paragraphs are still measured for the latest edit and drawn, instead of vanishing
/// until the pointer comes back.
#[test]
fn edit_text_boxes_stay_drawn_while_page_input_is_blocked() {
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
        {
            let mut app = PdfCraftApp::for_unit_tests();
            let bytes = app.session.create_blank(300.0, 400.0, 1).unwrap();
            app.open_bytes(&egui::Context::default(), "blank.pdf", None, bytes.as_ref().clone()).unwrap();
            app.quick_tool = QuickTool::EditText;
            app
        }
    });
    h.run_steps(3);
    // Block page input the way the window losing focus does.
    h.state_mut().palette_open = true;
    h.run_steps(2);
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, Edit::RotatePages { pages: vec![0], degrees: 90 }));
    h.run_steps(3);
    let app = h.state();
    let generation = app.session.get(app.views[0].id).unwrap().edit_generation();
    assert_eq!(app.views[0].session.edit_lines.get(&0).map(|(g, _)| *g), Some(generation), "the boxes follow the edit while input is blocked");
}

/// A cut page (#623) is named in a bar of its own: a static XFA form's notice, which comes
/// first among the form notices, still shows beside it instead of replacing it (review on #2113).
#[test]
fn a_cut_page_is_named_beside_an_xfa_form_notice() {
    use egui_kittest::kittest::Queryable;

    let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
        {
            let mut app = PdfCraftApp::for_unit_tests();
            app.set_option(&cc.egui_ctx, "language", "en").unwrap();
            let bytes = pdfcraft_xfa::fixtures::static_shell("<form1><page1><name>Ada</name></page1></form1>");
            app.open_bytes(&egui::Context::default(), "form.pdf", None, bytes).unwrap();
            app
        }
    });
    h.run_steps(4);
    h.get_by_label_contains("XFA data are kept in step");
    h.state_mut().views[0].reports.cut(0);
    h.run_steps(2);
    h.get_by_label_contains("holds more content");
    h.get_by_label_contains("XFA data are kept in step");
}

/// A page with a render warning other than content truncation is named (#4340), the bar can be
/// dismissed, and a page warned later shows it again, covering the pages warned so far.
#[test]
fn a_page_with_a_render_warning_is_named_until_dismissed() {
    use egui_kittest::kittest::Queryable;
    use pdfcraft_render::RenderWarning;

    let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
        {
            let mut app = PdfCraftApp::for_unit_tests();
            app.set_option(&cc.egui_ctx, "language", "en").unwrap();
            let bytes = app.session.create_blank(300.0, 400.0, 2).unwrap();
            app.open_bytes(&egui::Context::default(), "blank.pdf", None, bytes.as_ref().clone()).unwrap();
            app
        }
    });
    h.run_steps(3);
    h.state_mut().views[0].reports.warn(0, RenderWarning::ColourFallback);
    h.run_steps(2);
    h.get_by_label_contains("painted in a fallback colour");
    h.get_by_label("Dismiss").click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("painted in a fallback colour").is_none(), "the warning bar can be dismissed");
    // A page warned later shows it again, covering both pages warned so far.
    h.state_mut().views[0].reports.warn(1, RenderWarning::Type3WidthsMissing);
    h.run_steps(2);
    h.get_by_label_contains("pages have render warnings");
    h.get_by_label_contains("spaced by their procedures");
}

/// An edit drops that page's cached warnings together with the reader's dismissal of them: a
/// different warning found after the edit is named, though the page's old one was dismissed
/// (#4340 review).
#[test]
fn a_warning_after_an_edit_on_a_dismissed_page_is_named() {
    use egui_kittest::kittest::Queryable;
    use pdfcraft_render::RenderWarning;

    let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
        {
            let mut app = PdfCraftApp::for_unit_tests();
            app.set_option(&cc.egui_ctx, "language", "en").unwrap();
            let bytes = app.session.create_blank(300.0, 400.0, 2).unwrap();
            app.open_bytes(&egui::Context::default(), "blank.pdf", None, bytes.as_ref().clone()).unwrap();
            app
        }
    });
    h.run_steps(3);
    h.state_mut().views[0].reports.warn(0, RenderWarning::ColourFallback);
    h.run_steps(2);
    h.get_by_label_contains("painted in a fallback colour");
    h.get_by_label("Dismiss").click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("painted in a fallback colour").is_none(), "the warning bar can be dismissed");
    // The page is edited, so the renderer finds a different warning on it: the old dismissal
    // covered the warning that is gone, not this one.
    h.state_mut().views[0].page_changed(0);
    h.state_mut().views[0].reports.warn(0, RenderWarning::Type3WidthsMissing);
    h.run_steps(2);
    h.get_by_label_contains("spaced by their procedures");
}

/// Dismissing another notice doesn't hide a page found cut later (#623), and dismissing the
/// cut-page notice lasts until another page is found cut (review on #2113).
#[test]
fn a_page_found_cut_after_a_dismissal_is_still_named() {
    use egui_kittest::kittest::Queryable;

    let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
        {
            let mut app = PdfCraftApp::for_unit_tests();
            app.set_option(&cc.egui_ctx, "language", "en").unwrap();
            let bytes = app.session.create_blank(300.0, 400.0, 2).unwrap();
            app.open_bytes(&egui::Context::default(), "blank.pdf", None, bytes.as_ref().clone()).unwrap();
            app
        }
    });
    h.run_steps(3);
    // The reader dismissed the document's notice before the render found the cut page.
    h.state_mut().views[0].notice_dismissed = true;
    h.state_mut().views[0].reports.cut(0);
    h.run_steps(2);
    h.get_by_label_contains("holds more content");
    h.get_by_label("Dismiss").click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("holds more content").is_none(), "the cut-page notice can be dismissed");
    // Re-reading the same page (an undo, a layer toggle) doesn't bring it back.
    h.state_mut().views[0].invalidate_content();
    h.state_mut().views[0].reports.cut(0);
    h.run_steps(2);
    assert!(h.query_by_label_contains("holds more content").is_none(), "the dismissed page stays dismissed");
    h.state_mut().views[0].reports.cut(1);
    h.run_steps(2);
    h.get_by_label_contains("pages hold more content");
    assert_eq!(h.state().views[0].cut_pages(), vec![0, 1], "both pages are reported cut");
}

/// Full screen's presenter for one frame of `ctx`, at time `now`, over the pages `shown` on
/// screen: whether the frame asked to be drawn again at once.
fn presenter_frame(ctx: &egui::Context, v: &mut DocView, info: &DocInfo, shown: &[PlacedPage], now: f64) -> bool {
    presenter_frame_animating(ctx, v, info, shown, now, true)
}

/// [`presenter_frame`] with the Animation effects preference as given (`false` also when the
/// system asks for no animations).
fn presenter_frame_animating(ctx: &egui::Context, v: &mut DocView, info: &DocInfo, shown: &[PlacedPage], now: f64, animates: bool) -> bool {
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        let painter = ui.ctx().layer_painter(egui::LayerId::background());
        let at = presenter::PresentAt { current: v.view.current, display: v.view.display, continuous: v.view.continuous, rotation: v.view.rotation };
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 400.0));
        let asked = presenter::frame(&mut v.session.presenter, presenter::Shown { pages: shown, rect }, at, info, &painter, now, animates, None);
        // The page view takes the turn on its next pass: one row on, a spread in two-page view.
        if let Some(forward) = asked.step {
            v.view.step(forward);
            let row = if v.view.display == PageDisplay::TwoUp { 2 } else { 1 };
            let target = if forward { v.view.current.checked_add(row) } else { v.view.current.checked_sub(row) };
            v.view.turn = None;
            if let Some(next) = target.filter(|n| *n < info.pages.len()) {
                v.view.current = next;
                ui.ctx().request_repaint();
            }
        }
    });
    // No renderer here to upload textures: drop the frame's texture changes.
    out.textures_delta.clear();
    out.viewport_output.get(&egui::ViewportId::ROOT).is_some_and(|o| o.repaint_delay.is_zero())
}

/// The store the placed pages' pictures come from, one per context.
fn pictures(ctx: &egui::Context) -> TextureStore<usize> {
    TextureStore::in_context(ctx, "canvas-tests", TextureStoreOptions::pages())
}

/// A rendered page picture, a blank one, as the store reports it.
fn ready(ctx: &egui::Context) -> TextureState {
    let store = pictures(ctx);
    store.put(ctx, 0, Revision::new(1), egui::ColorImage::new([4, 4], vec![Color32::WHITE; 16]));
    store.state(ctx, &0, Revision::new(1))
}

/// A picture the renderer could not make, as the store reports it.
fn failed(ctx: &egui::Context) -> TextureState {
    let store = pictures(ctx);
    store.put_failure(ctx, 1, Revision::new(1), LoadFailure::Unreadable);
    store.state(ctx, &1, Revision::new(1))
}

/// Page `page` on screen at 300 × 400 with `picture`, `column` places wide from the left.
fn placed(page: usize, column: usize, picture: TextureState) -> PlacedPage {
    let rect = Rect::from_min_size(pos2(300.0 * column as f32, 0.0), vec2(300.0, 400.0));
    PlacedPage::new(page, rect, 1.0, (0.0, 400.0)).showing(picture)
}

fn page_info() -> pdfcraft_render::PageInfo {
    pdfcraft_render::PageInfo { width: 300.0, height: 400.0, label: String::new(), crop: [0.0, 0.0, 300.0, 400.0], rotation: 0 }
}

/// `pages` 300×400 pt pages with `transitions`, in full screen showing `display`, one page or
/// spread at a time.
fn presenting_view(pages: usize, display: PageDisplay, transitions: Vec<pdfcraft_render::PageTransition>) -> (DocView, DocInfo) {
    let info = DocInfo { pages: vec![page_info(); pages], transitions, ..Default::default() };
    // PLAN: assumed `DocView::new(id, info, defaults, highlight_fields)` and `ViewDefaults { display, .. }` (pdf-canvas-w8)
    let mut v = DocView::new(DocId(1), &info, ViewDefaults { display, continuous: false, ..Default::default() }, true);
    v.enter_presentation();
    (v, info)
}

/// Turn to `page` as a key would: the view's current page moves and the page shows with its
/// picture in.
fn turn_to(ctx: &egui::Context, v: &mut DocView, page: usize) -> Vec<PlacedPage> {
    v.view.current = page;
    vec![placed(page, 0, ready(ctx))]
}

/// A page's `/Trans` (style and `/D`) and `/Dur`, the rest as the spec's defaults.
fn trans(page: usize, style: Option<pdfcraft_render::TransitionStyle>, duration: f32, display: Option<f32>) -> pdfcraft_render::PageTransition {
    pdfcraft_render::PageTransition { page, style, duration, horizontal: true, inward: true, direction: Some(0), scale: 1.0, opaque: false, display }
}

/// Full screen that keeps a continuous display (Fill screen off, #4273) scrolls from page to page:
/// a page's transition doesn't play over the scrolling pages.
#[test]
fn full_screen_that_keeps_scrolling_plays_no_transition() {
    use pdfcraft_render::TransitionStyle;
    let ctx = egui::Context::default();
    let info = DocInfo { pages: vec![page_info(); 3], transitions: vec![trans(1, Some(TransitionStyle::Wipe), 1.0, None)], ..Default::default() };
    let mut v = DocView::new(DocId(1), &info, ViewDefaults { display: PageDisplay::Single, continuous: true, ..Default::default() }, true);
    v.full_screen_fill = false;
    v.enter_presentation();
    assert!(v.continuous(), "Fill screen off keeps continuous scrolling");
    presenter_frame(&ctx, &mut v, &info, &[placed(0, 0, ready(&ctx))], 0.0);
    let shown = turn_to(&ctx, &mut v, 1);
    presenter_frame(&ctx, &mut v, &info, &shown, 0.1);
    assert!(!v.presenting_a_transition(), "no Wipe over a scrolling display");
}

/// A transition into a page the renderer could not draw ends at once: the page before is not held
/// on screen waiting for it, and the page's own time can start.
#[test]
fn a_transition_into_a_page_that_failed_to_render_ends_at_once() {
    use pdfcraft_render::TransitionStyle;
    let ctx = egui::Context::default();
    let (mut v, info) = presenting_view(2, PageDisplay::Single, vec![trans(1, Some(TransitionStyle::Wipe), 1.0, None)]);
    presenter_frame(&ctx, &mut v, &info, &[placed(0, 0, ready(&ctx))], 0.0);
    v.view.current = 1;
    presenter_frame(&ctx, &mut v, &info, &[placed(1, 0, failed(&ctx))], 0.1);
    assert!(!v.presenting_a_transition(), "no wait for a page that won't render");
}

/// While the incoming page is still rendering, the presenter holds the page before without asking
/// for a frame after frame: the picture's arrival wakes the window.
#[test]
fn a_transition_waiting_for_its_page_does_not_redraw_every_frame() {
    use pdfcraft_render::TransitionStyle;
    let ctx = egui::Context::default();
    let (mut v, info) = presenting_view(2, PageDisplay::Single, vec![trans(1, Some(TransitionStyle::Wipe), 1.0, None)]);
    presenter_frame(&ctx, &mut v, &info, &[placed(0, 0, ready(&ctx))], 0.0);
    v.view.current = 1;
    let waiting = [placed(1, 0, TextureState::Missing)];
    // egui asks for its first frames itself: past them, only the presenter asks.
    for now in [0.1, 0.2, 0.3] {
        presenter_frame(&ctx, &mut v, &info, &waiting, now);
    }
    let again = presenter_frame(&ctx, &mut v, &info, &waiting, 0.4);
    assert!(v.presenting_a_transition(), "still waiting for page 2");
    assert!(!again, "without asking for a frame after frame");
}

/// A display time on the first page of the last two-page spread can't advance (there is no spread
/// after it): the presenter then stays on it without asking for a frame after frame.
#[test]
fn a_display_time_on_the_last_spread_does_not_redraw_every_frame() {
    let ctx = egui::Context::default();
    let (mut v, info) = presenting_view(4, PageDisplay::TwoUp, vec![trans(2, None, 1.0, Some(1.0))]);
    v.view.current = 2;
    let spread = [placed(2, 0, ready(&ctx)), placed(3, 1, ready(&ctx))];
    // egui asks for its first frames itself: past them, only the presenter asks.
    for now in [0.0, 0.5, 0.6] {
        presenter_frame(&ctx, &mut v, &info, &spread, now);
    }
    let again = presenter_frame(&ctx, &mut v, &info, &spread, 5.0);
    assert_eq!(v.view.current, 2, "the last spread stays");
    assert!(!again, "and asks for no frame after frame");
}

/// A page's display time (ISO 32000-2 §12.4.4.1, `/Dur`) counts from when the page is on screen:
/// a slow render that still shows Rendering… does not use it up.
#[test]
fn a_display_time_starts_once_the_page_has_rendered() {
    let ctx = egui::Context::default();
    let (mut v, info) = presenting_view(2, PageDisplay::Single, vec![trans(0, None, 1.0, Some(1.0))]);
    let pending = [placed(0, 0, TextureState::Missing)];
    for now in [0.0, 1.0, 2.0, 5.0] {
        presenter_frame(&ctx, &mut v, &info, &pending, now);
    }
    assert_eq!(v.view.current, 0, "page 1 is still rendering: its second has not started");
    let rendered = [placed(0, 0, ready(&ctx))];
    presenter_frame(&ctx, &mut v, &info, &rendered, 5.5);
    presenter_frame(&ctx, &mut v, &info, &rendered, 6.0);
    assert_eq!(v.view.current, 0, "half of its second on screen");
    presenter_frame(&ctx, &mut v, &info, &rendered, 6.6);
    assert_eq!(v.view.current, 1, "its second on screen is up");
}

/// In two-page view a display time counts from when the whole spread is on screen: one page of
/// it still showing Rendering… holds the spread (#5316 review).
#[test]
fn a_display_time_in_two_page_view_waits_for_the_whole_spread() {
    let ctx = egui::Context::default();
    let (mut v, info) = presenting_view(4, PageDisplay::TwoUp, vec![trans(0, None, 1.0, Some(1.0))]);
    let half = [placed(0, 0, ready(&ctx)), placed(1, 1, TextureState::Missing)];
    for now in [0.0, 1.0, 2.0, 5.0] {
        presenter_frame(&ctx, &mut v, &info, &half, now);
    }
    assert_eq!(v.view.current, 0, "page 2 of the spread is still rendering: the spread's second has not started");
    let whole = [placed(0, 0, ready(&ctx)), placed(1, 1, ready(&ctx))];
    presenter_frame(&ctx, &mut v, &info, &whole, 5.5);
    presenter_frame(&ctx, &mut v, &info, &whole, 6.0);
    assert_eq!(v.view.current, 0, "half of its second on screen");
    presenter_frame(&ctx, &mut v, &info, &whole, 6.6);
    assert_eq!(v.view.current, 2, "its second on screen is up: the next spread");
}

/// A page with a transition but no display time (ISO 32000-2 Table 31, `Dur`: "By default, the
/// viewer shall not advance automatically") stays until the user turns it, however long it shows.
#[test]
fn a_page_without_a_display_time_never_advances_by_itself() {
    use pdfcraft_render::TransitionStyle;
    let ctx = egui::Context::default();
    let (mut v, info) = presenting_view(3, PageDisplay::Single, vec![trans(0, Some(TransitionStyle::Wipe), 1.0, None)]);
    let shown = [placed(0, 0, ready(&ctx))];
    for now in [0.0, 1.0, 60.0, 86_400.0, 1.0e7] {
        presenter_frame(&ctx, &mut v, &info, &shown, now);
    }
    assert_eq!(v.view.current, 0, "no /Dur: the page waits for the presenter");
}

/// A display time of 0 seconds advances as soon as the page is on screen: zero is a number the
/// spec allows, the time a page "shall be displayed" at most.
#[test]
fn a_display_time_of_zero_advances_once_the_page_is_on_screen() {
    let ctx = egui::Context::default();
    let (mut v, info) = presenting_view(3, PageDisplay::Single, vec![trans(0, None, 1.0, Some(0.0))]);
    presenter_frame(&ctx, &mut v, &info, &[placed(0, 0, ready(&ctx))], 0.0);
    assert_eq!(v.view.current, 1, "page 1's zero seconds are up at once");
    presenter_frame(&ctx, &mut v, &info, &[placed(1, 0, ready(&ctx))], 0.1);
    assert_eq!(v.view.current, 1, "page 2 has no display time");
}

/// A display time longer than a day is cut to a day; the largest number the file can hold would
/// otherwise be past what a timer can wait for.
#[test]
fn a_display_time_longer_than_a_day_is_cut_to_a_day() {
    for display in [1.0e9, f32::MAX] {
        let ctx = egui::Context::default();
        let (mut v, info) = presenting_view(3, PageDisplay::Single, vec![trans(0, None, 1.0, Some(display))]);
        let shown = [placed(0, 0, ready(&ctx))];
        presenter_frame(&ctx, &mut v, &info, &shown, 0.0);
        presenter_frame(&ctx, &mut v, &info, &shown, 86_399.0);
        assert_eq!(v.view.current, 0, "/Dur {display}: not yet a day");
        presenter_frame(&ctx, &mut v, &info, &shown, 86_400.5);
        assert_eq!(v.view.current, 1, "/Dur {display}: a day is up");
    }
}

/// A transition the file says lasts a day (or longer) ends within ten seconds: it can't hold the
/// screen.
#[test]
fn a_transition_of_a_day_ends_within_ten_seconds() {
    use pdfcraft_render::TransitionStyle;
    for duration in [86_400.0, f32::MAX] {
        let ctx = egui::Context::default();
        let (mut v, info) = presenting_view(3, PageDisplay::Single, vec![trans(1, Some(TransitionStyle::Wipe), duration, None)]);
        presenter_frame(&ctx, &mut v, &info, &[placed(0, 0, ready(&ctx))], 0.0);
        let shown = turn_to(&ctx, &mut v, 1);
        presenter_frame(&ctx, &mut v, &info, &shown, 0.1);
        presenter_frame(&ctx, &mut v, &info, &shown, 5.0);
        assert!(v.presenting_a_transition(), "/D {duration}: playing");
        presenter_frame(&ctx, &mut v, &info, &shown, 10.2);
        assert!(!v.presenting_a_transition(), "/D {duration}: over after ten seconds");
    }
}

/// With animations off (the preference, or the system asking for none), a transition is a cut and
/// the page's display time still counts from when it is on screen.
#[test]
fn without_animations_a_transition_cuts_and_the_display_time_counts() {
    use pdfcraft_render::TransitionStyle;
    let ctx = egui::Context::default();
    let (mut v, info) = presenting_view(3, PageDisplay::Single, vec![trans(1, Some(TransitionStyle::Wipe), 5.0, Some(1.0))]);
    presenter_frame_animating(&ctx, &mut v, &info, &[placed(0, 0, ready(&ctx))], 0.0, false);
    let shown = turn_to(&ctx, &mut v, 1);
    presenter_frame_animating(&ctx, &mut v, &info, &shown, 0.1, false);
    assert!(!v.presenting_a_transition(), "cut");
    presenter_frame_animating(&ctx, &mut v, &info, &shown, 1.2, false);
    assert_eq!(v.view.current, 2, "page 2's second is up");
}

/// A page turned by hand while a display time counts starts its own time afresh (ISO 32000-2
/// §12.4.4.1, NOTE 1: "The user can advance the page manually before the specified time has
/// expired"); the time left on the page before is not carried over.
#[test]
fn a_page_turned_by_hand_starts_its_own_display_time() {
    let ctx = egui::Context::default();
    let timed = (0..4).map(|p| trans(p, None, 1.0, Some(2.0))).collect();
    let (mut v, info) = presenting_view(4, PageDisplay::Single, timed);
    presenter_frame(&ctx, &mut v, &info, &[placed(0, 0, ready(&ctx))], 0.0);
    presenter_frame(&ctx, &mut v, &info, &[placed(0, 0, ready(&ctx))], 1.5);
    let shown = turn_to(&ctx, &mut v, 1);
    presenter_frame(&ctx, &mut v, &info, &shown, 1.5);
    presenter_frame(&ctx, &mut v, &info, &shown, 3.0);
    assert_eq!(v.view.current, 1, "page 2 has shown 1.5 of its 2 seconds");
    presenter_frame(&ctx, &mut v, &info, &shown, 3.6);
    assert_eq!(v.view.current, 2, "page 2's own 2 seconds are up");
}

/// Three pages: two hold "fox", the third has no text at all.
fn fox_pages_pdf() -> Vec<u8> {
    fox_pdf(&[])
}

/// [`fox_pages_pdf`] with `annots` (annotation dictionary bodies) on its first page.
fn fox_pdf(annots: &[&str]) -> Vec<u8> {
    fox_pdf_of("BT /F1 14 Tf 20 150 Td (fox) Tj ET", annots)
}

/// [`fox_pdf`] with `body` as the first two pages' content.
fn fox_pdf_of(body: &str, annots: &[&str]) -> Vec<u8> {
    fox_pdf_with(body, annots, false, false)
}

/// [`fox_pdf`] whose first page has a second content stream that ends before its data does, so its text layer comes
/// back cut short.
fn fox_cut_pdf(annots: &[&str]) -> Vec<u8> {
    fox_pdf_with("BT /F1 14 Tf 20 150 Td (fox) Tj ET", annots, true, false)
}

fn fox_pdf_with(body: &str, annots: &[&str], cut: bool, layered: bool) -> Vec<u8> {
    let layer = 8 + annots.len() + usize::from(cut);
    let properties = if layered { format!("/Properties << /Layer {layer} 0 R >>") } else { String::new() };
    let oc = if layered { format!("/OCProperties << /OCGs [{layer} 0 R] /D << /Order [{layer} 0 R] >> >>") } else { String::new() };
    let content = format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len());
    let page = |contents: &str| {
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] {contents}/Resources << /Font << /F1 7 0 R >> {properties} >> >>")
    };
    let refs: String = (0..annots.len()).map(|k| format!("{} 0 R ", 8 + k)).collect();
    let mut objects = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {oc} >>"),
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".to_string(),
        page(&{
            let contents = if cut { format!("/Contents [6 0 R {} 0 R] ", 8 + annots.len()) } else { "/Contents 6 0 R ".to_string() };
            if annots.is_empty() { contents } else { format!("{contents}/Annots [{refs}] ") }
        }),
        page("/Contents 6 0 R "),
        page(""),
        content,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    objects.extend(annots.iter().map(|a| format!("<< /Type /Annot /F 4 /C [1 1 0] {a} >>")));
    if cut {
        objects.push("<< /Length 4 /Filter /FlateDecode >>\nstream\nabcd\nendstream".to_string());
    }
    if layered {
        objects.push("<< /Type /OCG /Name (Fox layer) >>".to_string());
    }
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    bytes
}

/// The fox document open in an app whose text layers are read as on the web: no lanes, the canvas pass reads one
/// itself. `wakes` counts the passes the reads ask for.
fn web_text_app(wakes: Option<Arc<std::sync::atomic::AtomicUsize>>) -> PdfCraftApp {
    web_text_app_of(fox_pages_pdf(), wakes)
}

fn web_text_app_of(bytes: Vec<u8>, wakes: Option<Arc<std::sync::atomic::AtomicUsize>>) -> PdfCraftApp {
    use craft::host::{InlineJobs, Wake};

    let mut app = PdfCraftApp::for_unit_tests();
    app.open_bytes(&egui::Context::default(), "fox.pdf", None, bytes).unwrap();
    let wake = wakes.map_or_else(Wake::none, |wakes| {
        Wake::new(move || {
            wakes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        })
    });
    app.views[0].session.text_queue = Some(JobQueue::new(Arc::new(InlineJobs), wake, QueueOptions { lanes: 0, ..Default::default() }));
    app
}

/// On the web Find reaches every page, a page per pass with no other input: the page in view is read in the pass that
/// shows it, a page scrolled into view goes before the search's older demand, and each read asks for the next pass.
#[test]
fn inline_text_layers_wake_find_one_page_at_a_time() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let wakes = Arc::new(AtomicUsize::new(0));
    let mut app = web_text_app(Some(wakes.clone()));
    let view = &mut app.views[0];
    view.open_find();
    view.find.as_mut().unwrap().query = "fox".into();
    view.rerun_find();
    let pages = view.page_count;
    let (visible, rest) = text_demand(view, 0..1, false);
    view.want_text(&app.session, &visible, &rest, true);
    assert!(view.has_page_text(0), "the page in view is read in the pass that shows it");
    assert!(!view.has_page_text(1), "a pass reads one page");
    let asked = wakes.load(Ordering::Relaxed);
    assert!(asked > 0, "the read asks for the next pass");
    // Scrolled to the last page: it goes before the second page, which the search asked for first.
    let (visible, rest) = text_demand(view, pages - 1..pages, false);
    view.want_text(&app.session, &visible, &rest, true);
    assert!(view.has_page_text(pages - 1) || view.session.text_failed.contains(&(pages - 1)), "the page scrolled into view is read next");
    assert!(!view.has_page_text(1), "the search's older demand waits");
    assert!(wakes.load(Ordering::Relaxed) > asked, "each read asks for the next pass");
    for _ in 2..pages {
        let (visible, rest) = text_demand(view, pages - 1..pages, false);
        view.want_text(&app.session, &visible, &rest, true);
    }
    assert_eq!(view.find.as_ref().unwrap().matches.len(), 2, "Find completes across all pages, including the blank one");
}

#[test]
fn page_invalidation_does_not_revive_an_inline_text_layer() {
    let mut app = web_text_app(None);
    let view = &mut app.views[0];
    view.want_text(&app.session, &[0], &[], true);
    assert!(view.has_page_text(0), "the inline layer is already installed before later canvas actions");

    view.page_changed(0);
    assert!(!view.has_page_text(0), "the edit invalidated the installed layer");
    view.want_text(&app.session, &[], &[], true);
    assert!(!view.has_page_text(0), "the next pass cannot restore the invalidated layer without demanding it again");
    view.want_text(&app.session, &[0], &[], true);
    assert!(view.has_page_text(0), "fresh demand re-extracts the invalidated layer");
}

/// The web's reads share one renderer; after an edit a page is read from the document as it is now, not as the
/// renderer first opened it.
#[test]
fn web_text_layers_read_the_edited_document() {
    let ctx = &egui::Context::default();
    let mut app = web_text_app(None);
    app.views[0].want_text(&app.session, &[0], &[], true);
    assert!(app.views[0].session.texts.get(&0).is_some_and(|t| !t.glyphs.is_empty()), "the first page holds its word");
    // The two pages with text go: the blank one is the first page now.
    assert!(app.apply_edit(ctx, pdfcraft_engine::Edit::DeletePages { pages: vec![0, 1] }));
    let view = &mut app.views[0];
    view.want_text(&app.session, &[0], &[], true);
    assert!(view.has_page_text(0) || view.session.text_failed.contains(&0), "the first page is read again");
    assert!(view.session.texts.get(&0).is_none_or(|t| t.glyphs.is_empty()), "the read took the edited document");
}

/// Natively the canvas pass reads no layer itself: the lanes do, and their layers still reach Find.
#[test]
fn native_text_layers_still_submit_all_find_demand_to_workers() {
    use craft::host::{ManualJobs, Wake};

    let mut app = PdfCraftApp::for_unit_tests();
    app.open_bytes(&egui::Context::default(), "fox.pdf", None, fox_pages_pdf()).unwrap();
    let view = &mut app.views[0];
    let jobs = Arc::new(ManualJobs::new());
    view.session.text_queue = Some(JobQueue::new(jobs.clone(), Wake::none(), QueueOptions { lanes: 1, ..Default::default() }));
    view.open_find();
    view.find.as_mut().unwrap().query = "fox".into();
    view.rerun_find();
    let (visible, rest) = text_demand(view, 0..1, false);
    view.want_text(&app.session, &visible, &rest, false);
    assert!(view.session.texts.is_empty() && view.session.text_failed.is_empty(), "the pass read nothing itself");
    jobs.run_all();
    view.want_text(&app.session, &visible, &rest, false);
    assert!((0..view.page_count).all(|p| view.has_page_text(p)), "every page Find asked for was read");
    assert_eq!(view.find.as_ref().unwrap().matches.len(), 2, "the lanes' layers reach Find");
}

/// The fox document's app as on the web (text layers and copies run by the app, a page per pass), with what reaches
/// its clipboard.
fn web_copy_app() -> (PdfCraftApp, Arc<std::sync::Mutex<Vec<String>>>) {
    web_copy_app_of(fox_pages_pdf())
}

fn web_copy_app_of(bytes: Vec<u8>) -> (PdfCraftApp, Arc<std::sync::Mutex<Vec<String>>>) {
    use craft::host::{InlineJobs, Wake};
    use craft::platform::clipboard::{Clipboard, EventClipboard, TEXT};

    let mut app = web_text_app_of(bytes, None);
    let copied: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let record = copied.clone();
    app.clipboard = Clipboard::new(EventClipboard::new(
        || 0,
        move |flavors| {
            let text = flavors.iter().find(|f| f.mime == TEXT).map(|f| String::from_utf8_lossy(&f.data).into_owned());
            record.lock().unwrap().extend(text);
            Ok(0)
        },
    ));
    app.text_copies = JobQueue::new(Arc::new(InlineJobs), Wake::none(), QueueOptions { lanes: 0, ..Default::default() });
    app.text_copies_inline = true;
    (app, copied)
}

/// Runs passes' ends until the clipboard gets something, at most one per page; how many it took.
fn passes_to_clipboard(app: &mut PdfCraftApp, copied: &std::sync::Mutex<Vec<String>>) -> usize {
    let ctx = egui::Context::default();
    let mut passes = 0;
    while copied.lock().unwrap().is_empty() && passes < app.views[0].page_count {
        app.drain_text_copies(&ctx);
        passes += 1;
    }
    passes
}

/// On the web, Copy after Select All of a document whose pages are not read yet reaches the clipboard: the app reads
/// a page per pass and puts the whole text there once the last is read.
#[test]
fn web_copy_of_select_all_on_unread_pages_reaches_the_clipboard() {
    let (mut app, copied) = web_copy_app();
    app.views[0].session.all_text = true;
    assert!(app.views[0].session.texts.is_empty(), "no page is read yet");
    assert!(app.execute(&egui::Context::default(), "edit.copy"));
    let passes = passes_to_clipboard(&mut app, &copied);
    assert_eq!(copied.lock().unwrap().as_slice(), ["fox\nfox"], "the whole document's text, once");
    assert!(passes > 1, "no pass read the whole document");
}

/// On the web, Copy of a selection across pages, one of them not read yet, reaches the clipboard with each page's part.
#[test]
fn web_copy_of_a_selection_across_an_unread_page_reaches_the_clipboard() {
    let (mut app, copied) = web_copy_app();
    app.views[0].want_text(&app.session, &[0], &[], true);
    assert!(app.views[0].has_page_text(0) && !app.views[0].has_page_text(1));
    app.views[0].session.text.selection = Some(TextSelection::new(0, craft::pages::ui::TextSpan::run(0, 1, 2)));
    assert!(app.views[0].selection_waits_for_text().is_some(), "the selection waits for its second page");
    assert!(app.execute(&egui::Context::default(), "edit.copy"));
    passes_to_clipboard(&mut app, &copied);
    assert_eq!(copied.lock().unwrap().as_slice(), ["fox\nfox"], "both pages' parts");
}

/// A highlight over the fox page's word, one over blank paper, and a note comment.
const FOX_MARK: &str = "/Subtype /Highlight /Rect [18 146 40 164] /QuadPoints [18 164 40 164 18 146 40 146]";
const BLANK_MARK: &str = "/Subtype /Highlight /Rect [18 40 100 60] /QuadPoints [18 60 100 60 18 40 100 40]";
const NOTE: &str = "/Subtype /Text /Rect [200 100 220 120] /Contents (Note)";

fn notice(text: &str) -> craft::ui::notices::PostedNotice {
    craft::ui::notices::PostedNotice::new(text)
}

/// Drains the text copies a few passes, as the passes of a running app would.
fn drain_passes(app: &mut PdfCraftApp) {
    let ctx = egui::Context::default();
    for _ in 0..4 {
        app.drain_text_copies(&ctx);
    }
}

/// Copy text on a highlight whose page text is not read yet is read in the background and reaches the clipboard.
#[test]
fn web_copy_of_marked_text_on_an_unread_page_reaches_the_clipboard() {
    let (mut app, copied) = web_copy_app_of(fox_pdf(&[FOX_MARK]));
    assert!(!app.views[0].has_page_text(0), "the page is not read yet");
    app.copy_comment_text(0, 0, 0);
    assert!(copied.lock().unwrap().is_empty(), "nothing is copied before the read");
    drain_passes(&mut app);
    assert_eq!(copied.lock().unwrap().as_slice(), ["fox"]);
}

/// A copy waiting for its page's text is dropped when the document closes before the text arrives.
#[test]
fn marked_text_is_not_copied_after_its_document_closed() {
    let (mut app, copied) = web_copy_app_of(fox_pdf(&[FOX_MARK]));
    app.copy_comment_text(0, 0, 0);
    app.close_tab(0);
    drain_passes(&mut app);
    assert!(copied.lock().unwrap().is_empty(), "{:?}", copied.lock().unwrap());
}

/// A later copy replaces one still waiting for its page's text, so the older text never lands over it.
#[test]
fn a_later_copy_replaces_marked_text_still_being_read() {
    let (mut app, copied) = web_copy_app_of(fox_pdf(&[FOX_MARK, NOTE]));
    app.copy_comment_text(0, 0, 0);
    app.copy_comment_text(0, 0, 1);
    drain_passes(&mut app);
    assert_eq!(copied.lock().unwrap().as_slice(), ["Note"]);
}

/// Refusing a cached blank mark or a missing annotation does not discard the accepted document copy.
#[test]
fn refused_mark_does_not_cancel_pending_document_copy() {
    for index in [0, 999] {
        let (mut app, copied) = web_copy_app_of(fox_pdf(&[BLANK_MARK]));
        app.views[0].want_text(&app.session, &[0], &[], true);
        app.views[0].session.all_text = true;
        assert!(app.execute(&egui::Context::default(), "edit.copy"));
        assert!(copied.lock().unwrap().is_empty(), "the document copy is queued");
        app.copy_comment_text(0, 0, index);
        drain_passes(&mut app);
        assert_eq!(copied.lock().unwrap().as_slice(), ["fox\nfox"], "refused mark index {index}");
    }
}

/// A note whose new write fails must not cancel an older accepted copy.
#[test]
fn failed_mark_note_does_not_cancel_pending_document_copy() {
    use craft::platform::clipboard::{Clipboard, ClipboardError, EventClipboard, TEXT};
    let (mut app, copied) = web_copy_app_of(fox_pdf(&[NOTE]));
    let record = copied.clone();
    app.clipboard = Clipboard::new(EventClipboard::new(
        || 0,
        move |flavors| {
            let text = flavors.iter().find(|f| f.mime == TEXT).map(|f| String::from_utf8_lossy(&f.data).into_owned());
            if text.as_deref() == Some("Note") {
                return Err(ClipboardError::Unavailable);
            }
            record.lock().unwrap().extend(text);
            Ok(0)
        },
    ));
    app.views[0].session.all_text = true;
    assert!(app.execute(&egui::Context::default(), "edit.copy"));
    app.copy_comment_text(0, 0, 0);
    drain_passes(&mut app);
    assert_eq!(copied.lock().unwrap().as_slice(), ["fox\nfox"]);
}

/// A fenced note write is not a newer clipboard copy.
#[test]
fn fenced_mark_note_does_not_cancel_pending_document_copy() {
    let (mut app, copied) = web_copy_app_of(fox_pdf(&[NOTE]));
    app.views[0].session.all_text = true;
    assert!(app.execute(&egui::Context::default(), "edit.copy"));
    app.clipboard.set_synthetic(true);
    app.copy_comment_text(0, 0, 0);
    app.clipboard.set_synthetic(false);
    assert!(copied.lock().unwrap().is_empty(), "the note was fenced");
    drain_passes(&mut app);
    assert_eq!(copied.lock().unwrap().as_slice(), ["fox\nfox"]);
}

/// A mark's text must not depend on whether the page was already read; keep current layer visibility.
#[test]
fn marked_copy_uses_current_layer_visibility_on_unread_pages() {
    for visible in [false, true] {
        for read_first in [false, true] {
            let bytes = fox_pdf_with("/OC /Layer BDC BT /F1 14 Tf 20 150 Td (fox) Tj ET EMC", &[FOX_MARK], false, true);
            let (mut app, copied) = web_copy_app_of(bytes);
            let id = app.views[0].id;
            if !visible {
                assert!(app.session.set_layer_visible(id, 0, false), "the fixture's layer toggles");
            }
            if read_first {
                app.views[0].want_text(&app.session, &[0], &[], true);
                assert!(app.views[0].has_page_text(0));
            }
            app.copy_comment_text(0, 0, 0);
            drain_passes(&mut app);
            let text = copied.lock().unwrap();
            let expected: &[&str] = if visible { &["fox"] } else { &[] };
            assert_eq!(text.as_slice(), expected, "visible {visible}, read first {read_first}");
        }
    }
}

/// A mark over no text or only blank glyphs, copied from a page read already or one read in the background, leaves
/// the clipboard as it was and says why.
#[test]
fn marked_text_that_is_empty_never_reaches_the_clipboard() {
    let blank_glyphs = "BT /F1 14 Tf 20 150 Td (   ) Tj ET";
    for (body, mark) in [("BT /F1 14 Tf 20 150 Td (fox) Tj ET", BLANK_MARK), (blank_glyphs, FOX_MARK)] {
        for read_first in [true, false] {
            let (mut app, copied) = web_copy_app_of(fox_pdf_of(body, &[mark]));
            app.put_text("before");
            if read_first {
                app.views[0].want_text(&app.session, &[0], &[], true);
                assert!(app.views[0].has_page_text(0));
            }
            app.posted_notices.clear();
            app.copy_comment_text(0, 0, 0);
            drain_passes(&mut app);
            assert_eq!(copied.lock().unwrap().as_slice(), ["before"], "{body}, read first: {read_first}");
            assert!(app.posted_notices.contains(&notice("There is no text to copy")), "{body}, read first {read_first}: {:?}", app.posted_notices);
        }
    }
    let (mut app, copied) = web_copy_app_of(fox_pdf(&[FOX_MARK]));
    app.put_marked(Ok("  \n "));
    assert_eq!(copied.lock().unwrap().as_slice(), [] as [&str; 0], "blanks alone are not put");
}

/// The background read says so when the page could not be read, and when the mark is too large for the page: the job
/// ends in the reason, not in empty text.
#[test]
fn a_background_read_that_is_refused_ends_in_its_reason() {
    use crate::app::CopyText;
    use crate::state::{CopyStep, DocumentCopyJob};
    let (app, _) = web_copy_app_of(fox_pdf(&[FOX_MARK]));
    let (view, doc) = (&app.views[0], app.session.get(app.views[0].id).unwrap());
    let a = doc.info.annotations.iter().find(|a| a.subtype == "Highlight").unwrap();
    let info = doc.info.pages[0].clone();
    let mark = |quads: Vec<[f32; 8]>| crate::app::Mark { page: 0, info: info.clone(), quads };
    let cancel = craft::host::queue::Cancel::new();
    let run = |job: DocumentCopyJob| match job.run(&cancel, usize::MAX) {
        Some(CopyStep::Marked(read)) => read,
        _ => panic!("a mark's copy ends in its text or reason"),
    };
    let config = app.session.render_config(view.id).unwrap();
    assert_eq!(run(DocumentCopyJob::of_mark(view, doc, mark(a.quads.clone()), config.clone())), Ok("fox".to_string()));
    assert_eq!(run(DocumentCopyJob::of_mark(view, doc, mark(a.quads.clone()), config.clone()).without_file()), Err(CopyText::Unreadable));
    let many = pdfcraft_render::MAX_MARK_WORK / 3 + 1;
    assert_eq!(run(DocumentCopyJob::of_mark(view, doc, mark(vec![a.quads[0]; many]), config)), Err(CopyText::TooLarge));
}

/// A mark on a page whose text was cut short copies nothing and says the page could not be read, whether the page's
/// text was read already or is read in the background: the words it did read are only part of what the mark covers.
#[test]
fn marked_text_on_a_page_cut_short_is_not_copied() {
    for read_first in [true, false] {
        let (mut app, copied) = web_copy_app_of(fox_cut_pdf(&[FOX_MARK]));
        app.put_text("before");
        if read_first {
            app.views[0].want_text(&app.session, &[0], &[], true);
            assert!(app.views[0].session.texts.get(&0).is_some_and(|t| t.truncated), "the fixture's page text is cut short");
        }
        app.posted_notices.clear();
        app.copy_comment_text(0, 0, 0);
        drain_passes(&mut app);
        assert_eq!(copied.lock().unwrap().as_slice(), ["before"], "read first: {read_first}");
        assert!(app.posted_notices.contains(&notice("The page's text could not be read")), "read first {read_first}: {:?}", app.posted_notices);
    }
}

/// The job itself ends in the reason for a cut-short page, whether it reads the page or is handed its text layer.
#[test]
fn a_background_read_of_a_page_cut_short_ends_in_its_reason() {
    use crate::app::CopyText;
    use crate::state::{CopyStep, DocumentCopyJob};
    let (mut app, _) = web_copy_app_of(fox_cut_pdf(&[FOX_MARK]));
    for read_first in [false, true] {
        if read_first {
            app.views[0].want_text(&app.session, &[0], &[], true);
        }
        let (view, doc) = (&app.views[0], app.session.get(app.views[0].id).unwrap());
        let a = doc.info.annotations.iter().find(|a| a.subtype == "Highlight").unwrap();
        let mark = crate::app::Mark { page: 0, info: doc.info.pages[0].clone(), quads: a.quads.clone() };
        let job = DocumentCopyJob::of_mark(view, doc, mark, app.session.render_config(view.id).unwrap());
        let Some(CopyStep::Marked(read)) = job.run(&craft::host::queue::Cancel::new(), usize::MAX) else {
            panic!("a mark's copy ends in its text or reason")
        };
        assert_eq!(read, Err(CopyText::Unreadable), "read first: {read_first}");
    }
}

/// The menu row of a mark on a cut-short page agrees with what the copy says: not ready, and the same reason.
#[test]
fn the_menu_row_of_a_mark_on_a_page_cut_short_says_it_could_not_be_read() {
    use crate::app::CopyText;
    let (mut app, _) = web_copy_app_of(fox_cut_pdf(&[FOX_MARK]));
    app.views[0].want_text(&app.session, &[0], &[], true);
    assert!(app.views[0].session.texts.get(&0).is_some_and(|t| t.truncated), "the fixture's page text is cut short");
    let doc = app.session.get(app.views[0].id).unwrap();
    let a = doc.info.annotations.iter().find(|a| a.subtype == "Highlight").unwrap();
    let state = app.views[0].session.copy_text_state(&doc.info, a);
    assert_eq!(state, CopyText::Unreadable);
    assert_eq!(state.reason().as_deref(), Some("The page's text could not be read"));
}

/// The app with a clipboard that takes text but fails an image write when `image_fails`; what reached it as text.
fn web_image_copy_app(image_fails: bool) -> (PdfCraftApp, Arc<std::sync::Mutex<Vec<String>>>) {
    use craft::platform::clipboard::{Clipboard, ClipboardError, EventClipboard, RGBA8, TEXT};

    let (mut app, _) = web_copy_app_of(fox_pdf(&[FOX_MARK]));
    let copied: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let record = copied.clone();
    app.clipboard = Clipboard::new(EventClipboard::new(
        || 0,
        move |flavors| {
            if image_fails && flavors.iter().any(|f| f.mime == RGBA8) {
                return Err(ClipboardError::Unavailable);
            }
            let text = flavors.iter().find(|f| f.mime == TEXT).map(|f| String::from_utf8_lossy(&f.data).into_owned());
            record.lock().unwrap().extend(text);
            Ok(0)
        },
    ));
    let mut png = Vec::new();
    image::RgbImage::from_pixel(8, 8, image::Rgb([100, 150, 200])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    app.add_image(&egui::Context::default(), "test.png".into(), png);
    (app, copied)
}

type ImageCopy = fn(&mut PdfCraftApp) -> bool;

/// Copies that put an image on the clipboard themselves, and the marked-text copy they are tried over.
fn image_copies() -> [(&'static str, ImageCopy); 2] {
    [
        ("Copy Image", |app| app.copy_page_image(0, 0)),
        ("area snapshot", |app| app.snapshot(&egui::Context::default(), 0, 0, [0.0, 0.0, 100.0, 100.0]).is_ok()),
    ]
}

/// An image copied while a mark's text is still being read is the newer copy: the text never lands over it.
#[test]
fn a_copied_image_replaces_marked_text_still_being_read() {
    for (name, copy) in image_copies() {
        let (mut app, copied) = web_image_copy_app(false);
        app.copy_comment_text(0, 0, 0);
        assert!(copy(&mut app), "{name} copies");
        drain_passes(&mut app);
        assert!(copied.lock().unwrap().is_empty(), "{name}: {:?}", copied.lock().unwrap());
    }
}

/// An image copy that fails is no newer copy: the text still being read goes to the clipboard.
#[test]
fn a_failed_image_copy_leaves_marked_text_still_being_read() {
    for (name, copy) in image_copies() {
        let (mut app, copied) = web_image_copy_app(true);
        app.copy_comment_text(0, 0, 0);
        assert!(!copy(&mut app), "{name} fails");
        drain_passes(&mut app);
        assert_eq!(copied.lock().unwrap().as_slice(), ["fox"], "{name}");
    }
}

/// The refusals put a notice up and nothing on the clipboard.
#[test]
fn a_refused_mark_says_why_and_writes_nothing() {
    use crate::app::CopyText;
    let (mut app, copied) = web_copy_app_of(fox_pdf(&[FOX_MARK]));
    app.put_text("before");
    for (why, notice_text) in [
        (CopyText::TooLarge, "The marked text is too large to copy"),
        (CopyText::Unreadable, "The page's text could not be read"),
        (CopyText::NoText, "There is no text to copy"),
    ] {
        app.posted_notices.clear();
        app.put_marked(Err(why));
        assert!(app.posted_notices.contains(&notice(notice_text)), "{why:?}: {:?}", app.posted_notices);
    }
    assert_eq!(copied.lock().unwrap().as_slice(), ["before"]);
}

/// A page whose text could not be read is not "no text here": the notice says so, and nothing is written.
#[test]
fn marked_text_of_an_unreadable_page_says_it_could_not_be_read() {
    let (mut app, copied) = web_copy_app_of(fox_pdf(&[FOX_MARK]));
    app.views[0].session.text_failed.insert(0);
    app.copy_comment_text(0, 0, 0);
    drain_passes(&mut app);
    assert!(copied.lock().unwrap().is_empty());
    assert!(app.posted_notices.contains(&notice("The page's text could not be read")), "{:?}", app.posted_notices);
}

/// The menus ask for a mark's state every frame: a mark is tested against its page's glyphs once per text layer and
/// quad list, and a mark too large for the page's glyphs is refused without being tested at all.
#[test]
fn a_marks_state_is_decided_once_per_text_layer_and_bounded() {
    let (mut app, _) = web_copy_app_of(fox_pdf(&[FOX_MARK]));
    app.views[0].want_text(&app.session, &[0], &[], true);
    let id = app.views[0].id;
    let info = app.session.get(id).unwrap().info.clone();
    let mark = info.annotations.iter().find(|a| a.subtype == "Highlight").unwrap().clone();
    let session = &mut app.views[0].session;
    assert_eq!(session.copy_text_state(&info, &mark), crate::app::CopyText::Ready);
    for _ in 0..50 {
        assert_eq!(session.copy_text_state(&info, &mark), crate::app::CopyText::Ready);
    }
    assert_eq!(session.mark_cover.scans(), 1, "asking again costs no scan");
    let mut moved = mark.clone();
    moved.quads = vec![[200.0, 60.0, 260.0, 60.0, 200.0, 40.0, 260.0, 40.0]];
    assert_eq!(session.copy_text_state(&info, &moved), crate::app::CopyText::NoText, "other quads are tested again");
    assert_eq!(session.mark_cover.scans(), 2);
    let mut huge = mark.clone();
    huge.quads = vec![mark.quads[0]; pdfcraft_render::MAX_MARK_WORK / 3 + 1];
    assert_eq!(session.copy_text_state(&info, &huge), crate::app::CopyText::TooLarge);
    assert_eq!(session.mark_cover.scans(), 2, "a mark past the budget is not tested");
    session.texts.clear();
    session.texts.insert(0, std::sync::Arc::new(pdfcraft_render::PageText::default()));
    assert_eq!(session.copy_text_state(&info, &mark), crate::app::CopyText::NoText, "a new text layer is tested again");
    assert_eq!(session.mark_cover.scans(), 3);
}

/// The menu cache holds no text layer alive and no more than a bounded number of answers, whatever is asked.
#[test]
fn the_mark_cache_lets_its_layers_go_and_stays_bounded() {
    use std::sync::Arc;
    let (mut app, _) = web_copy_app_of(fox_pdf(&[FOX_MARK]));
    let id = app.views[0].id;
    let info = app.session.get(id).unwrap().info.clone();
    let mark = info.annotations.iter().find(|a| a.subtype == "Highlight").unwrap().clone();
    let session = &mut app.views[0].session;
    let layer = Arc::new(pdfcraft_render::PageText::default());
    let weak = Arc::downgrade(&layer);
    session.texts.insert(0, layer);
    session.copy_text_state(&info, &mark);
    assert_eq!(session.mark_cover.kept(), 1);
    session.texts.clear();
    assert_eq!(weak.strong_count(), 0, "the cache does not keep the layer");
    for k in 0..300 {
        session.texts.insert(0, Arc::new(pdfcraft_render::PageText::default()));
        let mut other = mark.clone();
        other.index = k;
        session.copy_text_state(&info, &other);
        assert!(session.mark_cover.kept() <= 2, "answers of dead layers are dropped: {}", session.mark_cover.kept());
    }
    let layer = Arc::new(pdfcraft_render::PageText::default());
    session.texts.insert(0, layer);
    for k in 0..1000 {
        let mut other = mark.clone();
        other.index = k;
        session.copy_text_state(&info, &other);
    }
    assert!(session.mark_cover.kept() <= 256, "{}", session.mark_cover.kept());
}

/// Replace all rewrites the matches of every page in one undo step, and a page whose text was
/// read but holds no match (the third) neither takes part in the step nor stops it.
#[test]
fn replace_all_is_one_undo_step_and_counts_pages_whose_matches_had_no_paragraph() {
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
        {
            let mut app = PdfCraftApp::for_unit_tests();
            app.set_option(&cc.egui_ctx, "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "fox.pdf", None, fox_pages_pdf()).unwrap();
            app
        }
    });
    h.run_steps(3);
    let id = h.state().views[0].id;
    let before = h.state().session.get(id).unwrap().bytes.clone();
    let depth = h.state().session.get(id).unwrap().undo_depth();
    // PLAN: assumed `DocView::open_replace` and `Find::{query, case_query, replacement}` keep their names (pdf-canvas-w14)
    {
        let view = &mut h.state_mut().views[0];
        view.open_replace();
        let find = view.find.as_mut().unwrap();
        find.query = "fox".into();
        find.case_query = "fox".into();
        find.replacement = "owl".into();
        // A query set here, not typed into the field, starts its search as the field's edit does.
        view.rerun_find();
    }
    // The text layers arrive over a few frames; the matches of the two pages with text follow.
    for _ in 0..200 {
        h.run_steps(2);
        if h.state().views[0].find.as_ref().is_some_and(|f| f.matches.len() == 2) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(h.state().views[0].find.as_ref().map(|f| f.matches.len()), Some(2), "one match on each of the two pages with text");
    h.state_mut().views[0].pending_action = Some(ViewAction::Replace { all: true });
    h.run_steps(3);
    let doc = h.state().session.get(id).unwrap();
    assert_eq!(doc.undo_depth(), depth + 1, "both pages are one undo step");
    assert_ne!(doc.bytes, before, "the text changed");
    h.state_mut().undo(&egui::Context::default());
    let doc = h.state().session.get(id).unwrap();
    assert_eq!((doc.undo_depth(), &doc.bytes), (depth, &before), "one undo puts both pages back");
}

/// A one-page PDF with a text field `log` holding "old", and a link that runs `script`.
fn script_link_pdf(script: &str) -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".into(),
        "<< /Type /Page /Parent 2 0 R /Annots [6 0 R 4 0 R] >>".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (log) /V (old) /DV (dflt) /Rect [20 250 180 270] /P 3 0 R /F 4 >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
        format!("<< /Type /Annot /Subtype /Link /Rect [20 20 180 60] /Border [0 0 0] /A << /S /JavaScript /JS ({script}) >> >>"),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    pdf
}

/// Runs the pending script to its end, as the frame passes would.
fn finish_script(app: &mut PdfCraftApp, ctx: &egui::Context) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while app.script_pending.is_some() && std::time::Instant::now() < deadline {
        app.poll_script_dialog(ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.script_pending.is_none(), "the script finished");
}

fn log_value(app: &PdfCraftApp, id: pdfcraft_engine::DocId) -> Vec<String> {
    app.session.get(id).unwrap().form.iter().find(|f| f.name == "log").unwrap().value.clone()
}

/// A link's chained actions come after the link's own script (ISO 32000-2 §12.6.2): a chained form
/// reset waits until the script has ended, then resets what the script set, in one step, and the
/// script's result is not dropped as stale (the reset leaves the field at its default, not at the
/// script's value).
#[test]
fn a_link_script_keeps_its_result_when_a_chained_reset_edits_the_document() {
    let ctx = &egui::Context::default();
    let mut app = PdfCraftApp::for_unit_tests();
    app.open_bytes(ctx, "link.pdf", None, script_link_pdf("getField\\('log'\\).value = 'ran';")).unwrap();
    let (index, id) = app.active_ids().unwrap();
    let chain = [LinkTarget::JavaScript(String::new()), LinkTarget::ResetForm { fields: Vec::new(), exclude: false }];
    follow_actions(&mut app, ctx, index, chain, Some((0, 0)));
    assert!(app.script_pending.is_some(), "the script started");
    assert!(app.views[index].session.pending_edit.is_none(), "the reset is held while the script runs");
    assert_eq!(log_value(&app, id), ["old"], "nothing has reset the field yet");
    finish_script(&mut app, ctx);
    assert_eq!(log_value(&app, id), ["dflt"], "the reset came after the script's own change");
}

/// A script that fails does not hold its chain back: the chained reset still runs, once.
#[test]
fn a_chained_reset_runs_when_the_links_script_fails() {
    let ctx = &egui::Context::default();
    let mut app = PdfCraftApp::for_unit_tests();
    app.open_bytes(ctx, "link.pdf", None, script_link_pdf("throw 'x';")).unwrap();
    let (index, id) = app.active_ids().unwrap();
    let chain = [LinkTarget::JavaScript(String::new()), LinkTarget::ResetForm { fields: Vec::new(), exclude: false }];
    follow_actions(&mut app, ctx, index, chain, Some((0, 0)));
    finish_script(&mut app, ctx);
    assert_eq!(log_value(&app, id), ["dflt"]);
}

/// An edit already waiting at the click (a pop-up's text committed by it) lands before the link's
/// script starts, not after it: it is not held out of the document while the script runs.
#[test]
fn a_waiting_edit_lands_before_the_links_script_starts() {
    let ctx = &egui::Context::default();
    let mut app = PdfCraftApp::for_unit_tests();
    app.open_bytes(ctx, "link.pdf", None, script_link_pdf("getField\\('log'\\).value = 'ran';")).unwrap();
    let (index, id) = app.active_ids().unwrap();
    app.views[index].session.pending_edit =
        Some(pdfcraft_engine::Edit::SetFieldValue { name: "log".into(), value: pdfcraft_engine::FieldValue::Text("typed".into()) });
    let chain = [LinkTarget::JavaScript(String::new()), LinkTarget::ResetForm { fields: Vec::new(), exclude: false }];
    follow_actions(&mut app, ctx, index, chain, Some((0, 0)));
    assert!(app.script_pending.is_some(), "the script started");
    assert!(app.views[index].session.pending_edit.is_none(), "the waiting edit is not held back");
    assert_eq!(log_value(&app, id), ["typed"], "the edit is in the document while the script runs");
    finish_script(&mut app, ctx);
    assert_eq!(log_value(&app, id), ["dflt"], "the chained reset still comes after the script");
}

/// A click refused because another script is running runs none of the link's chained actions, and
/// leaves the running script's result alone.
#[test]
fn a_refused_script_click_runs_no_chained_actions() {
    let ctx = &egui::Context::default();
    let mut app = PdfCraftApp::for_unit_tests();
    app.open_bytes(ctx, "link.pdf", None, script_link_pdf("getField\\('log'\\).value = 'ran';")).unwrap();
    let (index, id) = app.active_ids().unwrap();
    app.start_link_script(id, 0, 0);
    assert!(app.script_pending.is_some(), "the first script started");
    let chain = [LinkTarget::JavaScript(String::new()), LinkTarget::ResetForm { fields: Vec::new(), exclude: false }];
    follow_actions(&mut app, ctx, index, chain, Some((0, 0)));
    assert!(app.views[index].session.pending_edit.is_none(), "no reset was queued");
    finish_script(&mut app, ctx);
    assert_eq!(log_value(&app, id), ["ran"], "the running script's result was kept");
}

/// One page with an empty signature field `Approver`; `flags` is its `/Ff`.
fn signature_field_pdf(flags: u32) -> Vec<u8> {
    format!(
        "%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R] >> >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [6 0 R] >> endobj
6 0 obj << /Type /Annot /Subtype /Widget /FT /Sig /T (Approver) /Ff {flags} /Rect [20 20 280 80] /P 3 0 R /F 4 >> endobj
trailer << /Root 1 0 R >>
%%EOF"
    )
    .into_bytes()
}

/// A click on an unsigned field asks for a Digital ID, unless the field is read-only: the signer
/// refuses that one, so its entry in the Signatures panel opens instead (#9440).
#[test]
fn a_read_only_signature_field_opens_its_panel_entry_instead_of_signing() {
    for (flags, read_only) in [(0, false), (1, true)] {
        let mut app = crate::PdfCraftApp::for_unit_tests();
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "form.pdf", None, signature_field_pdf(flags)).unwrap();
        let listed = app.session.get(app.views[0].id).unwrap().signatures.iter().map(|s| (s.field.clone(), s.read_only)).collect::<Vec<_>>();
        assert_eq!(listed, [("Approver".to_string(), read_only)], "the fixture's listing");
        app.views[0].session.sign.field = Some("Approver".into());
        finish_sign_requests(&mut app, &ctx, 0, QuickTool::Select, None);
        let panel = crate::side_panels::state(&app)["side_panel"].as_str().map(str::to_owned);
        assert_eq!(app.sign_draft.is_some(), !read_only, "read-only {read_only}: signing starts only on a field that can be signed");
        assert_eq!(app.sig_open.is_open(&"Approver".to_string()), read_only, "read-only {read_only}: the panel entry opens");
        assert_eq!(panel.as_deref() == Some("Signatures"), read_only, "read-only {read_only}: the Signatures panel shows, not {panel:?}");
    }
}

#[test]
fn view_history_restores_scroll_position_and_pending_destinations() -> Result<(), Box<dyn std::error::Error>> {
    use craft::pages::PageSpacing;
    use craft::pages::ui::view::GoTo;

    let info = DocInfo { pages: vec![page_info(); 5], ..Default::default() };
    let mut v = DocView::new(DocId(1), &info, ViewDefaults::default(), true);
    let gap = 14.0_f64;
    v.spacing = Some(PageSpacing { gap, margin: 14.0, side: 12.0, white_space_pad: 12.0, seam: 1.0 });
    v.viewport = Rect::from_min_size(pos2(0.0, 40.0), vec2(800.0, 600.0));
    v.view.current = 0;
    v.session.placed = vec![PlacedPage::new(0, Rect::from_min_size(pos2(100.0, 40.0 + gap as f32 - 300.0), vec2(600.0, 1000.0)), 1.0, (0.0, 1000.0))];

    // Leaving a scrolled page records its exact scroll fraction (`0.3`) and restores it on Back.
    v.go_to_page(2);
    assert!(v.view_history(false));
    assert_eq!(v.view.current, 0);
    match v.view.go_to {
        Some(GoTo::Top { page: 0, fraction }) if (fraction - 0.3).abs() < 1e-5 => {}
        other => return Err(format!("expected page 0 at fraction ~0.3, got {other:?}").into()),
    }

    // Pending `/XYZ` and `/FitR` destinations preserve their exact `GoTo` across view history,
    // including across zoom changes before drawing (no stale cached geometry).
    v.go_to_dest(2, DestView::Xyz { left: None, top: Some(300.0), zoom: None }, &info);
    let expected_xyz = v.view.go_to.ok_or("expected pending GoTo after XYZ")?;
    assert!(matches!(expected_xyz, GoTo::Corner { page: 2, .. }));
    assert!(v.view_history(false));
    assert_eq!(v.view.current, 0);
    assert!(v.view_history(true));
    assert_eq!(v.view.current, 2);
    assert_eq!(v.view.go_to, Some(expected_xyz));

    v.go_to_dest(3, DestView::FitR { rect: [0.0, 200.0, 100.0, 300.0] }, &info);
    let expected_fitr = v.view.go_to.ok_or("expected pending GoTo::Rect after FitR")?;
    assert!(matches!(expected_fitr, GoTo::Rect { page: 3, .. }));
    v.view.zoom = 9.0;
    v.view.fit = Fit::None;
    assert!(v.view_history(false));
    assert_eq!(v.view.current, 2);
    assert!(v.view_history(true));
    assert_eq!(v.view.current, 3);
    assert_eq!(v.view.go_to, Some(expected_fitr));

    // A short interior page (100 pt) below `viewport.top() + gap` keeps its finite signed fraction (< -1.0).
    v.view.go_to = None;
    v.view.current = 1;
    v.session.placed = vec![PlacedPage::new(1, Rect::from_min_size(pos2(100.0, 40.0 + gap as f32 + 236.0), vec2(600.0, 100.0)), 1.0, (0.0, 100.0))];
    v.go_to_page(4);
    assert!(v.view_history(false));
    assert_eq!(v.view.current, 1);
    match v.view.go_to {
        Some(GoTo::Top { page: 1, fraction }) if (fraction - (-2.36)).abs() < 1e-5 => {}
        other => return Err(format!("expected page 1 at unclamped fraction ~-2.36, got {other:?}").into()),
    }

    // Direct push to `pub back` with no matching `back_places` keeps later recorded places intact.
    v.back.clear();
    v.back_places.clear();
    v.forward.clear();
    v.forward_places.clear();
    v.back.push(1);
    v.view.go_to = None;
    v.view.current = 2;
    v.session.placed = vec![PlacedPage::new(2, Rect::from_min_size(pos2(100.0, 40.0 + gap as f32 - 300.0), vec2(600.0, 1000.0)), 1.0, (0.0, 1000.0))];
    v.go_to_page(4);
    assert!(v.view_history(false));
    assert_eq!(v.view.current, 2);
    match v.view.go_to {
        Some(GoTo::Top { page: 2, fraction }) if (fraction - 0.3).abs() < 1e-5 => {}
        other => return Err(format!("expected page 2 at fraction ~0.3 after external back push, got {other:?}").into()),
    }
    assert!(v.view_history(false));
    assert_eq!(v.view.current, 1);
    assert_eq!(v.view.go_to, Some(GoTo::Top { page: 1, fraction: 0.0 }));
    Ok(())
}

#[test]
fn a_3d_model_mark_reads_on_any_paper() {
    use craft::theme::{Rgba, contrast_ratio};
    // Custom reading colours allow any background, mid tones and saturated ones too.
    let levels = [0x00, 0x33, 0x55, 0x77, 0x80, 0x99, 0xBB, 0xDD, 0xFF];
    for r in levels {
        for g in levels {
            for b in levels {
                let paper = Color32::from_rgb(r, g, b);
                let (title, notice) = super::page_overlays::model_mark_colours(paper);
                for colour in [title, notice] {
                    assert!(contrast_ratio(Rgba::from(colour), Rgba::from(paper)) >= 4.5, "{colour:?} on {paper:?}");
                }
            }
        }
    }
}
