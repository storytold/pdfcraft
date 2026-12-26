use super::*;

fn page(content: &str, second_face: &str) -> Document {
    let mut doc = text_page(content);
    doc.update_dict(pdfcraft_cos::ObjRef::new(6, 0), |font| {
        *font = Dict::new();
        font.set(b"Type".to_vec(), Object::name("Font"));
        font.set(b"Subtype".to_vec(), Object::name("Type1"));
        font.set(b"BaseFont".to_vec(), Object::name(second_face));
        font.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
    })
    .unwrap();
    doc
}

fn multi_stream_page(contents: &[&str]) -> Document {
    let mut doc = page("", "Helvetica");
    let streams =
        contents.iter().map(|content| Object::Ref(doc.add(Object::Stream(Stream::from_raw(Dict::new(), content.as_bytes().to_vec()))))).collect();
    set_page_contents(&mut doc, Object::Array(streams), None);
    doc
}

fn panel_form(doc: &mut Document, content: &str, matrix: [i64; 6]) {
    let mut dict = Dict::new();
    dict.set(b"Subtype".to_vec(), Object::name("Form"));
    dict.set(b"BBox".to_vec(), Object::Array([0, 0, 600, 800].map(Object::Int).to_vec()));
    dict.set(b"Matrix".to_vec(), Object::Array(matrix.map(Object::Int).to_vec()));
    let form = doc.add(Object::Stream(Stream::from_raw(dict, content.as_bytes().to_vec())));
    let page = pdfcraft_model::pages(doc)[0].obj;
    doc.update_dict(page, |page| {
        let mut resources = page.get(b"Resources").and_then(Object::as_dict).cloned().unwrap();
        let mut xobjects = Dict::new();
        xobjects.set(b"Panel".to_vec(), Object::Ref(form));
        resources.set(b"XObject".to_vec(), Object::Dict(xobjects));
        page.set(b"Resources".to_vec(), Object::Dict(resources));
    })
    .unwrap();
}

#[test]
fn separates_rows_when_background_is_in_a_separate_stream() {
    let doc = multi_stream_page(&["q 60 690 200 25 re f Q", "BT /F1 12 Tf 72 700 Td (Panel) Tj 0 -18 Td (Outside) Tj ET"]);

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Panel", "Outside"]);
}

#[test]
fn separates_rows_when_distinct_panels_are_in_separate_streams() {
    let doc =
        multi_stream_page(&["60 690 200 25 re f BT /F1 12 Tf 72 700 Td (Upper) Tj ET", "60 670 200 20 re f BT /F1 12 Tf 72 682 Td (Lower) Tj ET"]);

    let blocks = text::reading_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Upper", "Lower"]);
}

#[test]
fn joins_rows_when_same_panel_spans_separate_streams() {
    let doc = multi_stream_page(&["60 650 200 65 re f BT /F1 12 Tf 72 700 Td (First) Tj ET", "BT /F1 12 Tf 72 682 Td (Second) Tj ET"]);

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), ["First\nSecond"]);
}

#[test]
fn separates_rows_when_rectangle_and_fill_are_in_separate_streams() {
    let doc = multi_stream_page(&["q 2 0 0 2 20 10 cm 120 352.5 -100 -12.5 re", "f Q BT /F1 12 Tf 72 700 Td (Panel) Tj 0 -18 Td (Outside) Tj ET"]);

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Panel", "Outside"]);
}

#[test]
fn separates_page_rows_when_transformed_background_is_in_a_form_stream() {
    let mut doc = multi_stream_page(&["/Panel Do", "BT /F1 12 Tf 72 700 Td (Panel) Tj 0 -18 Td (Outside) Tj ET"]);
    panel_form(&mut doc, "20 340 100 12.5 re f", [2, 0, 0, 2, 20, 10]);

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Panel", "Outside"]);
}

#[test]
fn separates_rows_when_distinct_panels_are_in_form_streams() {
    let mut doc = multi_stream_page(&["/Panel Do q 1 0 0 1 0 -18 cm /Panel Do Q"]);
    panel_form(&mut doc, "60 690 200 17 re f BT /F1 12 Tf 72 700 Td (Row) Tj ET", [1, 0, 0, 1, 0, 0]);

    let blocks = text::reading_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Row", "Row"]);
}

#[test]
fn joins_rows_when_page_panel_contains_form_text() {
    let mut doc = multi_stream_page(&["60 650 200 65 re f BT /F1 12 Tf 72 700 Td (First) Tj ET", "/Panel Do"]);
    panel_form(&mut doc, "BT /F1 12 Tf 72 682 Td (Second) Tj ET", [1, 0, 0, 1, 0, 0]);

    let blocks = text::reading_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), ["First\nSecond"]);
}

#[test]
fn separates_rows_when_size_change_is_large() {
    let doc = page("BT /F1 24 Tf 72 700 Td (Heading) Tj /F1 10 Tf 0 -24 Td (Body) Tj ET", "Helvetica");

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Heading", "Body"]);
}

#[test]
fn separates_equal_size_rows_when_families_differ() {
    let doc = page("BT /F1 12 Tf 72 700 Td (Heading) Tj /F2 12 Tf 0 -16 Td (Body) Tj ET", "Courier");

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Heading", "Body"]);
}

#[test]
fn separates_equal_style_rows_when_crossing_a_filled_container() {
    let doc = page("q 0.9 g 60 690 200 25 re f Q BT /F1 12 Tf 72 700 Td (Panel) Tj 0 -18 Td (Outside) Tj ET", "Helvetica");

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Panel", "Outside"]);
}

#[test]
fn separates_rows_when_containers_are_adjacent() {
    let doc = page("q 60 690 200 25 re f 60 670 200 20 re f Q BT /F1 12 Tf 72 700 Td (Upper) Tj 0 -18 Td (Lower) Tj ET", "Helvetica");

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.len(), 2);
}

#[test]
fn joins_multiline_when_inside_the_same_filled_container() {
    let doc = page("q 0.9 g 60 650 200 65 re f Q BT /F1 12 Tf 72 700 Td (First) Tj 0 -18 Td (Second) Tj 0 -18 Td (Third) Tj ET", "Helvetica");

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), ["First\nSecond\nThird"]);
}

#[test]
fn joins_rows_when_a_fill_is_painted_over_one_of_them() {
    // A box painted after the text covers it (a redaction); it is not a panel behind the text.
    let doc = page("BT /F1 12 Tf 72 700 Td (First) Tj 0 -18 Td (Second) Tj ET 0 g 70 696 60 20 re f", "Helvetica");

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), ["First\nSecond"]);
}

#[test]
fn joins_rows_when_their_panel_is_repainted_behind_each_row() {
    let doc = page(
        "0.9 g 60 650 200 65 re f BT /F1 12 Tf 0 g 72 700 Td (First) Tj ET 0.9 g 60 650 200 65 re f BT /F1 12 Tf 0 g 72 682 Td (Second) Tj ET",
        "Helvetica",
    );

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), ["First\nSecond"]);
}

#[test]
fn joins_rows_when_an_edit_wraps_a_fallback_word_onto_its_own_row() {
    // The bundled Inter face draws the Cyrillic Helvetica lacks; wrapped alone onto a row, the
    // word is still part of the paragraph that was edited.
    let mut doc = page(
        "BT /F1 12 Tf 14.4 TL 72 700 Td (The quick brown fox jumps over the lazy dog) Tj T* (and keeps running through the long field.) Tj ET",
        "Helvetica",
    );
    let edited = "The quick brown fox jumps over the lazy dog \u{049b}\u{0438}\u{0437}\u{0438}\u{043b}\nand keeps running through the long field.";
    text::rewrite_block(&mut doc, 0, 0, Some(edited), &text::BlockStyle::default()).unwrap();

    let blocks = text::text_blocks(&reopen(&doc), 0).unwrap();

    assert_eq!(blocks.len(), 1, "{:?}", blocks.iter().map(|b| &b.editor_text).collect::<Vec<_>>());
    assert!(blocks[0].rows.len() > 2, "the word wraps onto a row of its own: {:?}", blocks[0].editor_text);
}

#[test]
fn joins_plain_multiline_when_no_container_exists() {
    let doc = page("BT /F1 12 Tf 72 700 Td (First) Tj 0 -18 Td (Second) Tj ET", "Helvetica");

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), ["First\nSecond"]);
}

#[test]
fn joins_inline_styles_when_family_and_size_change() {
    let doc = page("BT /F1 12 Tf 72 700 Td (Plain ) Tj /F2 20 Tf (mixed) Tj ET", "Courier-Bold");

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), ["Plain mixed"]);
}

#[test]
fn joins_rows_when_subset_and_weight_names_differ() {
    let mut doc = page("BT /F1 12 Tf 72 700 Td (First) Tj /F2 12 Tf 0 -18 Td (Second) Tj ET", "GHIJKL+Helvetica-Bold");
    doc.update_dict(pdfcraft_cos::ObjRef::new(5, 0), |font| font.set(b"BaseFont".to_vec(), Object::name("ABCDEF+Helvetica"))).unwrap();

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), ["First\nSecond"]);
}

#[test]
fn joins_rows_when_stacked_weight_suffixes_differ() {
    for (regular, bold) in [("TimesNewRomanPSMT", "TimesNewRomanPS-BoldMT"), ("MinionPro-Regular", "MinionPro-BoldIt")] {
        let mut doc = page("BT /F1 12 Tf 72 700 Td (First) Tj /F2 12 Tf 0 -18 Td (Second) Tj ET", bold);
        doc.update_dict(pdfcraft_cos::ObjRef::new(5, 0), |font| font.set(b"BaseFont".to_vec(), Object::name(regular))).unwrap();

        let blocks = text::text_blocks(&doc, 0).unwrap();

        assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), ["First\nSecond"], "{regular} / {bold}");
    }
}

#[test]
fn joins_rows_when_a_highlight_hugs_one_word() {
    let doc = page("q 1 1 0 rg 98 697 36 12 re f Q BT /F1 12 Tf 72 700 Td (Plain ) Tj (word) Tj ( rest) Tj 0 -18 Td (Second row) Tj ET", "Helvetica");

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), ["Plain word rest\nSecond row"]);
}

#[test]
fn joins_rows_when_a_padded_highlight_surrounds_one_word() {
    // Highlighters pad the box past the glyphs; it is still a highlight, not a panel.
    for padded in ["98 695 36 16 re", "98 694 36 18 re", "96 693 40 20 re"] {
        let doc = page(
            &format!("q 1 1 0 rg {padded} f Q BT /F1 12 Tf 72 700 Td (Plain ) Tj (word) Tj ( rest) Tj 0 -18 Td (Second row) Tj ET"),
            "Helvetica",
        );

        let blocks = text::text_blocks(&doc, 0).unwrap();

        assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), ["Plain word rest\nSecond row"], "{padded}");
    }
}

#[test]
fn joins_rows_when_a_padded_highlight_sits_inside_a_one_run_line() {
    // One `Tj` draws the whole line, so the highlight's word is not a run of its own.
    let doc = page("q 1 1 0 rg 98 695 36 16 re f Q BT /F1 12 Tf 72 700 Td (Plain word rest) Tj 0 -18 Td (Second row) Tj ET", "Helvetica");

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), ["Plain word rest\nSecond row"]);
}

#[test]
fn joins_rows_when_only_right_edges_align() {
    let doc = page("BT /F1 12 Tf 72 700 Td (Long first row) Tj ET BT /F1 12 Tf 300 682 Td (Short) Tj ET", "Helvetica");
    let lines = text::text_lines(&doc, 0).unwrap();
    let x = lines[0].rect[2] - (lines[1].rect[2] - lines[1].rect[0]);
    let doc = page(&format!("BT /F1 12 Tf 72 700 Td (Long first row) Tj ET BT /F1 12 Tf {x} 682 Td (Short) Tj ET"), "Helvetica");

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), ["Long first row\nShort"]);
}

#[test]
fn keeps_outside_text_when_editing_a_container_paragraph() {
    let mut doc = page("q 0.9 g 60 690 200 25 re f Q BT /F1 12 Tf 72 700 Td (Panel) Tj 0 -18 Td (Outside) Tj ET", "Helvetica");
    let outside = text::text_lines(&doc, 0).unwrap()[1].clone();

    text::replace_block(&mut doc, 0, 0, "Edited").unwrap();

    let reopened = reopen(&doc);
    let lines = text::text_lines(&reopened, 0).unwrap();
    let kept = lines.iter().find(|line| line.text == "Outside").expect("outside paragraph survives");
    assert_eq!((kept.rect, kept.size, &kept.base_font), (outside.rect, outside.size, &outside.base_font));
}

#[test]
fn keeps_neighboring_panel_when_editing_an_isolated_panel() {
    let mut doc =
        multi_stream_page(&["60 690 200 25 re f BT /F1 12 Tf 72 700 Td (Upper) Tj ET", "60 670 200 20 re f BT /F1 12 Tf 72 682 Td (Lower) Tj ET"]);
    assert_eq!(text::text_blocks(&doc, 0).unwrap().len(), 2);
    let neighbor = text::text_lines(&doc, 0).unwrap()[1].clone();

    text::replace_block(&mut doc, 0, 0, "Edited").unwrap();

    let reopened = reopen(&doc);
    let blocks = text::text_blocks(&reopened, 0).unwrap();
    assert_eq!(blocks.iter().map(|block| block.text.as_str()).collect::<Vec<_>>(), ["Edited", "Lower"]);
    let lines = text::text_lines(&reopened, 0).unwrap();
    let kept = lines.iter().find(|line| line.text == "Lower").expect("neighboring panel survives");
    assert_eq!(
        (kept.rect, kept.baseline(), kept.size, &kept.base_font, kept.color),
        (neighbor.rect, neighbor.baseline(), neighbor.size, &neighbor.base_font, neighbor.color)
    );
}

#[test]
fn separates_rows_when_container_has_a_transformed_negative_rectangle() {
    let doc = page("q 2 0 0 2 20 10 cm 120 352.5 -100 -12.5 re B Q BT /F1 12 Tf 72 700 Td (Panel) Tj 0 -18 Td (Outside) Tj ET", "Helvetica");

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Panel", "Outside"]);
}

#[test]
fn joins_rows_when_rectangle_is_only_stroked_or_clipped() {
    for paint in ["S", "W n", "W* n"] {
        let doc = page(&format!("q 60 690 200 25 re {paint} Q BT /F1 12 Tf 72 700 Td (First) Tj 0 -18 Td (Second) Tj ET"), "Helvetica");

        let blocks = text::text_blocks(&doc, 0).unwrap();

        assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), ["First\nSecond"], "{paint}");
    }
}

#[test]
fn joins_multiline_with_inline_mixed_families() {
    let doc = page("BT /F1 12 Tf 72 700 Td (Ordinary text ) Tj /F2 12 Tf (code) Tj /F1 12 Tf 0 -18 Td (Following row) Tj ET", "Courier-Bold");

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), ["Ordinary text code\nFollowing row"]);
}

#[test]
fn separates_inline_labels_when_a_container_edge_is_between_them() {
    let doc = page("q 60 690 50 25 re f Q BT /F1 12 Tf 72 700 Td (Panel) Tj 1 0 0 1 112 700 Tm (Outside) Tj ET", "Helvetica");

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Panel", "Outside"]);
}

/// A heading over its body (#1756): a 16 pt heading, with its space after, over 11 pt rows at their
/// own leading, as a word processor writes them. Grouped into one paragraph, an edit of the heading
/// rewrote every body line under it.
#[test]
fn separates_a_heading_from_the_smaller_body_under_it() {
    let mut doc = text_page(
        "BT /F1 16 Tf 72 700 Td (Public notice) Tj /F1 11 Tf 0 -18 Td (Deadline: 4 March 2026) Tj \
         0 -13.4 Td (Fund A - small productions) Tj 0 -13.4 Td (Fund B - large productions) Tj ET",
    );

    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.first().map(|b| b.text.as_str()), Some("Public notice"));
    text::replace_block(&mut doc, 0, 0, "Public notice (edited)").unwrap();

    let after = text::text_lines(&reopen(&doc), 0).unwrap();
    for body in ["Deadline: 4 March 2026", "Fund A - small productions", "Fund B - large productions"] {
        assert!(after.iter().any(|l| l.text.contains(body)), "{body:?} survives an edit of the heading: {after:?}");
    }
}

/// The same heading over body rows whose first row has a small first-line indent (0.5 cm): the
/// indent is within what aligns the row with the heading, so it must not hide the body's leading.
#[test]
fn separates_a_heading_from_a_body_with_a_first_line_indent() {
    let doc = text_page(
        "BT /F1 16 Tf 72 700 Td (Public notice) Tj /F1 11 Tf 14.17 -18 Td (Deadline: 4 March 2026) Tj \
         -14.17 -13.4 Td (Fund A - small productions) Tj 0 -13.4 Td (Fund B - large productions) Tj ET",
    );

    let blocks = text::text_blocks(&doc, 0).unwrap();

    assert_eq!(blocks.first().map(|b| b.text.as_str()), Some("Public notice"));
}

/// Edits the only paragraph on the page and gives where each row's words start and end, before and after.
fn row_edges_around_edit(content: &str, from: &str, to: &str) -> [Vec<[f64; 2]>; 2] {
    let edges = |doc: &Document| -> Vec<[f64; 2]> {
        let (blocks, lines) = (text::text_blocks(doc, 0).unwrap(), text::text_lines(doc, 0).unwrap());
        assert_eq!(blocks.len(), 1, "{to:?}: still one paragraph: {:?}", blocks.iter().map(|b| &b.editor_text).collect::<Vec<_>>());
        let ink = |row: &Vec<usize>| {
            let words = row.iter().flat_map(|i| &lines[*i].ink);
            words.fold([f64::MAX, f64::MIN], |edge, ink| [edge[0].min(ink[0]), edge[1].max(ink[2])])
        };
        blocks[0].rows.iter().map(ink).collect()
    };
    let mut doc = page(content, "Helvetica");
    let before = edges(&doc);
    let draft = text::text_blocks(&doc, 0).unwrap()[0].editor_text.clone();
    assert!(draft.contains(from), "{draft:?}");
    text::rewrite_block(&mut doc, 0, 0, Some(&draft.replacen(from, to, 1)), &text::BlockStyle::default()).unwrap();
    [before, edges(&reopen(&doc))]
}

/// The first row starts where it did, the others where the second did, and none ends past the right edge.
fn assert_keeps_indent([before, after]: &[Vec<[f64; 2]>; 2], edit: &str) {
    let right = before.iter().map(|row| row[1]).fold(f64::MIN, f64::max);
    assert!((after[0][0] - before[0][0]).abs() < 0.5, "{edit:?}: {before:?} became {after:?}");
    assert!(after[1..].iter().all(|row| (row[0] - before[1][0]).abs() < 0.5), "{edit:?}: {before:?} became {after:?}");
    assert!(after.iter().all(|row| row[1] < right + 0.5), "{edit:?}: rows end past {right}: {after:?}");
}

/// A clause as a word processor justifies it (#7213): its label is a text object of its own, its rows hang beside it.
const CLAUSE: &str = "BT /F1 10 Tf 72 700 Td (A.) Tj ET \
    BT /F1 10 Tf 2.263 Tw 90 700 Td (Submit the product data of the manufacturer for each type of) Tj ET \
    BT /F1 10 Tf 0.541 Tw 90 688 Td (product shown in the drawings, with the standard details and the) Tj ET \
    BT /F1 10 Tf 1.836 Tw 90 676 Td (installation instructions that apply to the project, and keep one) Tj ET \
    BT /F1 10 Tf 0 Tw 90 664 Td (copy at the site.) Tj ET";

#[test]
fn a_row_added_to_a_hanging_paragraph_hangs_with_the_others() {
    for (from, to) in [
        ("manufacturer", "manufacturer and of the seller for it"),
        ("standard details", "standard and other details"),
        ("keep one", "keep one or two"),
        ("at the site.", "at the site, and send all of the others to the owner before the work starts."),
        ("details and", "details.\nAnd"),
    ] {
        let edges = row_edges_around_edit(CLAUSE, from, to);
        assert!(edges[1].len() > edges[0].len(), "{to:?} adds a row: {edges:?}");
        assert_keeps_indent(&edges, to);
    }
}

/// With a last row nearly as long as the others, the clause's rows share one centre, as centred rows do.
#[test]
fn a_hanging_paragraph_whose_last_row_is_full_is_not_centred() {
    let clause = CLAUSE.replace("copy at the site.", "copy at the site for as long as the work goes on, and then hand it in.");
    assert_keeps_indent(&row_edges_around_edit(&clause, "manufacturer", "manufacturer for it"), "a full last row");
}

#[test]
fn a_row_removed_from_a_hanging_paragraph_leaves_the_others_hanging() {
    let edges = row_edges_around_edit(CLAUSE, "product shown in the drawings, with the standard details and the\n", "");
    assert_eq!(edges[1].len() + 1, edges[0].len());
    assert_keeps_indent(&edges, "a row less");
}

/// Whichever character breaks the rows of the draft: all of them, or only the one typed.
#[test]
fn a_list_item_typed_below_a_hanging_paragraph_starts_under_its_label() {
    for (old, new) in [("\n", "\n"), ("\n", "\r"), ("\n", "\u{2028}"), ("\r\n", "\r\n"), ("\r", "\r")] {
        let mut doc = page(CLAUSE, "Helvetica");
        let draft = text::text_blocks(&doc, 0).unwrap()[0].editor_text.replace('\n', old) + new + "B. Then the next.";
        text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle::default()).unwrap();
        let blocks = text::text_blocks(&reopen(&doc), 0).unwrap();
        let item = blocks.iter().find(|block| block.text.starts_with("B.")).expect("an item of its own");
        assert!((item.rect[0] - blocks[0].rect[0]).abs() < 0.5, "{old:?}, {new:?}: {:?} and {:?}", blocks[0].rect, item.rect);
    }
}

/// Rows of one indent can start a little apart: each stays where it was when it or a row above it is edited.
#[test]
fn an_edited_row_starts_where_it_did() {
    let clause = CLAUSE.replace("90 676", "92 676");
    let row = |doc: &Document, start: &str| {
        let lines = text::text_lines(doc, 0).unwrap();
        lines.iter().find(|line| line.text.trim_start().starts_with(start)).map(|line| line.rect).expect(start)
    };
    for (from, to, rows_added) in [("instructions", "details", 0.0), ("manufacturer", "manufacturer and of the seller for it", 1.0)] {
        for line_break in ["\n", "\r\n", "\r"] {
            let mut doc = page(&clause, "Helvetica");
            let (before, draft) = (row(&doc, "installation"), text::text_blocks(&doc, 0).unwrap()[0].editor_text.replacen(from, to, 1));
            text::rewrite_block(&mut doc, 0, 0, Some(&draft.replace('\n', line_break)), &text::BlockStyle::default()).unwrap();
            let after = row(&reopen(&doc), "installation");
            let down = before[1] - after[1];
            assert!((after[0] - before[0]).abs() < 0.5, "{to:?}, {line_break:?}: {before:?} became {after:?}");
            assert!((down - 12.0 * rows_added).abs() < 0.5, "{to:?}, {line_break:?}: {before:?} became {after:?}");
        }
    }
}

/// A draft pasted from another system breaks its rows with other characters: it is drawn as with newlines.
#[test]
fn rows_are_placed_alike_whichever_character_breaks_them() {
    let plain = "BT /F1 10 Tf 72 700 Td (One row of the text) Tj 0 -12 Td (two of the text) Tj 0 -16 Td (three of it) Tj 0 -12 Td (and four) Tj ET";
    for source in [CLAUSE, plain] {
        for (from, to) in [("the", "any"), ("the", "the\n"), ("\n", " "), ("\n", "\nA row more\n")] {
            let drawn = |line_break: &str| {
                let mut doc = page(source, "Helvetica");
                let draft = text::text_blocks(&doc, 0).unwrap()[0].editor_text.replacen(from, to, 1);
                text::rewrite_block(&mut doc, 0, 0, Some(&draft.replace('\n', line_break)), &text::BlockStyle::default()).unwrap();
                text::text_lines(&reopen(&doc), 0).unwrap().into_iter().map(|line| (line.text, line.rect[0], line.rect[1])).collect::<Vec<_>>()
            };
            let newlines = drawn("\n");
            assert!(newlines.len() > 2, "{newlines:?}");
            for line_break in ["\r\n", "\r", "\u{2028}"] {
                assert_eq!(drawn(line_break), newlines, "{from:?} to {to:?} with {line_break:?}");
            }
        }
    }
}

#[test]
fn a_first_line_indent_stays_on_the_first_row_alone() {
    let source = "BT /F1 10 Tf 90 700 Td (The first row starts further right than the ones) Tj \
        -18 -12 Td (after it, which start at the left margin of the page, and) Tj 0 -12 Td (the last one is short.) Tj ET";
    for (from, to) in
        [("starts", "of it starts a good deal"), ("left margin", "left margin or edge"), ("last one is short", "last one is also short")]
    {
        assert_keeps_indent(&row_edges_around_edit(source, from, to), to);
    }
}

/// Two rows that end together can be right-aligned, but not when the second hangs beside a list marker.
#[test]
fn a_two_row_list_item_keeps_its_indent() {
    let item = "BT /F1 10 Tf 72 700 Td (1.) Tj ET BT /F1 10 Tf 90 700 Td (Submit the product data of a) Tj ET \
        BT /F1 10 Tf 2.03 Tw 90 688 Td (manufacturer for each type) Tj ET";
    let edges = row_edges_around_edit(item, "each", "each other");
    assert!((edges[0][0][1] - edges[0][1][1]).abs() < 2.5, "the source rows end together: {edges:?}");
    assert_keeps_indent(&edges, "two rows");
}

/// A typed item starts under the label, so it has the paragraph's whole width; the row it wraps onto has less.
#[test]
fn a_typed_list_item_is_wrapped_where_it_is_drawn() {
    let rows_with = |item: &str| {
        let mut doc = page(CLAUSE, "Helvetica");
        let draft = format!("{}\n{item}", text::text_blocks(&doc, 0).unwrap()[0].editor_text);
        text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle::default()).unwrap();
        let doc = reopen(&doc);
        let (blocks, lines) = (text::text_blocks(&doc, 0).unwrap(), text::text_lines(&doc, 0).unwrap());
        let block = blocks.iter().find(|block| block.text.starts_with("B.")).expect("an item of its own");
        block.rows.iter().map(|row| row.iter().map(|i| lines[*i].rect).reduce(|a, b| [a[0], a[1], b[2], a[3]]).unwrap()).collect::<Vec<_>>()
    };
    let doc = page(CLAUSE, "Helvetica");
    let (clause, lines) = (text::text_blocks(&doc, 0).unwrap().remove(0), text::text_lines(&doc, 0).unwrap());
    let hang = lines[clause.rows[1][0]].rect[0];
    // The longest item on one row: it needs more room than a row that hangs has.
    let words = "B. Then submit the drawings of the same type to the owner of the site before any of the work can start there";
    let fits = words.match_indices(' ').rev().map(|(end, _)| rows_with(&words[..end])).find(|rows| rows.len() == 1);
    let widest = fits.expect("a short item is one row")[0];
    assert!(widest[2] - widest[0] > clause.rect[2] - hang && widest[2] < clause.rect[2] + 1.0, "{widest:?} in {:?}, hanging at {hang}", clause.rect);
    let wrapped = rows_with(words);
    assert!(wrapped.len() > 1 && wrapped.iter().all(|row| row[2] < clause.rect[2] + 1.0), "{wrapped:?}");
}

/// The same paragraph, upright and turned with its page, wraps into the same rows in a chosen document font.
#[test]
fn a_document_font_wraps_a_turned_paragraph_as_an_upright_one() {
    let inter = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
    let right_aligned = [("72 700", "A paragraph with one right edge, and words"), ("173.2 688", "enough for two rows.")];
    let hanging = [("72 700", "- A paragraph with words enough to fill a"), ("80 688", "row, and a second that is short")];
    for rows in [right_aligned, hanging] {
        let wrapped = |rotation: i64| {
            let shown: String = rows.iter().map(|(at, text)| format!("BT /F1 10 Tf {at} Td ({text}) Tj ET ")).collect();
            let turn = ["1 0 0 1 0 0", "0 1 -1 0 700 0", "-1 0 0 -1 600 800", "0 -1 1 0 0 700"][rotation as usize / 90];
            let mut doc = page(&format!("q {turn} cm {shown} Q"), "Helvetica");
            let first = pdfcraft_model::pages(&doc).remove(0);
            doc.update_dict(first.obj, |p| p.set(b"Rotate".to_vec(), Object::Int(rotation))).unwrap();
            let style = text::BlockStyle { resource: Some(text::register_text_font(&mut doc, 0, inter).unwrap()), ..Default::default() };
            let draft = text::text_blocks(&doc, 0).unwrap()[0].editor_text.replacen("words", "a good many more words than there were", 1);
            text::rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
            text::text_lines(&reopen(&doc), 0).unwrap().iter().map(|line| line.text.trim().to_owned()).collect::<Vec<_>>()
        };
        let upright = wrapped(0);
        assert!(upright.len() > 2, "{upright:?}");
        for rotation in [90, 180, 270] {
            assert_eq!(wrapped(rotation), upright, "turned by {rotation}");
        }
    }
}

/// Rows with one left edge, and two right-aligned rows, wrap at the paragraph's whole width and from its left edge.
#[test]
fn a_paragraph_without_an_indent_wraps_at_its_whole_width() {
    let flush = "BT /F1 10 Tf 72 700 Td (A paragraph with one left edge, and words enough) Tj 0 -12 Td (to fill two of its rows.) Tj ET";
    // A row can end in a space, which takes no part in the right edge.
    let right_aligned = "BT /F1 10 Tf 72 700 Td (A paragraph with one right edge, and words ) Tj 101.2 -12 Td (enough for two rows.) Tj ET";
    let added = "with a good many more words in it than there were, enough to fill the row after it as well, and";
    for source in [flush, right_aligned] {
        let mut doc = page(source, "Helvetica");
        let before = text::text_lines(&doc, 0).unwrap();
        let draft = text::text_blocks(&doc, 0).unwrap()[0].editor_text.replacen("with", added, 1);
        text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle::default()).unwrap();
        let after = text::text_lines(&reopen(&doc), 0).unwrap();
        let (rects, was): (Vec<_>, _) = (after.iter().map(|line| line.rect).collect(), before[0].rect);
        assert!(rects.len() > before.len() + 1, "{rects:?}");
        assert!(rects[..2].iter().all(|row| row[2] - row[0] > (was[2] - was[0]) * 0.8), "rows as wide as before: {was:?} became {rects:?}");
        assert!((rects[rects.len() - 1][0] - was[0]).abs() < 0.5, "{was:?} became {rects:?}");
    }
}

/// The break an edit wrote before a row says nothing of other text, once a later edit has removed that row.
#[test]
fn a_removed_row_does_not_join_the_text_around_it() {
    // The removed row was above the next paragraph, or a row is drawn again in its place.
    let two_text_objects = "BT /F1 10 Tf 72 700 Td (Signed by the owner) Tj 0 -12 Td (of this site) Tj ET \
        BT /F1 10 Tf 200 676 Td (The date) Tj 0 -12 Td (and place) Tj ET";
    let one_text_object = "BT /F1 10 Tf 110 700 Td (Name of the owner) Tj 0 -12 Td (and of the site) Tj \
        -38 -16 Td (The date) Tj 0 -12 Td (and place) Tj 0 -12 Td (of the work) Tj ET";
    let cases = [
        (two_text_objects, vec![("owner\nof this site", "owner today"), ("owner\ntoday", "owner now")]),
        (one_text_object, vec![("and place", "or place"), ("\nor place\nof the work", ""), ("Name of the owner", "Owner")]),
    ];
    for (content, edits) in cases {
        let mut doc = page(content, "Helvetica");
        for (from, to) in edits {
            let blocks = text::text_blocks(&doc, 0).unwrap();
            let at = blocks.iter().position(|block| block.editor_text.contains(from)).expect(from);
            text::rewrite_block(&mut doc, 0, at, Some(&blocks[at].editor_text.replacen(from, to, 1)), &text::BlockStyle::default()).unwrap();
            doc = reopen(&doc);
            let blocks: Vec<_> = text::text_blocks(&doc, 0).unwrap().into_iter().map(|block| block.editor_text).collect();
            assert!(blocks.len() == 2 && blocks[1].starts_with("The date"), "{from:?} to {to:?}: {blocks:?}");
        }
    }
}
