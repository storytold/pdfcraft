use super::*;

/// A page of `n` one-word blocks, each in its own size and colour.
fn varied_page(n: usize) -> Page {
    let blocks = (0..n)
        .map(|i| Block {
            row_boxes: Vec::new(),
            row_words: Vec::new(),
            row_natural: Vec::new(),
            tag_level: None,
            cell: None,
            rows: Vec::new(),
            element: None,
            font: String::new(),
            text: "word".into(),
            rect: [72.0, i as f64, 100.0, i as f64 + 1.0],
            size: 4.0 + i as f64 * 0.5,
            bold: false,
            italic: false,
            color: [(i % 256) as f64 / 255.0, (i / 256 % 256) as f64 / 255.0, 0.5],
            rotation: 0.0,
            space_around: [false; 2],
        })
        .collect();
    Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks,
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    }
}

pub(crate) fn lookup_steps(f: impl FnOnce()) -> usize {
    LOOKUP_STEPS.with(|c| c.set(0));
    f();
    LOOKUP_STEPS.with(|c| c.get())
}

#[test]
fn many_distinct_sizes_are_counted_in_constant_steps_each() {
    let pages = [varied_page(3000)];
    let steps = lookup_steps(|| {
        body_size(&pages);
    });
    assert!(steps <= 2 * 3000, "{steps} steps");
}

/// The step counter measures page-item and body-size lookups in the mapping; the last colour's
/// slot checks the output. craft-rtf separately tests colour-table lookup complexity.
#[test]
fn many_distinct_colours_are_exported_with_bounded_page_mapping() {
    let pages = [varied_page(3000)];
    let mut out = String::new();
    let steps = lookup_steps(|| out = rtf(&pages));
    assert!(steps <= 4 * 3000, "{steps} steps");
    assert!(out.contains("\\cf3000 ") || out.contains("\\cf3000\\"), "the last colour has the last slot");
}

/// A table's cells measure their pitch over the blocks in their own row's band: a table of one
/// block per cell costs a row's worth of blocks per cell, not the page's.
#[test]
fn cell_pitches_look_only_at_their_rows_blocks() {
    let (rows, cols) = (100usize, 60usize);
    let mut blocks = Vec::new();
    let mut grid = Vec::new();
    for r in 0..rows {
        let y = 10.0 + r as f64 * 7.0;
        let mut row = Vec::new();
        for c in 0..cols {
            let x = 5.0 + c as f64 * 10.0;
            blocks.push(block("7", x, y, x + 5.0, y + 5.0));
            row.push(layout::Cell { text: "7".into(), size: 12.0, span: 1, rect: [x, y, x + 5.0, y + 5.0], ..layout::Cell::default() });
        }
        grid.push(row);
    }
    let mut tables = vec![layout::Table { rect: [0.0, 0.0, 612.0, 792.0], cols: Vec::new(), rows: grid, ruled: None }];
    let consumed = vec![true; blocks.len()];
    let steps = lookup_steps(|| layout::cell_pitches(&mut tables, &blocks, &consumed));
    assert!(steps <= rows * cols * cols, "{steps} steps");
}

/// Rows of text beside many blocks that can't be split into rows are each checked against them
/// in one search, not one look at each.
#[test]
fn stream_rows_check_the_blocks_they_cross_in_one_search() {
    let mut blocks = Vec::new();
    for r in 0..1000 {
        let y = 10.0 + r as f64 * 14.0;
        blocks.push(block("Item", 72.0, y, 100.0, y + 10.0));
        blocks.push(block("12.00", 300.0, y, 330.0, y + 10.0));
    }
    // Rotated notes, all below the rows.
    blocks.extend((0..3000).map(|_| Block { rotation: 90.0, ..block("Note", 560.0, -400.0, 570.0, -300.0) }));
    let steps = lookup_steps(|| {
        crate::stream::tables(&blocks, &[]);
    });
    assert!(steps <= 20_000, "{steps} steps");
    // A note beside every row still breaks them.
    blocks.push(Block { rotation: 90.0, ..block("Margin", 560.0, 0.0, 570.0, 20_000.0) });
    assert!(crate::stream::tables(&blocks, &[]).0.is_empty());
}

/// A ruled grid's cells each look at the blocks of their own band, not at every block of the page.
#[test]
fn a_ruled_grids_cells_look_only_at_their_bands_blocks() {
    let (rows, cols) = (400usize, 2usize);
    let mut rules = Vec::new();
    let mut blocks = Vec::new();
    for r in 0..=rows {
        let y = 10.0 + r as f64 * 10.0;
        rules.push([20.0, y, 300.0, y]);
    }
    for c in 0..=cols {
        let x = 20.0 + c as f64 * 140.0;
        rules.push([x, 10.0, x, 10.0 + rows as f64 * 10.0]);
    }
    for r in 0..rows {
        let y = 12.0 + r as f64 * 10.0;
        blocks.push(block("A", 30.0, y, 60.0, y + 6.0));
        blocks.push(block("B", 170.0, y, 200.0, y + 6.0));
    }
    let mut found = Vec::new();
    let steps = lookup_steps(|| found = crate::lattice::tables(&blocks, &rules).0);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].rows.len(), rows);
    assert!(steps <= rows * cols * 4, "{steps} steps");
}

/// The breaks of a block of many rows read where its rows start and end once, not once a break.
#[test]
fn a_blocks_breaks_read_its_rows_once() {
    let n = 2000usize;
    let row = |k: usize| [72.0, 700.0 - 12.0 * k as f64, 300.0, 710.0 - 12.0 * k as f64];
    let rows: Vec<crate::Row> = (0..n)
        .map(|k| crate::Row {
            text: "word word".into(),
            wrap: k.checked_sub(1).map(|j| crate::Wrap { before: row(j), next_word: [72.0, row(k)[1], 100.0, row(k)[3]], marked: None, gap: 1 }),
        })
        .collect();
    let b = Block { rows, ..block("word", 72.0, row(n - 1)[1], 300.0, 710.0) };
    let mut p = Page { width: 612.0, height: 792.0, blocks: vec![b], ..Page::default() };
    let steps = lookup_steps(|| crate::settle_breaks(&mut p));
    assert!(steps <= 8 * n, "{steps} steps");
}

/// A bullet's text is the block whose first row starts after it, even when a later row of that
/// block starts left of the bullet.
#[test]
fn a_bullets_text_is_found_by_its_first_row() {
    let bullet = Block { size: 10.0, ..block("•", 70.0, 700.0, 77.0, 710.0) };
    let text = Block {
        size: 10.0,
        row_boxes: vec![[86.0, 700.0, 300.0, 710.0], [65.0, 688.0, 300.0, 698.0]],
        ..block("First row of the item and its second row", 65.0, 688.0, 300.0, 710.0)
    };
    assert_eq!(crate::flow::bullet_items(&[bullet, text]), [(0, 1)]);
}

/// Rows numbered "1.", "2.", "3." with their text a table's column away are a table's rows: the
/// number is a cell, not a list's label joined to the text.
#[test]
fn numbered_rows_across_a_wide_gap_are_a_table() {
    let mut blocks = Vec::new();
    for (k, (n, t)) in [("1.", "Open"), ("2.", "Closed"), ("3.", "Pending")].into_iter().enumerate() {
        let y = 700.0 - 14.0 * k as f64;
        blocks.push(Block { size: 10.0, ..block(n, 72.0, y, 82.0, y + 10.0) });
        blocks.push(Block { size: 10.0, ..block(t, 220.0, y, 260.0, y + 10.0) });
    }
    let (found, _) = crate::stream::tables(&blocks, &[]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].rows.len(), 3);
}

/// The RTF's body text names no font, so it is set in the default font (`\deff`, RTF 1.9.1):
/// that is the Word export's body face, the font its `w:docDefaults` give the text.
#[test]
fn rtf_body_text_is_set_in_the_word_exports_body_face() {
    let pages = [page()];
    let styles = part(&docx(&pages, "Body"), "word/styles.xml");
    let defaults = styles.split("<w:docDefaults>").nth(1).and_then(|d| d.split("</w:docDefaults>").next()).unwrap_or_default();
    let word = defaults.split("w:ascii=\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or_default();
    assert!(!word.is_empty(), "{styles}");
    let out = rtf(&pages);
    let (head, table) = out.split_once(r"{\fonttbl").unwrap_or_default();
    let deff: String = head.split(r"\deff").nth(1).map(|d| d.chars().take_while(char::is_ascii_digit).collect()).unwrap_or_default();
    let named = table.split(&format!(r"{{\f{deff}\")).nth(1).and_then(|e| e.split_once(' ')).and_then(|(_, n)| n.split(';').next());
    assert_eq!(named, Some(word), r"\deff{deff}: {out}");
    // The body text names no font of its own.
    let at = out.find("Body text after the picture").expect("the body text is in the RTF");
    let para = out.get(..at).and_then(|p| p.rsplit(r"\pard").next()).unwrap_or_default();
    assert!(!para.split(r"\f").skip(1).any(|c| c.starts_with(|c: char| c.is_ascii_digit())), "{para}");
}

fn page() -> Page {
    let b = |t: &str, y: f64, size: f64, bold: bool| Block {
        row_boxes: Vec::new(),
        row_words: Vec::new(),
        row_natural: Vec::new(),
        tag_level: None,
        cell: None,
        rows: Vec::new(),
        element: None,
        font: String::new(),
        text: t.into(),
        rect: [72.0, y, 500.0, y + size],
        size,
        bold,
        italic: false,
        color: [0.0; 3],
        rotation: 0.0,
        space_around: [false; 2],
    };
    Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks: vec![
            b("Body text after the picture, which is long enough to be the main text size of the page.", 400.0, 11.0, false),
            b("Annual Report", 700.0, 24.0, true),
            b("Overview", 650.0, 14.0, true),
            b("Some <body> text & more of it so that eleven points is the body size here.", 620.0, 11.0, false),
        ],
        images: vec![Image {
            ext: "png",
            bytes: b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x03".as_slice().into(),
            rect: [72.0, 450.0, 272.0, 600.0],
            size: [200.0, 150.0],
            rotation: 0.0,
        }],
        background: None,
        rules: Vec::new(),
    }
}

#[test]
fn html_has_headings_paragraphs_and_images_in_order() {
    let h = html(&[page(), page()], "Report");
    let order: Vec<usize> = ["<h1>Annual Report</h1>", "<h2>Overview</h2>", "<p>Some &lt;body&gt; text &amp;", "<img", "<p>Body text after"]
        .iter()
        .map(|x| h.find(x).unwrap_or_else(|| panic!("{x} missing in {h}")))
        .collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
    assert_eq!(h.matches("<hr>").count(), 1);
    assert_eq!(base64(b"Man"), "TWFu");
    assert_eq!(base64(b"Ma"), "TWE=");
}

#[test]
fn simple_html_has_no_css_or_layout_elements() {
    let mut p = page();
    let mut unicode = block("naïve 日本語.", 72.0, 300.0, 300.0, 311.0);
    unicode.bold = true;
    unicode.italic = true;
    p.blocks.push(unicode);
    let source = html_simple(&[p, table_page()], "Simple export");
    for banned in ["<style", "style=", "<div", "<span"] {
        assert!(!source.contains(banned), "{banned} in {source}");
    }
    for wanted in ["<h1", "<p>", "<strong>", "<em>", "<table", "naïve 日本語."] {
        assert!(source.contains(wanted), "no {wanted} in {source}");
    }
    // The rich export of the same pages keeps its stylesheet: only simple mode drops it.
    assert!(html(&[page()], "Rich").contains("<style"));
}

#[test]
fn docx_is_a_word_package() {
    let d = docx(&[page()], "Report");
    assert!(d.starts_with(b"PK"));
    let names: Vec<&str> =
        ["[Content_Types].xml", "word/document.xml", "word/styles.xml", "word/_rels/document.xml.rels", "word/media/image1.png", "_rels/.rels"]
            .to_vec();
    for n in names {
        assert!(d.windows(n.len()).any(|w| w == n.as_bytes()), "{n}");
    }
}

#[test]
fn word_does_not_invent_borders_for_aligned_invoice_fields() {
    let tables = docx_tables(&docx(&[table_page()], "Invoice"));
    assert_eq!(tables.len(), 1);
    let single = |b: &Option<craft_wordmodel::props::Border>| b.is_some_and(|b| b.style == craft_wordmodel::props::BorderStyle::Single);
    let cells = tables[0].rows.iter().flat_map(|r| &r.cells).filter_map(|c| c.props.borders);
    let table = tables[0].props.borders.into_iter();
    for b in table.chain(cells) {
        assert!(![b.top, b.left, b.bottom, b.right, b.between, b.inside_v].iter().any(single), "text alignment is not evidence of a border: {b:?}");
    }
}

#[test]
fn word_table_cell_widths_follow_the_columns_they_span() {
    let cell = |text: &str, span| Cell {
        rect: [0.0; 4],
        text: text.into(),
        size: 11.0,
        bold: false,
        italic: false,
        color: [0.0; 3],
        span,
        ..Cell::default()
    };
    let table = Table {
        rect: [0.0, 0.0, 300.0, 100.0],
        cols: vec![0.0, 50.0, 150.0],
        rows: vec![
            vec![cell("First", 1), cell("Second", 1), cell("Third", 1)],
            vec![cell("First", 1), cell("Last two", 2)],
            vec![cell("First two", 2), cell("Third", 1)],
            vec![cell("All", 3)],
            vec![cell("First", 1)],
        ],
        ruled: None,
    };
    let t = crate::as_word::table(&table);
    assert_eq!(t.grid, [50.0, 100.0, 150.0]);
    let widths: Vec<Vec<f32>> = t.rows.iter().map(|r| r.cells.iter().map(|c| c.props.width.unwrap_or(0.0)).collect()).collect();
    // A short row is padded to the grid with cells as wide as the columns they fill.
    assert_eq!(widths, vec![vec![50.0, 100.0, 150.0], vec![50.0, 250.0], vec![150.0, 150.0], vec![300.0], vec![50.0, 100.0, 150.0]]);
}

/// The tables a Word document holds, read back through craft-docx.
fn docx_tables(d: &[u8]) -> Vec<craft_wordmodel::Table> {
    craft_docx::read(d)
        .unwrap()
        .body
        .iter()
        .filter_map(|b| if let craft_wordmodel::Block::Table(t) = &**b { Some(t.clone()) } else { None })
        .collect()
}

/// The paragraphs of a document's body (not inside tables).
fn body_paragraphs(doc: &craft_wordmodel::Document) -> Vec<&craft_wordmodel::Paragraph> {
    doc.body.iter().filter_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p) } else { None }).collect()
}

/// The objects in the body's paragraphs, in order.
fn body_objects(doc: &craft_wordmodel::Document) -> Vec<&craft_wordmodel::InlineObject> {
    body_paragraphs(doc).into_iter().flat_map(|p| &p.objects).collect()
}

/// A shape's text, from the story it holds.
fn shape_text(doc: &craft_wordmodel::Document, o: &craft_wordmodel::InlineObject) -> String {
    let craft_wordmodel::InlineObject::Shape { story: Some(id), .. } = o else { return String::new() };
    doc.parts
        .get(id)
        .map(|part| part.blocks.iter().filter_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p.plain_text()) } else { None }).collect())
        .unwrap_or_default()
}

/// A floating object's placement.
fn float_of(o: &craft_wordmodel::InlineObject) -> Option<&craft_wordmodel::para::Float> {
    match o {
        craft_wordmodel::InlineObject::Shape { float, .. } | craft_wordmodel::InlineObject::Image { float, .. } => Some(float),
        _ => None,
    }
}

#[test]
fn word_keeps_a_page_with_a_clear_image_and_big_title_in_flow() {
    // page() has a picture between paragraphs and a 24 pt title over 11 pt body text, but
    // nothing overlaps: it must stay flowing paragraphs with the image inline.
    let doc = craft_docx::read(&docx(&[page()], "Report")).unwrap();
    let objects = body_objects(&doc);
    assert!(objects.iter().all(|o| !matches!(o, craft_wordmodel::InlineObject::Shape { .. })), "nothing overlaps, so nothing floats: {objects:?}");
    assert!(
        objects.iter().any(|o| matches!(o, craft_wordmodel::InlineObject::Image { float, .. } if float.wrap == craft_wordmodel::para::Wrap::Inline)),
        "the picture stays inline: {objects:?}"
    );
    let paras = body_paragraphs(&doc);
    let title = paras.iter().position(|p| p.plain_text() == "Annual Report");
    let body = paras.iter().position(|p| p.plain_text().starts_with("Body text after the picture"));
    assert_eq!(title.and_then(|i| paras[i].props.style.as_deref()), Some("Heading1"), "the title stays a heading");
    assert!(title.is_some() && body.is_some() && title < body, "reading order kept");
    // The same page with the picture moved over the body text floats.
    let mut over = page();
    over.images[0].rect = [72.0, 380.0, 272.0, 530.0];
    let doc = craft_docx::read(&docx(&[over], "Report")).unwrap();
    assert!(body_objects(&doc).iter().any(|o| matches!(o, craft_wordmodel::InlineObject::Shape { .. })), "an image over text floats the page");
}

#[test]
fn word_overlap_does_not_consume_invoice_body_space() {
    let mut p = table_page();
    p.blocks.push(Block {
        row_boxes: Vec::new(),
        row_words: Vec::new(),
        row_natural: Vec::new(),
        tag_level: None,
        cell: None,
        rows: Vec::new(),
        element: None,
        font: String::new(),
        text: "DRAFT".into(),
        rect: [100.0, 200.0, 500.0, 700.0],
        size: 100.0,
        bold: false,
        italic: false,
        color: [0.8; 3],
        rotation: 0.0,
        space_around: [false; 2],
    });
    p.images = page().images;
    let d = docx(&[p], "Invoice");
    let doc = craft_docx::read(&d).unwrap();
    use craft_wordmodel::para::{Anchor, Wrap};
    assert!(doc.body.iter().all(|b| !matches!(&**b, craft_wordmodel::Block::Table(_))), "the source text boxes keep their positions");
    let objects = body_objects(&doc);
    let shape = |text: &str| objects.iter().copied().find(|o| shape_text(&doc, o) == text);
    let draft = shape("DRAFT").and_then(float_of).expect("the watermark is a text box");
    assert_eq!(objects.iter().filter(|o| shape_text(&doc, o) == "DRAFT").count(), 1);
    let meter = shape("Meter").and_then(float_of).expect("Meter is a text box");
    assert_eq!((meter.h_rel, meter.v_rel), (Anchor::Page, Anchor::Page));
    assert_eq!((meter.x, meter.y), (72.0, 160.0), "the Meter field keeps its source position");
    assert_eq!(meter.wrap, Wrap::InFrontOfText);
    assert!(!body_paragraphs(&doc).iter().any(|p| p.text.contains(craft_wordmodel::para::PAGE_BREAK)), "no page breaks");
    // The watermark is behind everything, and the picture, behind the text too, is drawn over it.
    let picture = objects.iter().copied().find(|o| matches!(o, craft_wordmodel::InlineObject::Image { .. })).and_then(float_of).expect("the picture");
    assert_eq!((draft.wrap, picture.wrap), (Wrap::BehindText, Wrap::BehindText), "images must not displace invoice text");
    assert!(draft.z < picture.z && picture.z < meter.z, "{} < {} < {}", draft.z, picture.z, meter.z);
}

/// A title set large on a coloured band is painted over the band: in Word it stays in front of
/// the band's box, or the band hides it. A large turned word set over the body text, on no box,
/// is a watermark and still goes behind the text. A large heading clear of the text is not one
/// either, so a picture behind the text does not cover it.
#[test]
fn word_keeps_a_title_on_its_band_and_a_watermark_behind_the_text() {
    let mut p = table_page();
    // A picture over the notes keeps the page positioned.
    p.images = page().images;
    let navy = [0.05, 0.1, 0.3];
    p.fills.push(Fill { rect: [0.0, 700.0, 612.0, 780.0], color: navy });
    let on_band = |t: &str, rect: [f64; 4], size: f64| Block { size, color: [1.0; 3], ..block(t, rect[0], rect[1], rect[2], rect[3]) };
    // The title's box reaches into the line under it, on the same band.
    p.blocks.push(on_band("Site Review", [72.0, 720.0, 540.0, 770.0], 40.0));
    p.blocks.push(on_band("Prepared for the board", [72.0, 706.0, 300.0, 722.0], 11.0));
    p.blocks.push(Block { size: 60.0, color: [0.85; 3], rotation: 45.0, ..block("CONFIDENTIAL", 300.0, 500.0, 560.0, 680.0) });
    // On the picture, in the gap between the notes and the table.
    p.blocks.push(Block { size: 30.0, ..block("Findings", 80.0, 480.0, 260.0, 520.0) });
    let doc = craft_docx::read(&docx(&[p], "Review")).unwrap();
    use craft_wordmodel::para::Wrap;
    let objects = body_objects(&doc);
    let shape = |text: &str| objects.iter().copied().find(|o| shape_text(&doc, o) == text).and_then(float_of);
    let band = objects
        .iter()
        .copied()
        .find(|o| matches!(o, craft_wordmodel::InlineObject::Shape { fill: Some(craft_wordmodel::fill::Fill::Solid { color, .. }), .. } if *color == craft_wordmodel::Rgb(13, 26, 77)))
        .and_then(float_of)
        .expect("the band is drawn");
    let title = shape("Site Review").expect("the title is a text box");
    let meter = shape("Meter").expect("Meter is a text box");
    let mark = shape("CONFIDENTIAL").expect("the watermark is a text box");
    let heading = shape("Findings").expect("the heading is a text box");
    let picture = objects.iter().copied().find(|o| matches!(o, craft_wordmodel::InlineObject::Image { .. })).and_then(float_of).expect("the picture");
    let in_front = |a: &craft_wordmodel::para::Float, b: &craft_wordmodel::para::Float| {
        (a.wrap == b.wrap && a.z > b.z) || (a.wrap == Wrap::InFrontOfText && b.wrap == Wrap::BehindText)
    };
    assert!(in_front(title, band), "the title stays over its band: {title:?} {band:?}");
    assert!(in_front(meter, mark), "the watermark stays behind the text: {mark:?} {meter:?}");
    assert!(in_front(heading, picture), "the heading stays over the picture: {heading:?} {picture:?}");
    assert_eq!(mark.wrap, Wrap::BehindText);
}

#[test]
fn word_rotated_pages_keep_separate_page_sizes_and_unique_shapes() {
    let mut p = table_page();
    p.blocks[0].rotation = 45.0;
    let mut second = p.clone();
    second.width = 400.0;
    second.height = 500.0;
    let d = docx(&[p, second], "Two invoices");
    let doc = craft_docx::read(&d).unwrap();
    let meters: Vec<_> = body_objects(&doc).into_iter().filter(|o| shape_text(&doc, o) == "Meter").collect();
    assert_eq!(meters.len(), 2);
    assert!(meters.iter().all(|o| float_of(o).is_some_and(|f| (f.rot - 315.0).abs() < 0.01)), "PDF y-up becomes Word y-down");
    let sizes: Vec<(f32, f32)> = doc.sections().iter().map(|(_, s)| (s.page_w, s.page_h)).collect();
    assert_eq!(sizes, [(612.0, 792.0), (400.0, 500.0)]);
    // Every drawing has an id of its own.
    let xml = part(&d, "word/document.xml");
    let ids: Vec<&str> = xml.split("<wp:docPr id=\"").skip(1).filter_map(|s| s.split('"').next()).collect();
    let unique: std::collections::HashSet<&str> = ids.iter().copied().collect();
    assert!(!ids.is_empty() && unique.len() == ids.len(), "{ids:?}");
}

/// #2992: pages that share a background colour get it as the Word document's page colour
/// (with the setting that makes Word show it); differing or white backgrounds don't.
#[test]
fn docx_keeps_a_shared_page_background() {
    let teal = Page { background: Some([0.0, 0.5, 0.5]), ..page() };
    let zip = docx(&[teal.clone(), teal.clone()], "Teal");
    assert_eq!(craft_docx::read(&zip).unwrap().settings.page_color, Some(craft_wordmodel::Rgb(0, 128, 128)));
    // Word shows the colour only when the settings say so.
    assert!(part(&zip, "word/document.xml").contains("<w:background w:color=\"008080\""));
    assert!(part(&zip, "word/settings.xml").contains("<w:displayBackgroundShape/>"));
    let other = Page { background: Some([1.0, 0.0, 0.0]), ..page() };
    for (pages, why) in [
        (vec![teal.clone(), other], "different colours"),
        (vec![teal.clone(), page()], "a page without one"),
        (vec![Page { background: Some([1.0; 3]), ..page() }], "white"),
        (vec![page()], "none"),
    ] {
        let zip = docx(&pages, "Plain");
        assert_eq!(craft_docx::read(&zip).unwrap().settings.page_color, None, "{why}");
        assert!(!part(&zip, "word/document.xml").contains("<w:background"), "{why}");
    }
}

/// One part of a package written by [`Zip`], inflated.
pub(crate) fn part(zip: &[u8], name: &str) -> String {
    let at = |i: usize, n: usize| zip[i..i + n].iter().rev().fold(0usize, |v, b| v << 8 | *b as usize);
    let mut i = 0;
    while zip[i..].starts_with(b"PK\x03\x04") {
        let (size, name_len) = (at(i + 18, 4), at(i + 26, 2));
        let data = i + 30 + name_len;
        if &zip[i + 30..data] == name.as_bytes() {
            let mut s = String::new();
            std::io::Read::read_to_string(&mut flate2::read::DeflateDecoder::new(&zip[data..data + size]), &mut s).unwrap();
            return s;
        }
        i = data + size;
    }
    panic!("{name} missing")
}

/// The PDF's language (`/Lang`) is the default language of the Word document's text, in the
/// attribute Word keeps for its script, and the HTML page's. No language, or one that is not a
/// well formed tag, leaves both files as they were.
#[test]
fn word_and_html_take_the_documents_language() {
    let pages = [page()];
    // The document default languages Word reads back: (Latin, East Asian, right-to-left).
    let langs = |lang| {
        let c = craft_docx::read(&docx_with_language(&pages, "Report", lang)).unwrap().styles.default_chr.clone();
        (c.lang, c.lang_ea, c.lang_bidi)
    };
    let latin = |t: &str| (Some(t.to_string()), None, None);
    let east_asian = |t: &str| (None, Some(t.to_string()), None);
    let bidi = |t: &str| (None, None, Some(t.to_string()));
    assert_eq!(langs(Some("bg-BG")), latin("bg-BG"));
    assert_eq!(langs(Some(" en-GB ")), latin("en-GB"), "the tag is trimmed");
    assert_eq!(langs(Some("zh-Hant-TW")), east_asian("zh-Hant-TW"), "East Asian text");
    assert_eq!(langs(Some("ja")), east_asian("ja"), "East Asian text");
    assert_eq!(langs(Some("ar-EG")), bidi("ar-EG"), "right-to-left text");
    assert_eq!(langs(Some("HE")), bidi("HE"), "right-to-left text");
    // A script subtag decides over the language; private use names no script.
    assert_eq!(langs(Some("pa-Arab-PK")), bidi("pa-Arab-PK"), "Punjabi in Arabic script");
    assert_eq!(langs(Some("sr-Latn")), latin("sr-Latn"), "Serbian in Latin script");
    assert_eq!(langs(Some("zh-Latn")), latin("zh-Latn"), "Chinese in Latin script");
    assert_eq!(langs(Some("en-x-arab")), latin("en-x-arab"), "private use");
    assert_eq!(langs(Some("az-Latn-x-arab")), latin("az-Latn-x-arab"), "private use");
    assert!(html_with_language(&pages, "Report", Some("bg-BG")).starts_with("<!DOCTYPE html>\n<html lang=\"bg-BG\">\n"));
    // A tag longer than 35 characters is still a tag.
    let long = "en-US-u-ca-gregory-nu-latn-co-phonebk";
    assert_eq!(langs(Some(long)), latin(long), "{long}");
    assert!(html_with_language(&pages, "Report", Some(long)).contains(&format!("<html lang=\"{long}\">")), "{long}");
    let too_long = format!("en{}", "-abcdefgh".repeat(29));
    // Private use takes one-character subtags.
    assert!(html_with_language(&pages, "Report", Some("en-x-a-b")).contains("<html lang=\"en-x-a-b\">"));
    for lang in [
        None,
        Some(""),
        Some("  "),
        Some("bg_BG"),
        Some("b"),
        Some("bulg-BG"),
        Some("bg--BG"),
        Some("bg-"),
        Some("en-x"),
        Some("en-a"),
        Some("en-a-x-private"),
        Some("en-US-u-ca-x"),
        Some("en-US-abcdefghi"),
        Some(too_long.as_str()),
        Some("en-\"x\""),
        Some("1a-BG"),
        Some("\u{431}\u{433}-BG"),
    ] {
        assert_eq!(langs(lang), (None, None, None), "{lang:?}");
        assert_eq!(html_with_language(&pages, "Report", lang), html(&pages, "Report"), "{lang:?}");
        assert_eq!(html_simple_with_language(&pages, "Report", lang), html_simple(&pages, "Report"), "{lang:?}");
    }
    // The simple export leaves out styling, not the language.
    assert!(html_simple_with_language(&pages, "Report", Some("bg-BG")).starts_with("<!DOCTYPE html>\n<html lang=\"bg-BG\">\n"));
}

#[test]
fn word_opens_text_with_control_characters_and_long_pages() {
    // #72: text extracted without a usable /ToUnicode holds C0 controls, which XML forbids;
    // Word then refused the whole file. A till receipt is also taller than Word's 22 in.
    let mut p = page();
    p.height = 2400.0;
    p.blocks.push(Block {
        row_boxes: Vec::new(),
        row_words: Vec::new(),
        row_natural: Vec::new(),
        tag_level: None,
        cell: None,
        rows: Vec::new(),
        element: None,
        font: String::new(),
        text: "Total\u{0}\u{3}\u{c} 4.50\u{FFFF}\tGBP".into(),
        rect: [72.0, 100.0, 300.0, 110.0],
        size: f64::NAN,
        bold: false,
        italic: false,
        color: [0.0; 3],
        rotation: 0.0,
        space_around: [false; 2],
    });
    let d = docx(&[p.clone()], "Receipt\u{1}");
    let xml = part(&d, "word/document.xml");
    assert!(!xml.chars().any(|c| !allowed(c)));
    let doc = craft_docx::read(&d).unwrap();
    let total = body_paragraphs(&doc).into_iter().find(|p| p.plain_text().starts_with("Total")).expect("the receipt line");
    assert_eq!(total.plain_text(), "Total 4.50\tGBP");
    assert_eq!(total.runs.first().and_then(|r| r.props.size), Some(12.0), "a non-finite size falls back to 12 pt");
    assert_eq!(doc.last_section.page_h, 1584.0, "clamped to 22 in");
    assert!(rtf(&[p]).contains("Total 4.50\\tab GBP"));
    // A narrow page keeps room for text: margins shrink.
    let narrow = Page { width: 100.0, height: 200.0, ..page() };
    let s = craft_docx::read(&docx(&[narrow], "Narrow")).unwrap().last_section;
    assert_eq!([s.margin_top, s.margin_right, s.margin_bottom, s.margin_left], [25.0, 12.5, 25.0, 12.5]);
}

#[test]
fn text_colour_survives_every_format() {
    // #526: a dark green heading (0.05 0.23 0.18 rg) came out black in Word.
    let mut p = page();
    p.blocks[1].color = [0.05, 0.23, 0.18];
    p.blocks[3].color = [f64::NAN, 2.0, -1.0];
    let xml = part(&docx(&[p.clone()], "Colour"), "word/document.xml");
    assert!(xml.contains("<w:color w:val=\"0D3B2E\"/>"), "{xml}");
    assert!(xml.contains("<w:color w:val=\"00FF00\"/>"), "out-of-range values clamp: {xml}");
    // Black text keeps Word's default colour.
    assert_eq!(xml.matches("<w:color ").count(), 2, "{xml}");
    let h = html(&[p.clone()], "Colour");
    assert!(h.contains("<h1 style=\"color:#0D3B2E\">Annual Report</h1>"), "{h}");
    assert!(h.contains("<p style=\"color:#00FF00\">"), "{h}");
    let r = rtf(&[p.clone()]);
    assert!(r.contains("{\\colortbl;\\red13\\green59\\blue46;\\red0\\green255\\blue0;}"), "{r}");
    assert!(r.contains("\\cf1 Annual Report"), "{r}");
    let ppt = pptx(&[p], "Colour");
    let pxml = part(&ppt, "ppt/slides/slide1.xml");
    assert!(pxml.contains("<a:srgbClr val=\"0D3B2E\"/>"), "{pxml}");
    assert!(pxml.contains("<a:srgbClr val=\"00FF00\"/>"), "out-of-range values clamp: {pxml}");
    // A table cell keeps its colour too.
    let mut t = table_page();
    t.blocks[0].color = [1.0, 0.0, 0.0];
    let xml = part(&docx(&[t.clone()], "Grid"), "word/document.xml");
    assert!(xml.contains("<w:color w:val=\"FF0000\"/>"), "{xml}");
    assert!(html(&[t], "Grid").contains("style=\"color:#FF0000\""));
}

/// A run read back from RTF: its text, bold, italic and size in half points.
type RtfRun = (String, bool, bool, Option<u32>);

/// The paragraphs RTF holds, read back, as their runs.
fn rtf_paras(r: &str) -> Vec<Vec<RtfRun>> {
    let doc = craft_rtf::read(r.as_bytes()).unwrap();
    doc.blocks
        .iter()
        .filter_map(|b| if let craft_rtf::Block::Para(p) = b { Some(p) } else { None })
        .map(|p| p.runs.iter().map(|r| (r.text.clone(), r.fmt.bold, r.fmt.italic, r.fmt.half_points)).collect())
        .collect()
}

#[test]
fn rtf_escapes_and_sizes() {
    let mut p = page();
    p.blocks.push(Block {
        row_boxes: Vec::new(),
        row_words: Vec::new(),
        row_natural: Vec::new(),
        tag_level: None,
        cell: None,
        rows: Vec::new(),
        element: None,
        font: String::new(),
        text: "Café {x}".into(),
        rect: [72.0, 100.0, 200.0, 110.0],
        size: 10.0,
        bold: false,
        italic: true,
        color: [0.0; 3],
        rotation: 0.0,
        space_around: [false; 2],
    });
    let r = rtf(&[p]);
    assert!(r.starts_with("{\\rtf1") && r.trim_end().ends_with('}'));
    assert!(r.contains("Caf\\u233? \\{x\\}"), "escaped: {r}");
    let runs: Vec<_> = rtf_paras(&r).into_iter().flatten().collect();
    assert!(runs.contains(&("Annual Report".into(), true, false, Some(48))), "{runs:?}");
    assert!(runs.contains(&("Café {x}".into(), false, true, Some(20))), "{runs:?}");
}

/// The RTF read back into the word model: each section's page size (points) and the text of its
/// blocks, tables as `<table:first cell>`.
fn rtf_sections(r: &str) -> Vec<([f32; 2], Vec<String>)> {
    let doc = craft_rtf::doc::import(r.as_bytes()).unwrap();
    let mut out: Vec<([f32; 2], Vec<String>)> = Vec::new();
    let mut texts = Vec::new();
    for b in &doc.body {
        match &**b {
            craft_wordmodel::Block::Para(p) => {
                if !p.plain_text().is_empty() || !p.objects.is_empty() {
                    texts.push(if p.objects.is_empty() { p.plain_text() } else { "<picture>".into() });
                }
                if let Some(s) = &p.section {
                    out.push(([s.page_w, s.page_h], std::mem::take(&mut texts)));
                }
            }
            craft_wordmodel::Block::Table(t) => {
                let first = t
                    .rows
                    .first()
                    .and_then(|r| r.cells.first())
                    .map(|c| {
                        c.blocks
                            .iter()
                            .filter_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p.plain_text()) } else { None })
                            .collect::<String>()
                    })
                    .unwrap_or_default();
                texts.push(format!("<table:{}>", first.trim()));
            }
        }
    }
    out.push(([doc.last_section.page_w, doc.last_section.page_h], texts));
    out
}

/// Each page is a section of its own, so it starts a new page, and a table on a page is in that
/// page's section rather than after a break character in its first cell.
#[test]
fn rtf_pages_are_sections_and_tables_stay_on_theirs() {
    let r = rtf(&[page(), table_page(), page()]);
    let sections = rtf_sections(&r);
    assert_eq!(sections.len(), 3, "{sections:?}");
    assert!(sections[1].1.first().is_some_and(|t| t == "<table:Meter>"), "{sections:?}");
    assert!(!r.contains("\\page"), "sections break the pages: {r}");
}

/// Empty and image-only pages still occupy a page; each keeps its own size.
#[test]
fn rtf_keeps_pages_without_text() {
    let mut blank = page();
    blank.blocks.clear();
    blank.images.clear();
    blank.rules.clear();
    let mut image_only = page();
    image_only.blocks.clear();
    let mut small = blank.clone();
    small.width = 400.0;
    small.height = 500.0;
    for pages in [
        vec![blank.clone(), blank.clone(), page()],
        vec![page(), blank.clone(), blank.clone()],
        vec![page(), blank.clone(), blank.clone(), table_page()],
        vec![blank.clone(), blank.clone(), blank.clone()],
        vec![page(), image_only.clone(), image_only.clone(), page()],
        vec![page(), image_only],
        vec![page(), small, blank],
    ] {
        let r = rtf(&pages);
        let sizes: Vec<[f32; 2]> = rtf_sections(&r).iter().map(|s| s.0).collect();
        let want: Vec<[f32; 2]> = pages.iter().map(|p| [p.width as f32, p.height as f32]).collect();
        assert_eq!(sizes, want, "{r}");
    }
}

/// A 3-column table with a spanning header row and a hole in the last row.
pub(crate) fn table_page() -> Page {
    let cell = |t: &str, x: f64, y: f64, w: f64| Block {
        row_boxes: Vec::new(),
        row_words: Vec::new(),
        row_natural: Vec::new(),
        tag_level: None,
        cell: None,
        rows: Vec::new(),
        element: None,
        font: String::new(),
        text: t.into(),
        rect: [x, y, x + w, y + 12.0],
        size: 11.0,
        bold: false,
        italic: false,
        color: [0.0; 3],
        rotation: 0.0,
        space_around: [false; 2],
    };
    Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks: vec![
            cell("Meter", 72.0, 620.0, 120.0),
            cell("Unit", 232.0, 620.0, 80.0),
            cell("Reading", 392.0, 620.0, 100.0),
            cell("A1", 72.0, 590.0, 120.0),
            cell("kWh", 232.0, 590.0, 80.0),
            cell("37414.00", 392.0, 590.0, 100.0),
            cell("A2", 72.0, 560.0, 120.0),
            cell("kW", 232.0, 560.0, 80.0),
            // A2's row is missing its third cell (an empty cell in the grid).
            cell("Totals", 72.0, 530.0, 240.0),
            Block {
                row_boxes: Vec::new(),
                row_words: Vec::new(),
                row_natural: Vec::new(),
                tag_level: None,
                cell: None,
                rows: Vec::new(),
                element: None,
                font: String::new(),
                text: "Notes follow the table and are long enough to be the body text size of the page here.".into(),
                rect: [72.0, 460.0, 500.0, 471.0],
                size: 11.0,
                bold: false,
                italic: false,
                color: [0.0; 3],
                rotation: 0.0,
                space_around: [false; 2],
            },
        ],
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    }
}

/// The paragraph after a table stands as far below it as the PDF sets it. Its rows are measured
/// from the top of their text, 30 pt apart, the last as tall (its 12 pt of text and the 18 pt the
/// others leave below theirs), so the table ends at 512; the note's line (11 pt, ending at 471)
/// starts 41 pt under it. Without the space, Word sets the note, and everything under it on the
/// page, right under the table.
#[test]
fn a_paragraph_keeps_the_space_the_pdf_sets_under_a_table() {
    let p = table_page();
    let doc = craft_docx::read(&docx(std::slice::from_ref(&p), "Gap")).unwrap();
    let at = doc.body.iter().position(|b| matches!(&**b, craft_wordmodel::Block::Table(_))).unwrap();
    let craft_wordmodel::Block::Para(note) = &*doc.body[at + 1] else { panic!("a paragraph after the table") };
    assert!(note.plain_text().starts_with("Notes follow"), "{}", note.plain_text());
    // The space is measured to the top of the note's line, a line's pitch above its bottom.
    let before = note.props.space_before.unwrap_or_default();
    assert!((35.0..=41.0).contains(&before), "space before {before} pt");
}

/// A table stands as far below the paragraph before it as the PDF sets it: the paragraph's space
/// after (a table has none before) reaches from its last line to the table's top edge: its first
/// row's text's top, or the top of the fill that row is shaded with. Without it, Word sets the table, and everything under it
/// on the page, right under the paragraph.
#[test]
fn a_table_keeps_the_space_the_pdf_sets_above_it() {
    let mut p = table_page();
    // The first row's text tops out at 632; the paragraph's last line ends 40 pt above it.
    let line = |t: &str, y: f64| Block { size: 11.0, ..block(t, 54.0, y, 540.0, y + 11.0) };
    p.blocks.splice(
        0..0,
        [
            line("Readings taken at the meters this month, which are listed in the table", 686.0),
            line("below with their units, and the totals of each.", 672.0),
        ],
    );
    let doc = craft_docx::read(&docx(std::slice::from_ref(&p), "Gap")).unwrap();
    let at = doc.body.iter().position(|b| matches!(&**b, craft_wordmodel::Block::Table(_))).unwrap();
    let craft_wordmodel::Block::Para(before) = &*doc.body[at - 1] else { panic!("a paragraph before the table") };
    assert!(before.plain_text().starts_with("Readings"), "{}", before.plain_text());
    let after = before.props.space_after.unwrap_or_default();
    assert!((after - 40.0).abs() <= 1.0, "space after {after} pt");
    // Shaded from 6 pt above its text, the table starts at its fill's top: 34 pt under the line.
    p.fills.push(Fill { rect: [70.0, 616.0, 500.0, 638.0], color: [0.55, 0.7, 0.89] });
    let doc = craft_docx::read(&docx(std::slice::from_ref(&p), "Gap")).unwrap();
    let at = doc.body.iter().position(|b| matches!(&**b, craft_wordmodel::Block::Table(_))).unwrap();
    let craft_wordmodel::Block::Para(before) = &*doc.body[at - 1] else { panic!("a paragraph before the table") };
    let after = before.props.space_after.unwrap_or_default();
    assert!((after - 34.0).abs() <= 1.0, "space after {after} pt");
}

#[test]
fn grid_text_becomes_a_real_table_in_every_format() {
    let p = table_page();
    let h = html(std::slice::from_ref(&p), "Bill");
    assert!(h.contains("<table>"), "{h}");
    assert!(h.contains("<td colspan=\"2\">Totals</td>"), "spanning cell: {h}");
    assert_eq!(h.matches("<tr>").count(), 4, "{h}");
    assert!(h.contains("<td></td>"), "the hole is an empty cell: {h}");
    assert!(h.contains("<p>Notes follow"), "the paragraph after the table stays: {h}");

    let d = docx(std::slice::from_ref(&p), "Bill");
    assert!(d.starts_with(b"PK"));
    assert!(d.windows(b"word/document.xml".len()).any(|w| w == b"word/document.xml"));
    let (tables, _) = tables(&p.blocks, &p.rules);
    assert_eq!(tables.len(), 1);
    let read = docx_tables(&d);
    assert_eq!(read.len(), 1, "{read:?}");
    assert_eq!(read[0].grid.len(), 3, "a three-column grid");
    assert_eq!(read[0].rows.len(), 4);
    assert!(read[0].rows.iter().any(|r| r.cells.first().is_some_and(|c| c.props.span == 2)), "Totals spans two columns: {:?}", read[0]);

    let r = rtf(std::slice::from_ref(&p));
    assert!(r.contains("\\trowd"), "{r}");
    assert_eq!(r.matches("\\row").count(), 4);
    // Each cell ends at its last column's right edge, measured from the left margin (`\cellx`):
    // the columns start at x = 72, 232 and 392 and the table ends at 496, so 160, 160 and 104 pt
    // wide. "Totals" spans two columns, so it ends at the second edge, and its row is padded to
    // the grid with an empty cell.
    let back = craft_rtf::read(r.as_bytes()).unwrap();
    let rows: Vec<Vec<(i32, String)>> = back
        .blocks
        .iter()
        .filter_map(|b| if let craft_rtf::Block::Table(t) = b { Some(t) } else { None })
        .flat_map(|t| &t.rows)
        .map(|row| row.iter().map(|c| (c.right, c.paras.iter().map(|p| p.text()).collect())).collect())
        .collect();
    assert_eq!(rows.first().map(|r| r.iter().map(|c| c.0).collect::<Vec<_>>()), Some(vec![3200, 6400, 8480]), "{rows:?}");
    assert!(rows.contains(&vec![(6400, "Totals".to_string()), (8480, String::new())]), "{rows:?}");

    let pt = pptx(std::slice::from_ref(&p), "Bill");
    assert!(pt.starts_with(b"PK"));
    assert!(pt.windows(b"ppt/slides/slide1.xml".len()).any(|w| w == b"ppt/slides/slide1.xml"));
    let slide_xml = part(&pt, "ppt/slides/slide1.xml");
    assert!(slide_xml.contains("<a:tbl>"));
    assert!(slide_xml.contains("gridSpan=\"2\""));
    assert_eq!(slide_xml.matches("<a:tr ").count(), 4);
}

#[test]
fn a_staircase_of_blocks_is_not_a_huge_table() {
    // Row k holds blocks in columns k and k + 1: every column has two members and every row
    // two columns, so without a cap this would be one table of (n / 2)² cells.
    let n = 4000;
    let blocks: Vec<Block> = (0..n)
        .map(|i| {
            let (row, col) = (i / 2, i / 2 + i % 2);
            let (x, y) = (10.0 + col as f64 * 20.0, 10_000.0 - row as f64 * 14.0);
            Block {
                row_boxes: Vec::new(),
                row_words: Vec::new(),
                row_natural: Vec::new(),
                tag_level: None,
                cell: None,
                rows: Vec::new(),
                element: None,
                font: String::new(),
                text: "x".into(),
                rect: [x, y, x + 8.0, y + 12.0],
                size: 11.0,
                bold: false,
                italic: false,
                color: [0.0; 3],
                rotation: 0.0,
                space_around: [false; 2],
            }
        })
        .collect();
    let started = std::time::Instant::now();
    let (tables, _) = tables(&blocks, &[]);
    assert!(tables.iter().all(|t| t.cols.len() <= MAX_COLS), "{} columns", tables.iter().map(|t| t.cols.len()).max().unwrap_or(0));
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "took {:?}", started.elapsed());
}

#[test]
fn word_opens_tables_up_to_its_column_limit() {
    // Rows of short numbers on a regular grid, n columns wide.
    let grid = |n: usize| Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 1500.0,
        height: 792.0,
        blocks: (0..3)
            .flat_map(|row| {
                (0..n).map(move |col| {
                    let (x, y) = (20.0 + col as f64 * 22.0, 700.0 - row as f64 * 14.0);
                    Block {
                        row_boxes: Vec::new(),
                        row_words: Vec::new(),
                        row_natural: Vec::new(),
                        tag_level: None,
                        cell: None,
                        rows: Vec::new(),
                        element: None,
                        font: String::new(),
                        text: (col + 1).to_string(),
                        rect: [x, y, x + 8.0, y + 8.0],
                        size: 8.0,
                        bold: false,
                        italic: false,
                        color: [0.0; 3],
                        rotation: 0.0,
                        space_around: [false; 2],
                    }
                })
            })
            .collect(),
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    };
    let grid_cols = |p: &Page| part(&docx(std::slice::from_ref(p), "Grid"), "word/document.xml").matches("<w:gridCol ").count();
    assert_eq!(grid_cols(&grid(63)), 63, "63 columns is still a table");
    // Word refuses to open a document with a 64-column table, so that grid stays text.
    assert_eq!(grid_cols(&grid(64)), 0);
}

fn block(t: &str, x0: f64, y0: f64, x1: f64, y1: f64) -> Block {
    Block {
        row_boxes: Vec::new(),
        row_words: Vec::new(),
        row_natural: Vec::new(),
        tag_level: None,
        cell: None,
        rows: Vec::new(),
        element: None,
        font: String::new(),
        text: t.into(),
        rect: [x0, y0, x1, y1],
        size: 12.0,
        bold: false,
        italic: false,
        color: [0.0; 3],
        rotation: 0.0,
        space_around: [false; 2],
    }
}

/// #2806: a sentence whose link is set in another colour or font runs on as separate blocks
/// on one line. They are not table columns, even when several such lines share left edges.
#[test]
fn a_link_inside_a_sentence_is_not_a_table_column() {
    let blue = |t: &str, x0: f64, y0: f64, x1: f64, y1: f64| Block { color: [0.02, 0.388, 0.757], ..block(t, x0, y0, x1, y1) };
    let p = Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks: vec![
            block("6.3. 2. All content shown at", 121.7, 710.3, 272.0, 724.9),
            blue("http", 273.5, 710.3, 294.1, 724.9),
            blue("s", 294.1, 709.8, 298.8, 725.8),
            blue("://women", 298.8, 710.3, 348.0, 724.9),
            blue("g", 348.1, 709.8, 353.7, 725.8),
            blue("randprix.fide.com", 353.7, 710.3, 443.2, 724.9),
            block("shall be reviewed and approved by the Press Officer.", 164.3, 622.5, 533.1, 724.9),
            block("6.3. 3. The Organiser shall warrant that", 121.7, 601.8, 345.1, 616.5),
            blue("https://womengrandprix.fide.com", 350.2, 601.3, 519.9, 617.4),
            block("is managed in a professional way and furthermore that it is capable of", 164.3, 557.9, 533.0, 616.5),
            block("6. 3. 4. The Press Officer shall report to the FIDE Head of PR.", 121.7, 516.6, 530.3, 551.9),
            block("conducted during a WGP tournament.", 164.3, 502.0, 352.5, 516.6),
        ],
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    };
    let h = html(std::slice::from_ref(&p), "Regulations");
    assert!(!h.contains("<table>"), "running text became a table: {h}");
    // The link is a run of its sentence, in its own colour (#4158).
    assert!(h.contains("<p>6.3. 2. All content shown at <span style=\"color:#0563C1\">http</span>"), "{h}");
    for b in &p.blocks {
        assert!(h.contains(&b.text), "{} was lost: {h}", b.text);
    }
}

/// #2806: lines that each run on into a link starting at the same place are sentences, not a
/// two-column table, even three in a row.
#[test]
fn sentences_that_run_on_into_links_are_not_a_table() {
    let blue = |t: &str, x0: f64, y0: f64, x1: f64, y1: f64| Block { color: [0.02, 0.388, 0.757], ..block(t, x0, y0, x1, y1) };
    let mut blocks = Vec::new();
    for (n, lead) in ["Rules are published at", "Pairings are posted at", "Results are listed at"].iter().enumerate() {
        let y = 700.0 - 16.0 * n as f64;
        blocks.push(block(lead, 72.0, y, 211.0, y + 12.0));
        blocks.push(blue("https://example.org/event", 212.5, y, 360.0, y + 12.0));
    }
    let p = Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks,
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    };
    let h = html(std::slice::from_ref(&p), "Event");
    assert!(!h.contains("<table>"), "sentences became a table: {h}");
    assert_eq!(h.matches("https://example.org/event").count(), 3, "{h}");
}

/// A continuation can drift into a grid column covered by the preceding cell's span.
/// It must remain available as paragraph text if that slot never becomes an output cell.
#[test]
fn table_spans_do_not_consume_text_they_do_not_emit() {
    let mut blocks = vec![
        Block { size: 12.0, ..block("ABCDEFGHIJK", 72.1, 697.0, 151.3, 710.8) },
        Block { size: 12.0, color: [0.0, 0.0, 1.0], ..block("LOST", 150.4, 697.0, 179.2, 710.8) },
        Block { size: 12.0, ..block("R0", 250.0, 697.0, 264.4, 710.8) },
    ];
    for row in 1..=4 {
        let y = 697.0 - f64::from(row) * 50.0;
        for (text, left, right) in [(format!("L{row}"), 72.1, 86.5), (format!("M{row}"), 146.4, 160.8), (format!("R{row}"), 250.0, 264.4)] {
            blocks.push(Block { size: 12.0, ..block(&text, left, y, right, y + 13.8) });
        }
    }
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let (tables, consumed) = tables(&p.blocks, &p.rules);
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].rows[0][0].span, 2);
    assert!(!consumed[1], "a covered slot did not emit its text");
    assert!(consumed.iter().enumerate().all(|(index, used)| index == 1 || *used));
    let outputs = [
        html(std::slice::from_ref(&p), "Continuations"),
        part(&docx(std::slice::from_ref(&p), "Continuations"), "word/document.xml"),
        rtf(std::slice::from_ref(&p)),
        part(&pptx(std::slice::from_ref(&p), "Continuations"), "ppt/slides/slide1.xml"),
    ];
    for output in outputs {
        for b in &p.blocks {
            assert_eq!(output.matches(&b.text).count(), 1, "{} must survive exactly once", b.text);
        }
    }
}

/// #2806: a superscript right after a number ("1" "st") continues its cell; the prize table
/// around it stays a table.
#[test]
fn a_superscript_beside_a_number_keeps_its_table() {
    let mut blocks = vec![block("PLACE", 100.0, 700.0, 140.0, 712.0), block("PRIZE (euros)", 300.0, 700.0, 380.0, 712.0)];
    for (n, (row, sup)) in [("1", "st"), ("2", "nd"), ("3", "rd"), ("4", "th")].iter().enumerate() {
        let y = 680.0 - 20.0 * n as f64;
        blocks.push(block(row, 100.0, y, 106.0, y + 12.0));
        blocks.push(Block { size: 8.0, ..block(sup, 106.0, y + 5.0, 113.0, y + 13.0) });
        blocks.push(block(&format!("{},000", 30 - 5 * n), 300.0, y, 340.0, y + 12.0));
    }
    let p = Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks,
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    };
    let h = html(std::slice::from_ref(&p), "Prizes");
    assert!(h.contains("<table>"), "the prize table was lost: {h}");
    assert!(h.contains("30,000") && h.contains("15,000"), "{h}");
    let (tables, consumed) = tables(&p.blocks, &p.rules);
    assert!(consumed.iter().all(|used| *used), "ordinary table continuations stay in their cells");
    let cells: Vec<&str> = tables.iter().flat_map(|t| &t.rows).flatten().map(|c| c.text.as_str()).collect();
    assert!(["st", "nd", "rd", "th"].iter().all(|suffix| cells.contains(suffix)));
}

/// A run whose box ends in a space ("2º O " before an italic word) takes in that space's advance,
/// and the italic run after it may start inside it, more than an italic's overhang before the box
/// ends: it still starts past the run's last glyph and continues its line. Articles that open
/// with a bold number, a superscript and such an italic word are paragraphs, not a table's rows.
#[test]
fn a_run_set_within_the_space_before_it_continues_the_line() {
    let size = 10.0;
    let mut blocks = Vec::new();
    for (k, top) in [700.0, 650.0].into_iter().enumerate() {
        let y = top - size;
        blocks.push(Block { size, bold: true, ..block(&format!("Art. {}", k + 2), 50.0, y, 75.0, top) });
        blocks.push(Block { size: 0.6 * size, bold: true, ..block("o", 75.0, y + 0.4 * size, 78.0, top) });
        // " O " ends with a space: its box runs 8 pt past the ink of its letter.
        let roman = block(" O ", 78.0, y, 95.0, top);
        blocks.push(Block { size, row_words: vec![vec![[80.0, y, 87.0, top]]], ..roman });
        // The italic word starts 4 pt into that space, past an italic's overhang (0.3 em).
        blocks.push(Block { size, italic: true, ..block("caput", 91.0, y, 112.0, top) });
        blocks.push(Block { size, ..block(" of the article is amended to read:", 112.2, y, 400.0, top) });
        blocks.push(Block { size, ..block("as follows.", 50.0, y - 12.0, 100.0, top - 12.0) });
        blocks.push(Block { size, ..block(&".".repeat(120), 50.0, y - 24.0, 400.0, top - 24.0) });
    }
    let (found, consumed) = tables(&blocks, &[]);
    assert!(found.is_empty(), "articles read as a table: {found:?}");
    assert!(consumed.iter().all(|c| !c));
}

#[test]
fn two_column_body_text_is_not_mistaken_for_a_table() {
    let para = |t: &str, x: f64, y: f64| Block {
        row_boxes: Vec::new(),
        row_words: Vec::new(),
        row_natural: Vec::new(),
        tag_level: None,
        cell: None,
        rows: Vec::new(),
        element: None,
        font: String::new(),
        text: t.into(),
        rect: [x, y, x + 200.0, y + 90.0], // nine lines tall: body text, not a cell
        size: 11.0,
        bold: false,
        italic: false,
        color: [0.0; 3],
        rotation: 0.0,
        space_around: [false; 2],
    };
    let p = Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks: vec![
            para("Left column text of the page, long enough to be a flowing paragraph.", 72.0, 500.0),
            para("Right column text of the page, long enough to be a flowing paragraph.", 320.0, 500.0),
            para("Second left block, still a tall flowing paragraph rather than a cell.", 72.0, 400.0),
            para("Second right block, still a tall flowing paragraph rather than a cell.", 320.0, 400.0),
        ],
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    };
    let h = html(&[p], "Paper");
    assert!(!h.contains("<table>"), "tall two-column text must stay paragraphs: {h}");
}

/// #1936: every picture Word is told to draw (`r:embed`) names a relationship whose target is a
/// file in the package, with a content type; JPEG pictures too, inline or placed.
#[test]
fn word_pictures_resolve_to_media_in_the_package() {
    let jpeg = Image { ext: "jpg", bytes: [0xFF, 0xD8, 0xFF, 0xD9].as_slice().into(), ..page().images[0].clone() };
    for placed in [false, true] {
        let mut p = page();
        p.images = vec![jpeg.clone()];
        if placed {
            p.images[0].rect = [72.0, 640.0, 272.0, 790.0];
            p.blocks[0].rect = [72.0, 700.0, 300.0, 760.0];
        }
        let zip = docx(&[p], "T");
        let doc = craft_docx::read(&zip).unwrap();
        let pictures: Vec<_> = body_objects(&doc).into_iter().filter(|o| matches!(o, craft_wordmodel::InlineObject::Image { .. })).collect();
        assert_eq!(pictures.len(), 1);
        let craft_wordmodel::InlineObject::Image { media, float, .. } = pictures[0] else { panic!("not a picture") };
        assert_eq!(float.wrap != craft_wordmodel::para::Wrap::Inline, placed);
        // The picture resolves to the JPEG's bytes in the package, which has a type for it.
        assert_eq!(doc.media.get(media).map(|b| b.to_vec()), Some(vec![0xFF, 0xD8, 0xFF, 0xD9]), "{:?}", doc.media.keys().collect::<Vec<_>>());
        assert!(part(&zip, "[Content_Types].xml").contains("image/jpeg"));
    }
}

#[test]
fn word_export_bounds_the_number_of_pictures_and_skips_empty_ones() {
    let mut p = page();
    let one = p.images[0].clone();
    p.images = vec![Image { bytes: [].as_slice().into(), ..one.clone() }];
    p.images.extend(std::iter::repeat_n(one, MAX_MEDIA + 10));
    let zip = docx(&[p], "T");
    let doc = craft_docx::read(&zip).unwrap();
    let placed = body_objects(&doc).into_iter().filter(|o| matches!(o, craft_wordmodel::InlineObject::Image { .. })).count();
    assert_eq!(placed, MAX_MEDIA, "at most MAX_MEDIA pictures, and none for the empty one");
    // One picture drawn many times is one file in the package.
    assert_eq!(doc.media.len(), 1);
}

/// The flowing paragraphs of a Word document (table cells left out), each as its runs' text
/// and whether the run is italic.
fn word_paragraphs(xml: &str) -> Vec<Vec<(String, bool)>> {
    let body = xml.split("<w:tbl>").map(|s| s.split_once("</w:tbl>").map_or(s, |(_, after)| after)).collect::<String>();
    body.split("<w:p>")
        .skip(1)
        .map(|p| {
            let p = p.split_once("</w:p>").map_or(p, |(inside, _)| inside);
            p.split("<w:r>")
                .skip(1)
                .filter_map(|r| {
                    let text = r.split_once("<w:t xml:space=\"preserve\">")?.1.split_once("</w:t>")?.0;
                    Some((text.to_string(), r.contains("<w:i/>")))
                })
                .collect::<Vec<_>>()
        })
        .filter(|runs| !runs.is_empty())
        .collect()
}

fn runs(r: &[(&str, bool)]) -> Vec<(String, bool)> {
    r.iter().map(|(t, i)| (t.to_string(), *i)).collect()
}

/// "Before *Chevron* after." on one line: the roman text, the italic case name and the roman
/// text after it, the way reading blocks split a sentence at its style changes (#4158). The
/// italic face stands a little taller than the roman one around it.
fn italic_sentence() -> Vec<Block> {
    vec![
        block("Before", 72.0, 700.0, 110.0, 712.0),
        Block { italic: true, ..block("Chevron", 113.0, 700.0, 158.0, 712.6) },
        block("after.", 161.0, 700.0, 190.0, 712.0),
    ]
}

/// #4158: a run in another style inside a sentence stays in that sentence's paragraph, as a
/// run in its own style, in every Office format.
#[test]
fn an_italic_word_stays_in_its_sentence() {
    let mut blocks = italic_sentence();
    blocks.push(block("The next line is a paragraph of its own.", 72.0, 684.0, 300.0, 696.0));
    let p = Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks,
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    };
    let xml = part(&docx(std::slice::from_ref(&p), "Opinion"), "word/document.xml");
    assert_eq!(
        word_paragraphs(&xml),
        vec![runs(&[("Before ", false), ("Chevron ", true), ("after.", false)]), runs(&[("The next line is a paragraph of its own.", false)])],
        "{xml}"
    );
    let h = html(std::slice::from_ref(&p), "Opinion");
    assert!(h.contains("<p>Before <em>Chevron </em>after.</p>"), "{h}");
    let r = rtf(std::slice::from_ref(&p));
    let size = Some(24);
    assert_eq!(
        rtf_paras(&r).first(),
        Some(&vec![("Before ".into(), false, false, size), ("Chevron ".into(), false, true, size), ("after.".into(), false, false, size)]),
        "{r}"
    );
    // The longest line is the slide's title; the sentence is one paragraph of the body.
    let pxml = part(&pptx(std::slice::from_ref(&p), "Opinion"), "ppt/slides/slide1.xml");
    let slide = craft_xml::parse(pxml.as_bytes()).expect("slide XML");
    let paragraph = slide
        .descendants()
        .filter(|n| n.is("a:p"))
        .find(|p| p.children("a:r").any(|r| r.child_text("a:t").as_deref() == Some("Before ")))
        .expect("body paragraph");
    let actual: Vec<_> = paragraph
        .children("a:r")
        .map(|r| {
            let props = r.child("a:rPr").expect("run properties");
            (r.child_text("a:t").expect("run text").into_owned(), props.attr_u32("sz"), props.flag("i", false))
        })
        .collect();
    assert_eq!(actual, vec![("Before ".into(), Some(1200), false), ("Chevron ".into(), Some(1200), true), ("after.".into(), Some(1200), false)]);
}

/// #4158: the runs keep their order along the line whatever order the blocks come in, and the
/// paragraph keeps its place on the page, though the italic run stands taller than the first.
#[test]
fn a_sentence_keeps_its_reading_order() {
    let mut blocks = vec![block("Then the next line.", 72.0, 684.0, 200.0, 696.0)];
    blocks.extend(italic_sentence().into_iter().rev());
    let p = Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks,
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    };
    let xml = part(&docx(std::slice::from_ref(&p), "Opinion"), "word/document.xml");
    assert_eq!(
        word_paragraphs(&xml),
        vec![runs(&[("Before ", false), ("Chevron ", true), ("after.", false)]), runs(&[("Then the next line.", false)])],
        "{xml}"
    );
}

/// The text of a block leaves out the spaces at its ends, and the box of a run often takes in
/// its trailing space, so runs can touch. The source's own space still separates them; runs
/// that touch with no space between them (a superscript) stay joined.
#[test]
fn runs_keep_the_spaces_the_source_had_between_them() {
    let blocks = vec![
        Block { space_around: [false, true], ..block("Before", 72.0, 700.0, 113.0, 712.0) },
        Block { italic: true, ..block("Chevron", 113.0, 700.0, 158.0, 712.0) },
        Block { space_around: [true, false], ..block("after.", 158.0, 700.0, 190.0, 712.0) },
        block("E = mc", 72.0, 660.0, 110.0, 672.0),
        Block { size: 8.0, ..block("2", 110.0, 665.0, 115.0, 673.0) },
    ];
    let p = Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks,
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    };
    let xml = part(&docx(std::slice::from_ref(&p), "Spaces"), "word/document.xml");
    assert_eq!(
        word_paragraphs(&xml),
        vec![runs(&[("Before ", false), ("Chevron ", true), ("after.", false)]), runs(&[("E = mc", false), ("2", false)])],
        "{xml}"
    );
}
/// Text turned another way (a label up the margin) is not a run of the line it touches.
#[test]
fn turned_text_is_not_a_run_of_the_line_beside_it() {
    let blocks = vec![block("Before", 72.0, 700.0, 110.0, 712.0), Block { rotation: 90.0, ..block("SIDE", 111.0, 690.0, 123.0, 720.0) }];
    let p = Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks,
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    };
    let h = html(std::slice::from_ref(&p), "Turned");
    assert!(h.contains("<p>Before</p>") && h.contains("<p>SIDE</p>"), "{h}");
}
/// A block that starts where the line above ends is the next line, not a run of it.
#[test]
fn a_block_on_the_next_line_starts_a_paragraph() {
    let blocks = vec![
        block("The first line ends here", 72.0, 700.0, 190.0, 712.0),
        Block { italic: true, ..block("and the next starts there.", 190.5, 690.0, 320.0, 702.0) },
    ];
    let p = Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks,
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    };
    let xml = part(&docx(std::slice::from_ref(&p), "Lines"), "word/document.xml");
    assert_eq!(word_paragraphs(&xml), vec![runs(&[("The first line ends here", false)]), runs(&[("and the next starts there.", true)])], "{xml}");
}

/// A superscript beside a table cell stays in the table: table detection consumes it before
/// paragraphs are formed, and a sentence after the table still keeps its italic run.
#[test]
fn table_cells_are_not_runs_of_a_paragraph() {
    let mut blocks = vec![block("PLACE", 100.0, 700.0, 140.0, 712.0), block("PRIZE (euros)", 300.0, 700.0, 380.0, 712.0)];
    for (n, (row, sup)) in [("1", "st"), ("2", "nd"), ("3", "rd")].iter().enumerate() {
        let y = 680.0 - 20.0 * n as f64;
        blocks.push(block(row, 100.0, y, 106.0, y + 12.0));
        blocks.push(Block { size: 8.0, ..block(sup, 106.0, y + 5.0, 113.0, y + 13.0) });
        blocks.push(block(&format!("{},000", 30 - 5 * n), 300.0, y, 340.0, y + 12.0));
    }
    blocks.extend(italic_sentence().into_iter().map(|b| Block { rect: [b.rect[0], b.rect[1] - 200.0, b.rect[2], b.rect[3] - 200.0], ..b }));
    let p = Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks,
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    };
    let xml = part(&docx(std::slice::from_ref(&p), "Prizes"), "word/document.xml");
    assert_eq!(xml.matches("<w:tbl>").count(), 1, "{xml}");
    for cell in ["st", "nd", "rd", "30,000"] {
        assert_eq!(xml.matches(&format!("preserve\">{cell}</w:t>")).count(), 1, "{cell}: {xml}");
    }
    // The cells are all in the table: the only flowing paragraph is the sentence.
    assert_eq!(word_paragraphs(&xml), vec![runs(&[("Before ", false), ("Chevron ", true), ("after.", false)])], "{xml}");
}

/// A bold lead-in followed by body text on its line is body text, not a heading; a heading
/// with a smaller footnote marker after it stays a heading.
#[test]
fn a_paragraph_is_a_heading_only_when_its_text_is() {
    let blocks = vec![
        Block { size: 24.0, ..block("Annual Report", 72.0, 740.0, 250.0, 764.0) },
        Block { size: 14.0, ..block("1", 251.0, 752.0, 258.0, 766.0) },
        Block { bold: true, ..block("Summary", 72.0, 700.0, 125.0, 712.0) },
        block("the year closed with more members than it opened with, and fewer debts.", 128.0, 700.0, 540.0, 712.0),
    ];
    let p = Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks,
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    };
    let xml = part(&docx(std::slice::from_ref(&p), "Report"), "word/document.xml");
    assert_eq!(xml.matches("<w:pStyle w:val=\"Heading1\"/>").count(), 1, "{xml}");
    assert!(!xml.contains("Heading2"), "the lead-in made its paragraph a heading: {xml}");
    assert_eq!(word_paragraphs(&xml).len(), 2, "{xml}");
}

/// #1595: Markdown gets the headings, paragraphs and a rule between pages, in reading order;
/// images are left out.
#[test]
fn markdown_has_headings_paragraphs_and_page_rules_in_order() {
    let md = markdown(&[page(), page()]);
    let order: Vec<usize> = ["# Annual Report\n\n", "## Overview\n\n", "Some \\<body\\> text \\& more", "Body text after the picture", "\n\n---\n\n"]
        .iter()
        .map(|x| md.find(x).unwrap_or_else(|| panic!("{x:?} missing in {md}")))
        .collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{md}");
    assert_eq!(md.matches("\n---\n").count(), 1, "one rule between two pages: {md}");
    assert_eq!(md.matches("# Annual Report").count(), 2, "{md}");
    assert!(!md.contains("PNG") && !md.contains("!["), "images are left out: {md}");
    assert!(md.ends_with(".\n") && !md.ends_with("\n\n"), "{md:?}");
}

/// #1595: text Markdown would read as markup stays text, emphasis wraps a run without its outer
/// spaces, and a detected table becomes a pipe table with its first row as the header.
#[test]
fn markdown_escapes_markup_and_keeps_emphasis_and_tables() {
    let b = |t: &str, y: f64, bold: bool, italic: bool| Block {
        row_boxes: Vec::new(),
        row_words: Vec::new(),
        row_natural: Vec::new(),
        tag_level: None,
        cell: None,
        rows: Vec::new(),
        element: None,
        font: String::new(),
        text: t.into(),
        rect: [72.0, y, 500.0, y + 11.0],
        size: 11.0,
        bold,
        italic,
        color: [0.0; 3],
        rotation: 0.0,
        space_around: [false; 2],
    };
    let p = Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks: vec![
            b("- not a list item, and long enough to make eleven points the body size here", 700.0, false, false),
            b("1. not a numbered item either", 650.0, false, false),
            b("*stars* _under_ `tick` [link](x) a|b # #tag\u{1}\nnext", 600.0, false, false),
            b("Strong words in a sentence of their own.", 550.0, true, false),
            b("slanted", 500.0, false, true),
        ],
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    };
    let md = markdown(&[p]);
    assert!(md.contains("\\- not a list item"), "{md}");
    assert!(md.contains("1\\. not a numbered item"), "{md}");
    assert!(md.contains("\\*stars\\* \\_under\\_ \\`tick\\` \\[link\\](x) a\\|b \\# \\#tag next"), "{md}");
    assert!(md.contains("**Strong words in a sentence of their own.**"), "{md}");
    // Markdown reads no emphasis where a marker sits next to a space: the outer spaces go outside.
    assert_eq!(emphasis(" two words ", true, false, false, false), " **two words** ");
    assert_eq!(emphasis("both", true, true, true, true), "***both***");
    assert_eq!(emphasis("  ", true, true, true, true), "  ", "nothing to mark");
    // Runs in one style are one: two bold runs side by side don't meet as `****`.
    assert_eq!(paragraph(&[("hello", true, false), ("world", true, false)]), "**helloworld**");
    // Markers inside a word would stay literal in CommonMark, so a run there gets HTML tags.
    assert_eq!(paragraph(&[("foo", false, false), (".", true, false), ("bar", false, false)]), "foo<strong>.</strong>bar");
    assert_eq!(paragraph(&[("x", true, false), ("y", false, true)]), "<strong>x</strong>*y*", "two styles side by side");
    // `*` may sit inside a word, and before punctuation that follows a letter.
    assert_eq!(paragraph(&[("foo", false, false), ("bar", true, false), ("baz", false, false)]), "foo**bar**baz");
    assert_eq!(paragraph(&[("a ", false, false), ("b", true, false), (" c", false, false)]), "a **b** c");
    assert_eq!(paragraph(&[("say ", false, false), ("this", false, true), (", then", false, false)]), "say *this*, then");
    assert!(md.contains("*slanted*"), "{md}");
    assert!(!md.chars().any(|c| !allowed(c)), "{md:?}");

    let md = markdown(&[table_page()]);
    let rows: Vec<&str> = md.lines().filter(|l| l.starts_with('|')).collect();
    assert_eq!(rows.first(), Some(&"| Meter | Unit | Reading |"), "{md}");
    assert_eq!(rows.get(1), Some(&"| --- | --- | --- |"), "{md}");
    assert!(rows.contains(&"| A1 | kWh | 37414.00 |"), "{md}");
    assert!(rows.iter().all(|r| r.matches(" | ").count() == 2), "every row has the header's three cells: {md}");
}

/// Labels set on lines of their own at the left, each over the indented text it heads, under a
/// heading centred over that text, are read line by line where they stand: the heading, then
/// each label before its text, not the labels together as a column read before the text beside
/// them, nor the last label after its text.
#[test]
fn labels_over_indented_text_are_read_where_they_stand() {
    for size in [9.0, 11.0, 13.0] {
        let pitch = 1.1 * size;
        let at = |t: &str, x0: f64, x1: f64, top: f64, lines: f64| Block { size, ..block(t, x0, top - lines * pitch, x1, top) };
        let mut blocks = vec![
            at("Closing words of the amending act.", 42.0, 220.0, 700.0, 1.0),
            Block { bold: true, ..at("Former Wording", 190.0, 270.0, 700.0 - 2.0 * pitch, 1.0) },
        ];
        let mut expected = vec!["Closing words".to_string(), "Former Wording".to_string()];
        let mut top = 700.0 - 3.5 * pitch;
        for (k, lines) in [2.0, 3.0, 2.0].into_iter().enumerate() {
            let label = format!("Section {}", 170 + k);
            let text = format!("Text of section {} as it read before the amendment, set indented.", 170 + k);
            blocks.push(Block { bold: true, ..at(&label, 42.0, 42.0 + 3.6 * size, top, 1.0) });
            blocks.push(at(&text, 85.0, 380.0, top - pitch, lines));
            expected.push(label);
            expected.push(text.chars().take(20).collect());
            top -= (lines + 1.5) * pitch;
        }
        let texts = word_texts(blocks).join("\n");
        let positions: Vec<usize> =
            expected.iter().map(|s| texts.find(s.as_str()).unwrap_or_else(|| panic!("{size}: {s} missing: {texts}"))).collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "{size}: out of order {positions:?}\n{texts}");
    }
}

/// #3657: two-column text finishes the left column before starting the right column across
/// Word, HTML, RTF, Markdown and PowerPoint, and text turned 90° exports in reading order rather
/// than last line first.
#[test]
fn two_column_and_turned_text_export_in_reading_order() {
    let para = |t: &str, x: f64, y0: f64, y1: f64, size: f64| Block {
        row_boxes: Vec::new(),
        row_words: Vec::new(),
        row_natural: Vec::new(),
        tag_level: None,
        cell: None,
        rows: Vec::new(),
        element: None,
        font: String::new(),
        text: t.into(),
        rect: [x, y0, x + 130.0, y1],
        size,
        bold: false,
        italic: false,
        color: [0.0; 3],
        rotation: 0.0,
        space_around: [false; 2],
    };
    let columns = Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 595.0,
        height: 842.0,
        blocks: vec![
            para("Two columns", 50.0, 790.0, 808.0, 18.0),
            para("A1 first paragraph A2 first paragraph A3 first paragraph", 50.0, 720.0, 762.0, 12.0),
            para("B1 second paragraph B2 second paragraph", 50.0, 675.0, 702.0, 12.0),
            para("B3 second paragraph B4 second paragraph", 320.0, 735.0, 762.0, 12.0),
            para("C1 third paragraph C2 third paragraph", 320.0, 695.0, 722.0, 12.0),
        ],
        images: Vec::new(),
        rules: Vec::new(),
        background: None,
    };
    let expected_cols = ["Two columns", "A1 first paragraph", "B1 second paragraph", "B3 second paragraph", "C1 third paragraph"];
    for (fmt, out) in [
        ("html", html(std::slice::from_ref(&columns), "Columns")),
        ("docx", part(&docx(std::slice::from_ref(&columns), "Columns"), "word/document.xml")),
        ("rtf", rtf(std::slice::from_ref(&columns))),
        ("md", markdown(std::slice::from_ref(&columns))),
        ("pptx", part(&pptx(std::slice::from_ref(&columns), "Columns"), "ppt/slides/slide1.xml")),
    ] {
        let positions: Vec<usize> = expected_cols.iter().map(|s| out.find(s).unwrap_or_else(|| panic!("{s} missing in {fmt}: {out}"))).collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "{fmt} out of order: {positions:?}\n{out}");
    }

    // Text turned 90 degrees clockwise (rotation = -90°): lines run top to bottom (y = 540
    // down to 468) and follow each other right to left (x = 676, 654.4, 632.8, 611.2).
    let turned_line = |t: &str, x: f64, size: f64| Block {
        row_boxes: Vec::new(),
        row_words: Vec::new(),
        row_natural: Vec::new(),
        tag_level: None,
        cell: None,
        rows: Vec::new(),
        element: None,
        font: String::new(),
        text: t.into(),
        rect: [x - size, 468.0, x, 540.0],
        size,
        bold: false,
        italic: false,
        color: [0.0; 3],
        rotation: -90.0,
        space_around: [false; 2],
    };
    let rotated = Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 792.0,
        height: 612.0,
        blocks: vec![
            turned_line("Line one", 676.0, 20.0),
            turned_line("Line two", 654.4, 18.0),
            turned_line("Line three", 632.8, 18.0),
            turned_line("Line four", 611.2, 18.0),
        ],
        images: Vec::new(),
        rules: Vec::new(),
        background: None,
    };
    let expected_lines = ["Line one", "Line two", "Line three", "Line four"];
    for (fmt, out) in [
        ("html", html(std::slice::from_ref(&rotated), "Rotated")),
        ("docx", part(&docx(std::slice::from_ref(&rotated), "Rotated"), "word/document.xml")),
        ("rtf", rtf(std::slice::from_ref(&rotated))),
        ("md", markdown(std::slice::from_ref(&rotated))),
        ("pptx", part(&pptx(std::slice::from_ref(&rotated), "Rotated"), "ppt/slides/slide1.xml")),
    ] {
        let positions: Vec<usize> = expected_lines.iter().map(|s| out.find(s).unwrap_or_else(|| panic!("{s} missing in {fmt}: {out}"))).collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "{fmt} out of order: {positions:?}\n{out}");
    }

    // The same lines, stored bottom-to-top. Rotated lines do not join one paragraph, and
    // Word's positioned boxes must follow reading order rather than the file's block order.
    let mut shuffled = rotated.clone();
    shuffled.blocks.reverse();
    for (fmt, out) in [
        ("html", html(std::slice::from_ref(&shuffled), "Rotated")),
        ("docx", part(&docx(std::slice::from_ref(&shuffled), "Rotated"), "word/document.xml")),
        ("rtf", rtf(std::slice::from_ref(&shuffled))),
        ("md", markdown(std::slice::from_ref(&shuffled))),
        ("pptx", part(&pptx(std::slice::from_ref(&shuffled), "Rotated"), "ppt/slides/slide1.xml")),
    ] {
        let positions: Vec<usize> = expected_lines.iter().map(|s| out.find(s).unwrap_or_else(|| panic!("{s} missing in {fmt}: {out}"))).collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "{fmt} shuffled out of order: {positions:?}\n{out}");
    }
}

/// A paragraph reaches down over every line its runs fill, not only its first run's: the bullet
/// of a long item is a run one line tall, and the item after it in its column is read next, not
/// the top of the next column.
#[test]
fn a_column_reads_on_past_a_long_bulleted_item() {
    let rows =
        |x0: f64, top: f64, n: usize| -> Vec<[f64; 4]> { (0..n).map(|k| [x0, top - 12.0 - 14.0 * k as f64, 290.0, top - 14.0 * k as f64]).collect() };
    let item = |t: &str, top: f64| {
        let r = rows(84.0, top, 6);
        let bottom = r.last().map_or(top, |b| b[1]);
        [Block { size: 10.0, ..block("•", 72.0, top - 12.0, 77.0, top) }, Block { size: 10.0, row_boxes: r, ..block(t, 84.0, bottom, 290.0, top) }]
    };
    let mut blocks: Vec<Block> = item("First item runs over six lines of its column", 700.0).into();
    blocks.extend(item("Second item runs over six lines of its column", 606.0));
    blocks.push(Block { size: 10.0, ..block("The next column starts here.", 320.0, 630.0, 540.0, 700.0) });
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let md = markdown(std::slice::from_ref(&p));
    let at = |s: &str| md.find(s).unwrap_or_else(|| panic!("{s} missing: {md}"));
    assert!(at("First item") < at("Second item") && at("Second item") < at("The next column"), "{md}");
}

/// #5149: two columns of two rows are a table when ruled lines draw its grid, and the docx keeps
/// its borders; the same text without rules (or with rules that only underline it) stays paragraphs.
#[test]
fn a_ruled_two_by_two_grid_is_a_table() {
    let blocks = vec![
        block("Name", 25.0, 250.0, 55.0, 261.0),
        block("Value", 165.0, 250.0, 195.0, 261.0),
        block("Alpha", 25.0, 225.0, 55.0, 236.0),
        block("One", 165.0, 225.0, 185.0, 236.0),
    ];
    let grid = vec![
        [20.0, 270.0, 300.0, 270.0],
        [20.0, 245.0, 300.0, 245.0],
        [20.0, 220.0, 300.0, 220.0],
        [20.0, 220.0, 20.0, 270.0],
        [160.0, 220.0, 160.0, 270.0],
        [300.0, 220.0, 300.0, 270.0],
    ];
    let (found, consumed) = tables(&blocks, &grid);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].ruled, Some([true; 4]), "the grid's frame is ruled on every side");
    assert_eq!(found[0].rows.len(), 2);
    assert!(consumed.iter().all(|used| *used));
    let p = Page { width: 320.0, height: 300.0, blocks: blocks.clone(), rules: grid, ..Page::default() };
    let xml = part(&docx(std::slice::from_ref(&p), "Grid"), "word/document.xml");
    assert_eq!(xml.matches("<w:tbl>").count(), 1, "{xml}");
    assert!(xml.contains("w:val=\"single\"") && !xml.contains("w:val=\"nil\""), "{xml}");

    assert!(tables(&blocks, &[]).0.is_empty(), "alignment alone does not make two by two a table");
    let underlines = [[20.0, 245.0, 300.0, 245.0]];
    assert!(tables(&blocks, &underlines).0.is_empty(), "a rule between the rows alone is no grid");
}

/// A cell that takes a second block's text takes in its box too: the cell holds both.
#[test]
fn a_cell_joined_with_a_block_covers_it() {
    let first = block("Total", 72.0, 700.0, 120.0, 712.0);
    let mut cell = layout::Cell { text: first.text.clone(), size: 12.0, span: 1, rect: first.rect, ..layout::Cell::default() };
    layout::join_cell(&mut cell, " ", &block("due", 72.0, 686.0, 100.0, 698.0));
    assert_eq!(cell.rect, [72.0, 686.0, 120.0, 712.0]);
    let mut padded = layout::Cell { span: 1, ..layout::Cell::default() };
    layout::join_cell(&mut padded, " ", &block("due", 72.0, 686.0, 100.0, 698.0));
    assert_eq!(padded.rect, [72.0, 686.0, 100.0, 698.0]);
}

/// A page with a tagged table still finds a separate untagged ruled grid of two rows: the tagged
/// table's tags say nothing about text outside it.
#[test]
fn a_ruled_grid_beside_a_tagged_table_is_a_table() {
    let mut blocks = vec![
        block("Name", 25.0, 250.0, 55.0, 261.0),
        block("Value", 165.0, 250.0, 195.0, 261.0),
        block("Alpha", 25.0, 225.0, 55.0, 236.0),
        block("One", 165.0, 225.0, 185.0, 236.0),
    ];
    for (row, y) in [(0u32, 600.0), (1, 580.0)] {
        for (cell, x) in [(0u32, 25.0), (1, 165.0)] {
            let tag = CellTag { table: 3, row, cell, ..CellTag::default() };
            blocks.push(Block { cell: Some(tag), ..block("Tagged", x, y, x + 40.0, y + 11.0) });
        }
    }
    let grid = vec![
        [20.0, 270.0, 300.0, 270.0],
        [20.0, 245.0, 300.0, 245.0],
        [20.0, 220.0, 300.0, 220.0],
        [20.0, 220.0, 20.0, 270.0],
        [160.0, 220.0, 160.0, 270.0],
        [300.0, 220.0, 300.0, 270.0],
    ];
    let (found, consumed) = tables(&blocks, &grid);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(consumed.iter().all(|used| *used), "{consumed:?}");
}

/// Text centred on a ruled grid's divider crosses it: the grid is no table, and the text is not
/// left out of one.
#[test]
fn text_centred_on_a_ruled_divider_is_no_cell() {
    let mut blocks =
        vec![block("Name", 25.0, 250.0, 55.0, 261.0), block("Value", 165.0, 250.0, 195.0, 261.0), block("Alpha", 25.0, 225.0, 55.0, 236.0)];
    let grid = vec![
        [20.0, 270.0, 300.0, 270.0],
        [20.0, 245.0, 300.0, 245.0],
        [20.0, 220.0, 300.0, 220.0],
        [20.0, 220.0, 20.0, 270.0],
        [160.0, 220.0, 160.0, 270.0],
        [300.0, 220.0, 300.0, 270.0],
    ];
    assert_eq!(crate::lattice::tables(&blocks, &grid).0.len(), 1);
    blocks.push(block("Across", 140.0, 225.0, 180.0, 236.0));
    assert!(crate::lattice::tables(&blocks, &grid).0.is_empty());
}

/// A grid drawn with inside lines only gets inside borders in Word, not a box the page never
/// draws; an outer line far from the table (a page rule) is not its frame.
#[test]
fn a_ruled_table_gets_outer_borders_only_where_the_page_draws_them() {
    let blocks = vec![
        block("Name", 25.0, 250.0, 55.0, 261.0),
        block("Value", 165.0, 250.0, 195.0, 261.0),
        block("Alpha", 25.0, 225.0, 55.0, 236.0),
        block("One", 165.0, 225.0, 185.0, 236.0),
    ];
    let inside = vec![[20.0, 245.0, 300.0, 245.0], [160.0, 220.0, 160.0, 270.0]];
    let (found, _) = tables(&blocks, &inside);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].ruled, Some([false; 4]));
    let borders = crate::as_word::table(&found[0]).props.borders.unwrap();
    let single = |b: Option<craft_wordmodel::props::Border>| b.is_some_and(|b| b.style == craft_wordmodel::props::BorderStyle::Single);
    assert!(single(borders.between) && single(borders.inside_v), "{borders:?}");
    for edge in [borders.top, borders.left, borders.bottom, borders.right] {
        assert!(!single(edge), "{borders:?}");
    }

    let mut ruled_top = inside.clone();
    ruled_top.push([20.0, 270.0, 300.0, 270.0]);
    ruled_top.push([0.0, 500.0, 320.0, 500.0]);
    ruled_top.push([0.0, 0.0, 320.0, 0.0]);
    assert_eq!(tables(&blocks, &ruled_top).0[0].ruled, Some([true, false, false, false]), "only the top line near the table frames it");
}

/// A line of 10 pt text from `x0` to `x1` whose box starts at `y0`: 12 pt tall, so lines 14 pt
/// apart leave 2 pt between their boxes.
fn line(t: &str, x0: f64, x1: f64, y0: f64) -> Block {
    Block { size: 10.0, ..block(t, x0, y0, x1, y0 + 12.0) }
}

/// The text of each flowing paragraph Word gets for a page of `blocks`.
fn word_texts(blocks: Vec<Block>) -> Vec<String> {
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let xml = part(&docx(&[p], "Lines"), "word/document.xml");
    word_paragraphs(&xml).into_iter().map(|runs| runs.into_iter().map(|(t, _)| t).collect()).collect()
}

/// A sentence over three lines, as the reading blocks give it: split at each style change, a
/// bold name in the first line and a slanted name in the second whose box leans 2.5 pt into the
/// comma after it (#4158). The next paragraph follows after paragraph space.
fn wrapped_sentence() -> Vec<Block> {
    vec![
        line("The parties to this lease are the owner,", 72.0, 262.0, 700.0),
        Block { bold: true, ..line("Harbour Lane Properties", 265.0, 400.0, 700.0) },
        line(", of 4 Quay Street, and the", 400.5, 540.0, 700.0),
        line("tenant named in the schedule,", 72.0, 215.0, 686.0),
        Block { italic: true, ..line("Blue Finch Studio", 218.0, 312.0, 686.0) },
        line(", who agree as follows to rent the upper", 309.5, 538.0, 686.0),
        line("rooms for the whole of the term.", 72.0, 230.0, 672.0),
        line("Rent is paid monthly in advance.", 72.0, 230.0, 640.0),
    ]
}

/// #4158: a sentence that wraps onto the next line after a change of style is one paragraph in
/// every format, its lines joined by a word space.
#[test]
fn a_sentence_that_wraps_after_a_style_change_is_one_paragraph() {
    let sentence = "The parties to this lease are the owner, Harbour Lane Properties, of 4 Quay Street, and the tenant named in the \
schedule, Blue Finch Studio, who agree as follows to rent the upper rooms for the whole of the term.";
    assert_eq!(word_texts(wrapped_sentence()), [sentence, "Rent is paid monthly in advance."]);
    let p = Page { width: 612.0, height: 792.0, blocks: wrapped_sentence(), ..Page::default() };
    let h = html(std::slice::from_ref(&p), "Lease");
    assert_eq!(h.matches("<p>").count(), 2, "{h}");
    assert!(
        h.contains(
            "<p>The parties to this lease are the owner, <strong>Harbour Lane Properties</strong>, of 4 Quay Street, and the tenant \
named in the schedule, <em>Blue Finch Studio</em>, who agree as follows to rent the upper rooms for the whole of the term.</p>"
        ),
        "{h}"
    );
    let r = rtf(std::slice::from_ref(&p));
    assert_eq!(rtf_paras(&r).len(), 2, "{r}");
    let md = markdown(std::slice::from_ref(&p));
    assert_eq!(md.trim().split("\n\n").count(), 2, "{md}");
    assert!(md.contains("of 4 Quay Street, and the tenant named in the schedule, "), "{md}");
    // On a slide the last of the paragraphs set largest is the title; the sentence is one paragraph.
    let s = part(&pptx(std::slice::from_ref(&p), "Lease"), "ppt/slides/slide1.xml");
    let slide: Vec<String> =
        s.split("<a:p>").skip(1).map(|p| p.split("<a:t>").skip(1).filter_map(|t| t.split_once("</a:t>").map(|(t, _)| t)).collect()).collect();
    assert!(slide.iter().any(|p| p == sentence), "{s}");
}

/// A slanted word's box leans into the word after it by about a quarter of its size, so that
/// word still runs on from it; text that starts further back is drawn over the text before it,
/// not after it.
#[test]
fn a_slanted_word_that_leans_into_the_next_stays_in_its_line() {
    let leaning = vec![
        line("named in the schedule,", 72.0, 180.0, 700.0),
        Block { italic: true, ..line("Blue Finch Studio", 183.0, 276.0, 700.0) },
        line(", who agree", 273.5, 330.0, 700.0),
    ];
    assert_eq!(word_texts(leaning), ["named in the schedule, Blue Finch Studio, who agree"]);
    let over = vec![line("A label", 72.0, 120.0, 700.0), line("over another", 115.0, 180.0, 700.0)];
    assert_eq!(word_texts(over), ["A label", "over another"]);
}

/// A caption's bold "Figure 2." starts its paragraph though the space after it is set wider than
/// a word space: the caption's text runs on over the rows below, back under the lead.
#[test]
fn a_caption_lead_starts_its_caption() {
    let text = "State machine of the tracer and the conditions that cause transitions to a new activity, in the dark box and \
in the light gray boxes.";
    let blocks = vec![
        Block { bold: true, ..line("Figure 2.", 72.0, 120.0, 700.0) },
        Block {
            size: 10.0,
            row_boxes: vec![[126.0, 700.0, 540.0, 712.0], [72.0, 686.0, 540.0, 698.0], [72.0, 672.0, 300.0, 684.0]],
            ..block(text, 72.0, 672.0, 540.0, 712.0)
        },
        line("The next paragraph.", 72.0, 200.0, 640.0),
    ];
    assert_eq!(word_texts(blocks), [format!("Figure 2. {text}").as_str(), "The next paragraph."]);
}

/// A block that starts mid-line after a slanted word, runs on over the rows below and ends just
/// before another slanted word still has that word and the text after it in its paragraph,
/// though it starts right of them.
#[test]
fn a_slanted_word_after_a_wrapped_run_stays_in_its_paragraph() {
    let rows = |r: &[[f64; 4]]| r.to_vec();
    let blocks = vec![
        line("Our prediction is based on", 72.0, 200.0, 700.0),
        Block { italic: true, ..line("blacklisting", 203.0, 260.0, 700.0) },
        Block {
            row_boxes: rows(&[[263.0, 700.0, 540.0, 712.0], [72.0, 686.0, 540.0, 698.0], [72.0, 672.0, 150.0, 684.0]]),
            ..block(
                "traces that failed. The VM also sets a counter that it keeps for a few more times in our implementation. This",
                72.0,
                672.0,
                540.0,
                712.0,
            )
        },
        Block { italic: true, ..line("backoff", 153.0, 190.0, 672.0) },
        line("counter ends.", 193.0, 260.0, 672.0),
    ];
    let blocks: Vec<Block> = blocks.into_iter().map(|b| Block { size: 10.0, ..b }).collect();
    assert_eq!(
        word_texts(blocks),
        ["Our prediction is based on blacklisting traces that failed. The VM also sets a counter that it keeps for a few more times in our \
implementation. This backoff counter ends."]
    );
}

/// A justified line stretches its word spaces alike, so a formula after the run before it stands
/// further off than a run on a line set loose may: it still runs on from it when the gap is no
/// wider than the line's own word spaces. The same gap on a line whose words are set close, or
/// before a run that starts where the line below starts (a column), keeps them apart.
#[test]
fn a_run_on_a_justified_line_runs_on_across_a_stretched_space() {
    // A run of four words spaced `space` apart, ending at 165, and the formula 6 pt after it.
    let words = |space: f64| {
        let mut x = 72.0;
        [20.0, 10.0, 38.0, 10.0]
            .iter()
            .map(|w| {
                let b = [x, 700.0, x + w, 712.0];
                x += w + space;
                b
            })
            .collect::<Vec<_>>()
    };
    let lead = |space: f64| {
        let row = words(space);
        let end = row.last().map_or(165.0, |w| w[2]);
        Block { row_words: vec![row], ..line("loop is recorded as", 72.0, end, 700.0) }
    };
    let formula = |x0: f64| line("{i5, i7}", x0, x0 + 39.0, 700.0);
    let stretched = lead(5.0);
    let after = stretched.rect[2] + 6.0;
    assert_eq!(word_texts(vec![stretched.clone(), formula(after)]), ["loop is recorded as {i5, i7}"]);
    // Words set close: the gap is no word space of the line.
    let close = lead(2.5);
    let texts = word_texts(vec![close.clone(), formula(close.rect[2] + 6.0)]);
    assert!(!texts.iter().any(|t| t.contains("as {i5")), "{texts:?}");
    // The lines below start where the formula does: a column's edge.
    let below = vec![stretched, formula(after), line("left", 72.0, 100.0, 686.0), line("cell", after, after + 20.0, 686.0)];
    let texts = word_texts(below);
    assert!(!texts.iter().any(|t| t.contains("as {i5")), "{texts:?}");
}

/// A justified line's stretched space after an abbreviation set as a run of its own ("e.g." in
/// italics) is a word space like any other, at any text size: an abbreviation is no list item's
/// label, which stands a tab before its text.
#[test]
fn a_stretched_space_after_an_abbreviation_is_a_word_space() {
    for size in [8.0, 10.0, 14.0] {
        let h = 1.2 * size;
        // Four words of the lead spaced 0.6 em apart, then the runs 0.7 and 0.8 em apart:
        // past a loose line's word space, within this line's stretched one.
        let mut x = 72.0;
        let row: Vec<[f64; 4]> = [2.0, 1.0, 3.0, 2.0]
            .iter()
            .map(|w| {
                let b = [x, 700.0, x + w * size, 700.0 + h];
                x += (w + 0.6) * size;
                b
            })
            .collect();
        let end = row.last().map_or(72.0, |w| w[2]);
        let lead = Block { size, row_words: vec![row], ..block("some of the tools,", 72.0, 700.0, end, 700.0 + h) };
        let abbr = Block { size, italic: true, ..block("e.g.", end + 0.7 * size, 700.0, end + 2.7 * size, 700.0 + h) };
        let rest = Block { size, ..block("rulers and pens", end + 3.5 * size, 700.0, end + 11.0 * size, 700.0 + h) };
        let texts = word_texts(vec![lead, abbr, rest]);
        assert!(texts.iter().any(|t| t == "some of the tools, e.g. rulers and pens"), "{size}: {texts:?}");
    }
}

/// On a page of columns, a line in the right column runs on into the line below it in that column,
/// not into a paragraph of the left column whose first line starts between the two.
#[test]
fn a_line_wraps_into_its_own_column() {
    let blocks = vec![
        line("the right column sentence runs on", 406.0, 572.0, 700.0),
        line("a left column note starts here", 42.0, 287.0, 689.0),
        line("into the line below it", 406.0, 500.0, 687.5),
    ];
    let texts = word_texts(blocks);
    assert!(texts.iter().any(|t| t == "the right column sentence runs on into the line below it"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "a left column note starts here"), "{texts:?}");
}

/// However many columns a page has, a line in the last column runs on into the line below it, though
/// every other column starts a paragraph between the two lines (here eleven columns, at two text
/// sizes).
#[test]
fn a_line_wraps_into_its_own_column_past_any_number_of_columns() {
    for size in [9.0, 12.0] {
        let (pitch, width, gap) = (1.2 * size, 130.0, 12.0);
        let at = |k: usize| 36.0 + k as f64 * (width + gap);
        let row = |t: &str, k: usize, x1: f64, top: f64| Block { size, ..block(t, at(k), top - size, x1, top) };
        // Each other column ends a paragraph on the last column's line and starts another under it.
        let mut blocks = Vec::new();
        for k in 0..10 {
            blocks.push(row("its paragraph ends here.", k, at(k) + width, 700.0));
            blocks.push(row("A new one starts", k, at(k) + 80.0, 700.0 - pitch));
        }
        blocks.push(row("the last column sentence runs on", 10, at(10) + width, 700.0));
        blocks.push(row("into the line below it", 10, at(10) + 80.0, 700.0 - pitch));
        let paras: Vec<Vec<crate::layout::Run>> = blocks.iter().map(|b| vec![crate::layout::Run { block: b, text: b.text.clone() }]).collect();
        let joined = crate::flow::join_wrapped(paras, |_| 0, &crate::flow::Words::default());
        let texts: Vec<String> = joined.iter().map(|p| p.iter().map(|r| r.text.as_str()).collect()).collect();
        assert!(texts.iter().any(|t| t == "the last column sentence runs on into the line below it"), "{size}: {texts:?}");
    }
}

/// A list item's text wraps under its text, not under its label: the next line, a block of its
/// own that starts where the text after the dash or bullet does, runs on in the item, at any size
/// and indent.
#[test]
fn a_list_item_wraps_under_its_text() {
    for (size, label, indent) in [(9.0, "\u{2013}", 12.0), (11.0, "\u{2022}", 16.0), (14.0, "\u{2013}", 22.0)] {
        let h = 1.2 * size;
        let text_x = 72.0 + indent;
        let blocks = vec![
            Block { size, ..block("A paragraph of the body sets the column from one edge to the other.", 72.0, 700.0, 540.0, 700.0 + h) },
            Block { size, ..block(label, 72.0, 700.0 - 1.4 * h, 72.0 + 0.5 * size, 700.0 - 0.4 * h) },
            Block { size, ..block("The item's first line runs on as far as the column's edge", text_x, 700.0 - 1.4 * h, 538.0, 700.0 - 0.4 * h) },
            Block { size, ..block("and wraps under its own text.", text_x, 700.0 - 2.4 * h, 300.0, 700.0 - 1.4 * h) },
        ];
        let texts = word_texts(blocks);
        assert!(texts.iter().any(|t| t.ends_with("edge and wraps under its own text.")), "{size}: {texts:?}");
    }
}

/// A bullet's text is the block whose first row starts nearest after it on its line, though
/// another block's box (the rest of the item after a note's mark, whose later rows wrap back to
/// the text's edge) starts as far left.
#[test]
fn a_bullet_takes_the_text_its_line_starts_with() {
    for size in [9.0, 12.0] {
        let h = 1.2 * size;
        let text_x = 72.0 + 1.3 * size;
        let first = Block { size, ..block("Employer plans are offered", text_x, 700.0, text_x + 14.0 * size, 700.0 + h) };
        let mark = Block { size: 0.6 * size, ..block("3", first.rect[2], 700.0 + 0.4 * h, first.rect[2] + 0.4 * size, 700.0 + h) };
        let rest_x = mark.rect[2] + 0.3 * size;
        let rest = Block {
            size,
            row_boxes: vec![[rest_x, 700.0, 540.0, 700.0 + h], [text_x, 700.0 - h, 400.0, 700.0]],
            ..block("to employees as a benefit\nof their work.", text_x, 700.0 - h, 540.0, 700.0 + h)
        };
        let bullet = Block { size, ..block("\u{2022}", 72.0, 700.0, 72.0 + 0.4 * size, 700.0 + h) };
        let items = crate::flow::bullet_items(&[bullet, rest, first, mark]);
        assert_eq!(items, [(0, 2)], "{size}");
    }
}

/// A note whose box sits as far in from either edge of the column hangs at its mark: its first
/// line starts at the mark and the rest at its text, set from the left, not centred. Lines that
/// share their centre stay centred.
#[test]
fn a_note_hangs_at_its_mark() {
    let rows = |b: Block, rows: &[[f64; 4]]| Block { row_boxes: rows.to_vec(), ..b };
    let body = |t: &str, y: f64| line(t, 36.0, 576.0, y);
    let mut blocks = vec![
        body("A full line of the body text that runs from one edge of the column to the other.", 720.0),
        Block { size: 6.0, ..block("*", 46.0, 700.8, 49.0, 709.4) },
        Block {
            size: 8.0,
            ..rows(
                block(
                    "If the amount is at least $64,400 but less than $64,430, and you have two qualifying\nchildren, your credit is $3.",
                    58.0,
                    690.0,
                    566.0,
                    711.4,
                ),
                &[[58.0, 700.0, 566.0, 711.4], [58.0, 690.0, 160.0, 701.4]],
            )
        },
        body("Another full line of the body text that runs from one edge of the column to the other.", 660.0),
    ];
    let p = Page { width: 612.0, height: 792.0, blocks: blocks.clone(), ..Page::default() };
    let xml = part(&docx(&[p], "Note"), "word/document.xml");
    let note = xml.split("<w:p>").find(|p| p.contains("64,400")).unwrap_or_default();
    assert!(!note.contains("<w:jc w:val=\"center\"/>") && note.contains("w:hanging="), "{note}");
    // A centred title over two lines, the second shorter and centred under the first.
    blocks[1] = Block { size: 8.0, ..block("Notes", 290.0, 721.0, 322.0, 729.0) };
    blocks[2] = Block {
        size: 8.0,
        ..rows(
            block("A title set centred over two lines\nof the column", 156.0, 690.0, 456.0, 711.4),
            &[[156.0, 700.0, 456.0, 711.4], [256.0, 690.0, 356.0, 701.4]],
        )
    };
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let xml = part(&docx(&[p], "Title"), "word/document.xml");
    let title = xml.split("<w:p>").find(|p| p.contains("A title set")).unwrap_or_default();
    assert!(title.contains("<w:jc w:val=\"center\"/>"), "{title}");
}

/// A note's mark set in the margin before its note ("*", "**"), smaller and a tab stop to its
/// left, opens the note's paragraph rather than standing on a line of its own.
#[test]
fn a_note_mark_opens_its_note() {
    let mark = |t: &str, x1: f64, y: f64| Block { size: 6.0, ..block(t, 42.0, y + 0.8, x1, y + 9.4) };
    let note = |t: &str, y: f64| Block { size: 8.0, ..block(t, 54.0, y, 540.0, y + 11.4) };
    let blocks = vec![
        mark("*", 45.0, 700.0),
        note("If the amount is at least $64,400 but less than $64,430, your credit is $3.", 700.0),
        mark("**", 48.0, 680.0),
        note("If the amount is $64,430 or more, you cannot take the credit.", 680.0),
    ];
    let texts = word_texts(blocks);
    assert!(texts.iter().any(|t| t == "* If the amount is at least $64,400 but less than $64,430, your credit is $3."), "{texts:?}");
    assert!(texts.iter().any(|t| t == "** If the amount is $64,430 or more, you cannot take the credit."), "{texts:?}");
}

/// A justified line made only of code words, each a run in its monospace font with a comma after
/// it, has no word spaces of its own to measure: the gaps between its runs, stretched alike, are
/// its word spaces, and the line is one paragraph. Gaps that differ are not a line's spaces.
#[test]
fn a_line_of_code_words_is_one_line() {
    // As TraceMonkey sets them (y up): the regular text a little lower than the code words.
    let at = |t: &str, x0: f64, x1: f64, code: bool| {
        let (y0, y1) = if code { (86.4, 93.9) } else { (86.4, 94.4) };
        Block { size: 8.97, font: if code { "CMTT9" } else { "NimbusRomNo9L-Regu" }.into(), ..block(t, x0, y0, x1, y1) }
    };
    let joined = |second: f64| {
        let blocks = vec![
            at("(", 317.0, 320.0, false),
            at("3d-morph", 320.0, 357.66, true),
            at(",", 357.66, 359.9, false),
            at("bitops-3bit-bits-in-byte", 365.1, 478.07, true),
            at(",", 478.07, 480.31, false),
            at("bitops-bitwise-", second, second + 70.61, true),
        ];
        crate::layout::paragraphs(&blocks, &[], &crate::flow::Words::default()).len()
    };
    assert_eq!(joined(485.51), 1, "gaps alike");
    assert_eq!(joined(489.0), 3, "gaps that differ");
}

/// A tagged list item whose text runs on after a link onto the line below, back under its bullet,
/// is one paragraph: that part of the item's element continues the item's lines. A note of the
/// same element set a line further down, after space, stays a paragraph of its own.
#[test]
fn a_tagged_list_item_runs_on_after_its_link() {
    let tagged = |e: u32, b: Block| Block { element: Some(e), ..b };
    let rows = |b: Block, rows: &[[f64; 4]]| Block { row_boxes: rows.to_vec(), ..b };
    let item = vec![
        line("A paragraph of the left column.", 42.0, 200.0, 640.0),
        line("A paragraph of the middle column.", 224.0, 380.0, 640.0),
        tagged(2, line("•", 418.0, 423.0, 689.0)),
        tagged(1, line("The ", 428.0, 446.0, 689.0)),
        tagged(1, Block { italic: true, ..line("Online EIN Application ", 446.0, 570.0, 689.0) }),
        tagged(
            1,
            rows(
                block("(IRS.gov/EIN) helps you get an employer identification number (EIN) at\nno cost.", 406.0, 666.5, 570.0, 689.5),
                &[[406.0, 677.5, 570.0, 689.5], [406.0, 666.5, 450.0, 678.5]],
            ),
        ),
    ];
    let item: Vec<Block> = item.into_iter().map(|b| Block { size: 10.0, ..b }).collect();
    let texts = word_texts(item);
    assert!(texts.iter().any(|t| t.contains("Online EIN Application (IRS.gov/EIN) helps")), "{texts:?}");
    let note = vec![
        tagged(5, line("•", 36.0, 42.0, 700.0)),
        tagged(
            5,
            rows(
                block(
                    "Individual. Enter the name shown on your tax return, the name the\nSocial Security Administration has, or\nthe name on your card.",
                    44.0,
                    682.0,
                    290.0,
                    712.0,
                ),
                &[[44.0, 700.0, 290.0, 712.0], [36.0, 691.0, 280.0, 703.0], [36.0, 682.0, 200.0, 694.0]],
            ),
        ),
        tagged(5, line("Note for ITIN applicant: enter your name as on your application.", 36.0, 280.0, 670.0)),
    ];
    let note: Vec<Block> = note.into_iter().map(|b| Block { size: 10.0, ..b }).collect();
    let texts = word_texts(note);
    assert!(texts.iter().any(|t| t.starts_with("Note for ITIN applicant")), "{texts:?}");
}

/// A tagged paragraph that runs on from the foot of one column to the head of the next joins there
/// as a wrap does: a word broken at the column's end reads whole, with no hyphen and no space.
#[test]
fn a_word_broken_across_columns_reads_whole() {
    let tagged = |b: Block| Block { element: Some(3), ..b };
    let blocks = vec![
        line("A paragraph on an operation, at the left column's head.", 42.0, 200.0, 700.0),
        tagged(line("in a designated combat zone or contingency opera-", 224.0, 388.0, 100.0)),
        tagged(line("tion, you may be able to file later. See Pub. 3.", 406.0, 572.0, 700.0)),
    ];
    let words = crate::flow::Words::of(&[Page { blocks: blocks.clone(), ..Page::default() }]);
    let texts: Vec<String> = crate::layout::paragraphs(&blocks, &[], &words).iter().map(|p| p.iter().map(|r| r.text.as_str()).collect()).collect();
    assert!(texts.iter().any(|t| t.contains("contingency opera\u{ad}tion, you")), "{texts:?}");
}

/// An index entry that ends in its page numbers near the right edge is followed by the next entry,
/// not by its own wrap: the next entry's first word would have fitted on its line. A line of prose
/// that ends in a number still runs on into a capitalised word too long to have fitted after it.
#[test]
fn an_index_entry_that_ends_in_page_numbers_ends_its_line() {
    let page = |entry: Block, next: Block| {
        vec![
            line("Earned income credit (EIC) 40", 42.0, 150.0, 600.0),
            line("Jury duty pay 91", 224.0, 285.0, 610.0),
            entry,
            next,
            line("Qualified business income deduction 34", 406.0, 543.7, 681.0),
        ]
    };
    let texts = word_texts(page(line("Pensions and annuities 28-30", 406.0, 507.5, 700.0), line("Premium tax credit 116", 406.0, 489.0, 690.5)));
    assert!(texts.iter().any(|t| t == "Pensions and annuities 28-30"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Premium tax credit 116"), "{texts:?}");
    let texts = word_texts(page(
        line("the amount is carried to line 8 of Form 1040", 406.0, 530.0, 700.0),
        line("Schedule SE as well.", 406.0, 489.0, 690.5),
    ));
    assert!(texts.iter().any(|t| t == "the amount is carried to line 8 of Form 1040 Schedule SE as well."), "{texts:?}");
}

/// A line runs on into the next only when it reaches the right edge of the text and the next
/// starts just below at the same left edge, in the same size. A line that ends a sentence or ends
/// short, and a next line that is a heading, a list item, indented or after paragraph space, keep
/// their paragraph break. Each case is a page of its own.
#[test]
fn a_paragraph_breaks_where_its_line_does_not_run_on() {
    let full = "The tenant keeps the rooms, the stairs and the shared yard clean and in good repair";
    let next = "throughout the term of the lease";
    let first = |t: &str| line(t, 72.0, 540.0, 700.0);
    let second = |t: &str| line(t, 72.0, 240.0, 686.0);
    assert_eq!(word_texts(vec![first(full), second(next)]), [format!("{full} {next}")]);
    assert_eq!(word_texts(vec![first("Изпълнителят поддържа сървърите и мрежата на"), second("възложителя в работно състояние")]).len(), 1);
    // Chinese and Japanese wrap between characters: their lines join without a space. Korean
    // spaces its words, so its lines join with one.
    let zh = ("本合同自双方签字之日起生效，有效期", "为一年，期满前一个月双方协商续签事宜");
    assert_eq!(word_texts(vec![first(zh.0), second(zh.1)]), [format!("{}{}", zh.0, zh.1)]);
    assert_eq!(
        word_texts(vec![first("この契約は双方が署名した日から"), second("一年間有効とする")]),
        ["この契約は双方が署名した日から一年間有効とする"]
    );
    assert_eq!(word_texts(vec![first("임차인은 방과 계단을 깨끗하게"), second("유지합니다")]), ["임차인은 방과 계단을 깨끗하게 유지합니다"]);
    let heading = |b: Block| Block { bold: true, ..b };
    for (why, blocks) in [
        ("a sentence ends", vec![first(&format!("{full}.")), second(next)]),
        ("a sentence ends in quotes", vec![first("Страните се договориха „за срок от една година.“"), second(next)]),
        ("a Chinese sentence ends", vec![first("本合同自双方签字之日起生效。"), second(zh.1)]),
        ("a Japanese sentence ends in quotes", vec![first("「この契約は一年間有効ですか？」"), second("双方が署名した日から")]),
        ("the line ends short", vec![line(next, 72.0, 240.0, 700.0), line(full, 72.0, 540.0, 686.0)]),
        ("paragraph space", vec![first(full), line(next, 72.0, 240.0, 676.0)]),
        ("an indent", vec![first(full), line(next, 90.0, 258.0, 686.0)]),
        ("a larger size", vec![first(full), Block { size: 12.0, ..second(next) }]),
        ("a numbered item", vec![first(full), second("2. The tenant pays the rent")]),
        ("a lettered item", vec![first(full), second("а) поддръжка на сървърите")]),
        ("a bulleted item", vec![first(full), second("• the stairs")]),
        ("a heading below", vec![first(full), heading(second("Rent and deposit"))]),
        ("a heading above", vec![heading(first("Obligations of the tenant")), second(next)]),
    ] {
        assert_eq!(word_texts(blocks).len(), 2, "{why}");
    }
}

/// Two columns of text, the right one set half a line lower: a full line in one column never runs
/// on into the line of the other just below it, though the right column's lines reach the page's
/// right edge and the left column's start at its left.
#[test]
fn a_line_never_runs_on_into_the_other_column() {
    let left = ["The tenant keeps the rooms and the", "stairs clean and in good repair for", "the whole of the term of the lease"];
    let right = ["The landlord keeps the roof and the", "outer walls sound and dry for the", "whole of each year of the lease too"];
    let mut blocks = Vec::new();
    for (n, (l, r)) in left.iter().zip(right).enumerate() {
        let y = 700.0 - 14.0 * n as f64;
        blocks.push(line(l, 72.0, 290.0, y));
        blocks.push(line(r, 322.0, 540.0, y - 7.0));
    }
    let paragraphs = word_texts(blocks);
    for line in left.iter().chain(&right) {
        assert!(paragraphs.iter().any(|p| p.contains(line)), "{line}: {paragraphs:?}");
    }
    for p in &paragraphs {
        assert!(!(left.iter().any(|l| p.contains(l)) && right.iter().any(|r| p.contains(r))), "{p:?} mixes the columns: {paragraphs:?}");
    }
}

/// A poem quoted between paragraphs keeps its lines: they stop well short of the right edge the
/// prose around it reaches, so none of them is a full line that wraps.
#[test]
fn a_poem_keeps_its_lines() {
    let poem = [
        "The kettle sings beside the door",
        "the cat is curled upon the chair",
        "and rain runs down the window glass",
        "while evening settles on the stair",
    ];
    let prose = "The tenant may read aloud in the shared garden on summer evenings, as in the verse below";
    let mut blocks = vec![line(prose, 72.0, 540.0, 720.0)];
    for (n, (t, end)) in poem.iter().zip([236.0, 230.0, 248.0, 232.0]).enumerate() {
        blocks.push(line(t, 90.0, end, 696.0 - 14.0 * n as f64));
    }
    let mut expected = vec![prose];
    expected.extend(poem);
    assert_eq!(word_texts(blocks), expected);
}

#[test]
fn list_items_are_told_from_text() {
    for item in ["• item", "\u{F0B7} item", "- item", "\u{2013} item", "* item", "1. Term", "12) Rent", "3.", "a) rooms", "а) стаи"] {
        assert!(list_item(item), "{item}");
    }
    for text in ["1.5 kg of", "2026. Year", "i.e. this", "т.е. така", "38 rooms", "Rent 12)", "1234) many", ""] {
        assert!(!list_item(text), "{text}");
    }
}

/// Wrapped lines join on hostile boxes and sizes without a panic, and never lose a line's text.
#[test]
fn joining_lines_survives_hostile_boxes() {
    let mut blocks = Vec::new();
    for (i, v) in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 0.0, 1e300].into_iter().enumerate() {
        let y = 700.0 - 14.0 * i as f64;
        blocks.push(Block { size: v, ..line(&format!("size {i}"), 72.0, 540.0, y) });
        blocks.push(Block { rect: [v, y, 540.0, y + 12.0], ..line(&format!("left {i}"), 72.0, 540.0, y) });
        blocks.push(Block { rect: [72.0, v, v, y + 12.0], ..line(&format!("box {i}"), 72.0, 540.0, y) });
        blocks.push(Block { rotation: v, ..line(&format!("turn {i}"), 72.0, 540.0, y) });
    }
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let outputs = [
        html(std::slice::from_ref(&p), "Hostile"),
        rtf(std::slice::from_ref(&p)),
        part(&pptx(std::slice::from_ref(&p), "Hostile"), "ppt/slides/slide1.xml"),
        word_texts(p.blocks.clone()).concat(),
    ];
    for output in outputs {
        for b in &p.blocks {
            assert!(output.contains(&b.text), "{} was lost", b.text);
        }
    }
}

/// A bulleted list as Word and LibreOffice draw one: each bullet a block of its own in a symbol
/// font, a tab stop before its item's text, between a lead-in line and the next paragraph.
fn bulleted_list(bullet: &str) -> Vec<Block> {
    let mut blocks = vec![line("The tenant looks after:", 72.0, 180.0, 700.0)];
    for (n, (text, end)) in
        [("the stairs and the landing;", 230.0), ("the shared yard and its gate;", 240.0), ("the bins, every week.", 200.0)].into_iter().enumerate()
    {
        let y = 686.0 - 14.0 * n as f64;
        blocks.push(line(bullet, 90.0, 94.6, y));
        blocks.push(line(text, 108.0, end, y));
    }
    blocks.push(line("Rent is paid monthly in advance.", 72.0, 230.0, 630.0));
    blocks
}

/// A bulleted list whose bullets are blocks of their own is one paragraph per item, each item's
/// text after its bullet, in every format: not a two-column table of bullets and text. The
/// Symbol and Wingdings bullets Word writes count, and so does a dash that opens its line.
#[test]
fn a_bulleted_list_is_paragraphs_not_a_table() {
    for bullet in ["•", "\u{F0B7}", "\u{F0A7}", "\u{2013}"] {
        let p = Page { width: 612.0, height: 792.0, blocks: bulleted_list(bullet), ..Page::default() };
        let (found, _) = tables(&p.blocks, &[]);
        assert!(found.is_empty(), "{bullet}: {found:?}");
        let texts = ["the stairs and the landing;", "the shared yard and its gate;", "the bins, every week."];
        // Word: the bullet is the list's label, not text.
        let mut expected = vec!["The tenant looks after:".to_string()];
        expected.extend(texts.iter().map(|t| t.to_string()));
        expected.push("Rent is paid monthly in advance.".into());
        assert_eq!(word_texts(p.blocks.clone()), expected, "{bullet}");
        // Elsewhere it is text: a symbol font's private-use bullet as its Unicode character.
        let shown: String = bullet.chars().map(crate::flow::bullet_char).collect();
        let items = texts.map(|t| format!("{shown} {t}"));
        let h = html(std::slice::from_ref(&p), "List");
        assert!(!h.contains("<table>") && items.iter().all(|i| h.contains(&format!("<p>{i}</p>"))), "{bullet}: {h}");
        assert!(!rtf(std::slice::from_ref(&p)).contains("\\trowd"), "{bullet}");
        let s = part(&pptx(std::slice::from_ref(&p), "List"), "ppt/slides/slide1.xml");
        assert!(!s.contains("<a:tbl>"), "{bullet}: {s}");
    }
}

/// A bulleted paragraph is an item of a Word list (`w:numPr`) in the List Paragraph style: the
/// bullet is the list's label, never a private-use character only a symbol font draws, and the
/// item hangs as the PDF has it (bullet at 90 pt, text at 108 pt).
#[test]
fn bulleted_paragraphs_are_word_list_items() {
    for (bullet, label) in [("\u{F0B7}", "•"), ("\u{F0A7}", "▪"), ("•", "•"), ("\u{2013}", "\u{2013}")] {
        let p = Page { width: 612.0, height: 792.0, blocks: bulleted_list(bullet), ..Page::default() };
        let d = docx(std::slice::from_ref(&p), "List");
        let xml = part(&d, "word/document.xml");
        assert_eq!(xml.matches("<w:numPr>").count(), 3, "{bullet}: {xml}");
        assert_eq!(xml.matches("<w:pStyle w:val=\"ListParagraph\"/>").count(), 3, "{bullet}");
        assert_eq!(xml.matches("w:hanging=\"360\"").count(), 3, "{bullet}: {xml}");
        assert!(!xml.chars().any(|c| ('\u{E000}'..='\u{F8FF}').contains(&c)), "{bullet}: a private-use character is left");
        let numbering = part(&d, "word/numbering.xml");
        assert!(numbering.contains(&format!("<w:lvlText w:val=\"{label}\"/>")), "{bullet}: {numbering}");
        let styles = part(&d, "word/styles.xml");
        assert!(styles.contains("w:styleId=\"ListParagraph\"") && styles.contains("<w:contextualSpacing/>"), "{styles}");
    }
}

/// No paragraph keeps Word's widow and orphan control: the PDF ends a column where it ends it,
/// and Word moving a lone first or last line on would run the column, and the page, long.
#[test]
fn paragraphs_break_across_columns_where_the_pdf_does() {
    let mut blocks = bulleted_list("•");
    blocks.push(block("A heading", 72.0, 740.0, 200.0, 752.0));
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let doc = craft_docx::read(&docx(std::slice::from_ref(&p), "Columns")).unwrap();
    let paras = body_paragraphs(&doc);
    assert!(!paras.is_empty());
    for para in paras {
        assert!(!doc.styles.resolve_para(&para.props).widow_control, "{:?} keeps widow control", para.plain_text());
    }
}

/// A bullet written in front of its text in one run (`• Item`) makes a list item too, its text
/// without the bullet.
#[test]
fn a_bullet_in_front_of_its_text_is_a_word_list_item() {
    let blocks = vec![
        line("The tenant looks after:", 72.0, 180.0, 700.0),
        line("• the stairs and the landing;", 90.0, 240.0, 686.0),
        line("• the bins, every week.", 90.0, 210.0, 672.0),
    ];
    assert_eq!(word_texts(blocks.clone()), ["The tenant looks after:", "the stairs and the landing;", "the bins, every week."]);
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let xml = part(&docx(&[p], "List"), "word/document.xml");
    assert_eq!(xml.matches("<w:numPr>").count(), 2, "{xml}");
}

/// A dash in a table row stands for "none": it is a cell like the others, not a bullet, so the
/// table keeps all its rows.
#[test]
fn a_dash_in_a_table_row_stays_a_cell() {
    let mut blocks = Vec::new();
    for (n, (name, first, second)) in [("Apples", "\u{2013}", "5"), ("Pears", "3", "4"), ("Plums", "2", "6")].into_iter().enumerate() {
        let y = 700.0 - 14.0 * n as f64;
        blocks.push(line(name, 72.0, 110.0, y));
        blocks.push(line(first, 200.0, 205.0, y));
        blocks.push(line(second, 225.0, 230.0, y));
    }
    let (found, consumed) = tables(&blocks, &[]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].rows.len(), 3, "{found:?}");
    assert!(consumed.iter().all(|used| *used), "{consumed:?}");
}

/// A bullet is never a table cell, even when its items carry a second column such as an amount:
/// every item is a list item (its bullet the list's label) with its text.
#[test]
fn a_bullet_is_never_a_table_cell() {
    let mut blocks = Vec::new();
    for (n, (item, amount)) in [("apples", "5 kg"), ("pears", "4 kg"), ("plums", "2 kg")].into_iter().enumerate() {
        let y = 700.0 - 14.0 * n as f64;
        blocks.push(line("•", 90.0, 94.6, y));
        blocks.push(line(item, 108.0, 140.0, y));
        blocks.push(line(amount, 300.0, 325.0, y));
    }
    let (found, _) = tables(&blocks, &[]);
    assert!(found.iter().flat_map(|t| &t.rows).flatten().all(|cell| cell.text != "•"), "{found:?}");
    let items = word_list_items(blocks);
    for item in ["apples", "pears", "plums"] {
        assert!(items.iter().any(|p| p.starts_with(item)), "{item}: {items:?}");
    }
}

/// Every item of a long list keeps its bullet, though all the items' texts start at one tab stop.
#[test]
fn a_long_bulleted_list_keeps_every_bullet_with_its_item() {
    let mut blocks = Vec::new();
    for n in 0..150 {
        let y = 2200.0 - 14.0 * f64::from(n);
        blocks.push(line("\u{F0B7}", 90.0, 94.6, y));
        blocks.push(line(&format!("item {n};"), 108.0, 160.0, y));
    }
    let (found, _) = tables(&blocks, &[]);
    assert!(found.is_empty(), "{found:?}");
    let items = word_list_items(blocks);
    assert_eq!(items.len(), 150, "{items:?}");
    assert!(items.iter().enumerate().all(|(n, p)| *p == format!("item {n};")), "{items:?}");
}

/// A numbered list whose items are set like paragraphs: each label a tab in from the column's
/// edge, its text a tab further, and the item's next lines back at the edge, so the text's box
/// starts left of its own first line. Each label stays with its item, an item of one row in the
/// same list keeps its label too, and an item that ends mid-sentence does not run on into the next.
fn wrapped_label_list() -> Vec<Block> {
    // An item: its label, and its text over `rows` rows (the first after the label).
    let item = |label: &str, text: &str, rows: usize, top: f64| {
        let rows: Vec<[f64; 4]> = (0..rows)
            .map(|k| if k == 0 { [433.0, top - 11.0, 572.0, top] } else { [406.0, top - 11.0 - 11.5 * k as f64, 560.0, top - 11.5 * k as f64] })
            .collect();
        let bottom = rows.last().map_or(top - 11.0, |r| r[1]);
        let x0 = if rows.len() > 1 { 406.0 } else { 433.0 };
        [
            Block { size: 10.0, ..block(label, 418.0, top - 11.0, 425.5, top) },
            Block { size: 10.0, row_boxes: rows, ..block(text, x0, bottom, 572.0, top) },
        ]
    };
    let mut blocks = vec![Block { size: 10.0, ..block("Who may claim:", 406.0, 689.0, 520.0, 700.0) }];
    blocks.extend(item("1.", "Any person you claim as a dependent on the return.", 2, 686.0));
    blocks.extend(item("a.", "Your child whom you claim under the rule for parents.", 2, 660.0));
    blocks.extend(item("b.", "Any person who lived with you all year, or", 1, 634.0));
    blocks.extend(item("c.", "Any person you claimed under a multiple support agreement.", 2, 620.0));
    blocks.extend(item("2.", "Your unmarried child who is not your dependent here.", 2, 594.0));
    blocks
}

#[test]
fn a_list_label_stays_with_its_item_that_wraps_back_under_it() {
    let texts = word_texts(wrapped_label_list());
    for label in ["1.", "a.", "b.", "c.", "2."] {
        assert!(!texts.iter().any(|t| t.trim() == label), "{label} is a paragraph of its own: {texts:?}");
    }
    assert!(texts.iter().any(|t| t.starts_with("a.") && t.contains("Your child")), "{texts:?}");
    // An item that ends mid-sentence ends before the next item's label.
    assert!(texts.iter().any(|t| t.starts_with("b.") && t.ends_with("all year, or")), "{texts:?}");
    assert!(texts.iter().any(|t| t.starts_with("c.") && t.contains("multiple support")), "{texts:?}");
}

/// A Word list item whose lines wrap back under its label, as the PDF sets it, indents its first
/// line to the label and its other lines not at all, instead of hanging every line after the
/// label: Word would set its lines narrower than the PDF does.
#[test]
fn a_list_item_that_wraps_back_under_its_label_indents_its_first_line() {
    let mut blocks = wrapped_label_list();
    blocks.push(Block { size: 10.0, ..block("•", 418.0, 563.0, 423.0, 574.0) });
    blocks.push(Block {
        size: 10.0,
        row_boxes: vec![[433.0, 563.0, 572.0, 574.0], [406.0, 551.5, 560.0, 562.5]],
        ..block("You lived apart from your spouse for the last six months of the year.", 406.0, 551.5, 572.0, 574.0)
    });
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let xml = part(&docx(&[p], "Lines"), "word/document.xml");
    let items: Vec<&str> = xml.split("<w:p>").filter(|p| p.contains("<w:numPr>")).collect();
    assert!(items.len() >= 2, "a numbered and a bulleted item: {xml}");
    for item in items {
        assert!(!item.contains("w:hanging"), "{item}");
        assert!(item.contains("w:firstLine"), "{item}");
        assert!(item.contains("<w:tab "), "a tab takes the text past the label: {item}");
    }
}

/// List items keep the space the PDF sets between them. List Paragraph's contextual spacing
/// (ECMA-376 Part 1 §17.3.1.9) drops the space between paragraphs of one style, so an item spaced
/// from the one before turns it off.
#[test]
fn list_items_keep_the_space_the_pdf_sets_between_them() {
    let size = 10.0;
    let item = |text: &str, top: f64| {
        let rows = vec![[108.0, top - size, 400.0, top], [108.0, top - 12.0 - size, 300.0, top - 12.0]];
        [
            Block { size, ..block("\u{2022}", 90.0, top - size, 94.6, top) },
            Block { size, row_boxes: rows, ..block(text, 108.0, top - 12.0 - size, 400.0, top) },
        ]
    };
    let mut blocks = vec![Block { size, ..block("The tenant looks after these parts of the building:", 72.0, 690.0, 400.0, 700.0) }];
    // Two-row items, rows 12 pt apart, each item's first row 30 pt below the one before: 6 pt between.
    let texts = [
        "the stairs and the landing, which are swept every week by the tenant;",
        "the shared yard and its gate, which is locked every night by the tenant;",
        "the bins, which are put out on the street every week by the tenant.",
    ];
    for (k, text) in texts.into_iter().enumerate() {
        blocks.extend(item(text, 680.0 - 30.0 * k as f64));
    }
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let xml = part(&docx(&[p], "List"), "word/document.xml");
    let items: Vec<&str> = xml.split("<w:p>").filter(|p| p.contains("<w:numPr>")).collect();
    assert_eq!(items.len(), 3, "{xml}");
    for item in items.iter().skip(1) {
        assert!(item.contains("w:before=\"120\""), "6 pt before: {item}");
        assert!(item.contains("<w:contextualSpacing w:val=\"0\"/>"), "{item}");
    }
}

/// A list item whose label and text the PDF writes in one run, its lines wrapping back to the
/// label, keeps them there: the label on the first line, a tab stop taking the text past it, and
/// the other lines at the label's edge, not hung at the text, which would set each of them
/// narrower than the PDF does.
#[test]
fn a_list_item_whose_lines_wrap_back_to_its_label_keeps_them_there() {
    let rows = vec![[85.0, 689.0, 380.0, 700.0], [85.0, 677.0, 380.0, 688.0], [85.0, 665.0, 200.0, 676.0]];
    let text =
        "a)  sixty years of age and thirty-five years of contribution, if a man, and fifty-five years of age and thirty of contribution, if a woman;";
    let item = Block { size: 11.0, row_boxes: rows, ..block(text, 85.0, 665.0, 380.0, 700.0) };
    let intro = Block { size: 11.0, ..block("The servant retires:", 85.0, 703.0, 190.0, 714.0) };
    let p = Page { width: 612.0, height: 792.0, blocks: vec![intro, item], ..Page::default() };
    let xml = part(&docx(&[p], "Lines"), "word/document.xml");
    let item = xml.split("<w:p>").find(|p| p.contains("<w:numPr>")).unwrap_or_default();
    assert!(!item.contains("w:hanging"), "{item}");
    assert!(item.contains("<w:tab "), "a tab takes the text past the label: {item}");
}

/// The texts of the Word list items `blocks` export to, in order.
fn word_list_items(blocks: Vec<Block>) -> Vec<String> {
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let xml = part(&docx(&[p], "Lines"), "word/document.xml");
    xml.split("<w:p>")
        .filter(|p| p.contains("<w:numPr>"))
        .map(|p| word_paragraphs(&format!("<w:p>{p}")).into_iter().flatten().map(|(t, _)| t).collect())
        .collect()
}

#[test]
fn shared_base64_keeps_padded_unwrapped_export_bytes() {
    for (input, expected) in
        [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")]
    {
        assert_eq!(base64(input.as_bytes()), expected);
    }
    assert_eq!(base64(&[251, 255, 255]), "+///");
    let encoded = base64(&[255; 256]);
    assert_eq!(encoded.len(), 344);
    assert!(!encoded.contains(['\r', '\n']));
    assert!(encoded.ends_with("/w=="));
}

/// Each place a picture is drawn embeds it whole in the HTML, so the places count against the
/// media limits: past them, pictures are left out instead of multiplying one into gigabytes.
#[test]
fn html_bounds_the_pictures_it_embeds() {
    let mut p = page();
    let one = p.images[0].clone();
    p.images = std::iter::repeat_n(one, MAX_MEDIA + 10).collect();
    for h in [html(std::slice::from_ref(&p), "Report"), html_simple(std::slice::from_ref(&p), "Report")] {
        assert_eq!(h.matches("<img").count(), MAX_MEDIA);
    }
}

/// RTF keeps a page's pictures, inline where they sit in the reading order (it left them out).
#[test]
fn rtf_keeps_pictures() {
    let r = rtf(&[page()]);
    assert!(r.contains(r"\pngblip"), "{r}");
    let doc = craft_rtf::doc::import(r.as_bytes()).unwrap();
    let pictures = doc
        .body
        .iter()
        .filter_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p) } else { None })
        .flat_map(|p| &p.objects)
        .filter(|o| matches!(o, craft_wordmodel::InlineObject::Image { .. }))
        .count();
    assert_eq!(pictures, 1, "{r}");
}

/// Headings are Word's Heading 1 and 2 styles, which a word processor shows in its outline.
#[test]
fn rtf_headings_have_heading_styles() {
    let r = rtf(&[page()]);
    let doc = craft_rtf::doc::import(r.as_bytes()).unwrap();
    let heading = doc.body.iter().find_map(|b| match &**b {
        craft_wordmodel::Block::Para(p) if p.plain_text() == "Annual Report" => Some(p.props.style.clone()),
        _ => None,
    });
    let style = heading.flatten().and_then(|id| doc.styles.styles.iter().find(|s| s.id == id).map(|s| s.para.outline_level));
    assert_eq!(style, Some(Some(0)), "Annual Report is a level 1 heading: {r}");
}

/// The document's title goes into the RTF's information group, and PdfCraft is named as the
/// application that wrote it.
#[test]
fn rtf_names_the_title_and_pdfcraft() {
    let r = crate::rtf_with_title(&[page()], "Annual Report");
    assert_eq!(craft_rtf::doc::import(r.as_bytes()).unwrap().core.title, "Annual Report", "{r}");
    assert!(r.contains(r"{\*\generator PdfCraft;}") && !r.contains("WordCraft"), "{r}");
}

/// Two tables one under the other stay two tables: in RTF, rows that follow each other are one
/// table, so a paragraph keeps them apart.
#[test]
fn rtf_keeps_tables_that_touch_apart() {
    // Two grids on one page with nothing between them.
    let mut one = table_page();
    one.blocks.retain(|b| !b.text.starts_with("Notes"));
    let mut lower = one.blocks.clone();
    for b in &mut lower {
        b.rect[1] -= 300.0;
        b.rect[3] -= 300.0;
    }
    one.blocks.extend(lower);
    let r = rtf(std::slice::from_ref(&one));
    let (found, _) = tables(&one.blocks, &one.rules);
    assert_eq!(found.len(), 2, "the page has two grids");
    let read = craft_rtf::doc::import(r.as_bytes()).unwrap().body.iter().filter(|b| matches!(&***b, craft_wordmodel::Block::Table(_))).count();
    assert_eq!(read, 2, "{r}");
}

/// A hard line ending in the text (LF, CR or CRLF) is a line break inside its paragraph or table
/// cell, which RTF readers keep (storytold/pdfcraft#4723, by KyleKassen): they ignore a bare line
/// ending as whitespace.
#[test]
fn rtf_keeps_hard_line_breaks_in_paragraphs_and_cells() {
    let mut paragraph = page();
    paragraph.blocks.truncate(1);
    paragraph.blocks[0].text = "First\nSecond\r\nThird\rFourth".into();
    paragraph.blocks[0].italic = true;
    paragraph.images.clear();
    let r = rtf(&[paragraph]);
    let texts: Vec<String> = rtf_sections(&r).into_iter().flat_map(|s| s.1).collect();
    assert_eq!(texts, ["First\nSecond\nThird\nFourth"], "one paragraph, four lines: {r}");

    let mut table = table_page();
    table.blocks[0].text = "Meter\nnumber".into();
    table.blocks[4].text = "kWh\r\nunit".into();
    let r = rtf(&[table]);
    let back = craft_rtf::read(r.as_bytes()).unwrap();
    let cells: Vec<String> = back
        .blocks
        .iter()
        .filter_map(|b| if let craft_rtf::Block::Table(t) = b { Some(t) } else { None })
        .flat_map(|t| t.rows.iter().flatten())
        .map(|c| c.paras.iter().map(|p| p.text()).collect())
        .collect();
    assert!(cells.contains(&"Meter\nnumber".to_string()) && cells.contains(&"kWh\nunit".to_string()), "{cells:?}");
}

/// The Word export names PdfCraft as its application, its body font (Arial) in a font table that
/// says it is a sans-serif, so a reader without it draws a like face.
#[test]
fn word_names_pdfcraft_and_its_fonts() {
    let zip = docx(&[page()], "Report");
    assert!(part(&zip, "docProps/app.xml").contains("<Application>PdfCraft</Application>"));
    let fonts = part(&zip, "word/fontTable.xml");
    assert!(fonts.contains(r#"<w:font w:name="Arial"><w:family w:val="swiss"/>"#), "{fonts}");
    assert_eq!(craft_docx::read(&zip).unwrap().styles.default_chr.font.as_deref(), Some("Arial"));
}

/// A positioned page's text boxes have a VML fallback, which Word 2007 reads (it refuses a Word
/// 2010 shape on its own).
#[test]
fn word_text_boxes_have_a_fallback_for_word_2007() {
    let mut p = table_page();
    p.blocks[0].rotation = 45.0;
    let xml = part(&docx(&[p], "Rotated"), "word/document.xml");
    let boxes = xml.matches("<wps:txbx>").count();
    assert!(boxes > 0, "{xml}");
    assert_eq!(xml.matches("<mc:Fallback>").count(), boxes, "{xml}");
    assert!(xml.contains("<v:textbox"), "{xml}");
}

/// Rotated text is one text box turned with it, at least as wide as the text's run, not a column of
/// letters: the W-4 draft's "DRAFT — DO NOT FILE" down its margin.
#[test]
fn word_rotated_text_is_a_turned_line() {
    let mut p = page();
    p.blocks.push(Block {
        row_boxes: Vec::new(),
        row_words: Vec::new(),
        row_natural: Vec::new(),
        tag_level: None,
        cell: None,
        rows: Vec::new(),
        element: None,
        font: String::new(),
        text: "DRAFT — DO NOT FILE".into(),
        // Running up the left margin: 11 pt text turned a quarter, so its box is tall and narrow.
        rect: [20.0, 200.0, 31.0, 330.0],
        size: 11.0,
        bold: false,
        italic: false,
        color: [0.0; 3],
        rotation: 90.0,
        space_around: [false; 2],
    });
    let doc = craft_docx::read(&docx(&[p], "Draft")).unwrap();
    let objects = body_objects(&doc);
    let draft = objects.iter().copied().find(|o| shape_text(&doc, o) == "DRAFT — DO NOT FILE").expect("the margin text");
    let craft_wordmodel::InlineObject::Shape { w, h, float, .. } = draft else { panic!("not a shape") };
    assert!((float.rot - 270.0).abs() < 0.01, "{}", float.rot);
    assert!(*w >= 130.0 - 0.5 && (*h - 11.0).abs() < 0.5, "unturned, it is a line: {w} x {h}");
    // Room past both ends keeps the box's centre, about which it turns, at the run's.
    assert!((float.x + *w / 2.0 - 25.5).abs() < 0.5, "{} + {w} / 2", float.x);
}

/// A line break or a tab inside a block's text stays one in its Word paragraph, in a table cell
/// too (storytold/pdfcraft#5112 by KyleKassen made Word export write them).
#[test]
fn word_keeps_line_breaks_and_tabs_inside_paragraphs_and_cells() {
    let mut p = page();
    p.blocks.truncate(1);
    p.blocks[0].text = "First\nSecond\r\nThird\tafter a tab".into();
    p.images.clear();
    let doc = craft_docx::read(&docx(&[p], "Breaks")).unwrap();
    let texts: Vec<String> = body_paragraphs(&doc).iter().map(|p| p.plain_text()).filter(|t| !t.is_empty()).collect();
    assert_eq!(texts, ["First\nSecond\nThird\tafter a tab"]);

    let mut t = table_page();
    t.blocks[0].text = "Meter\nnumber".into();
    t.blocks[4].text = "kWh\tunit".into();
    let tables = docx_tables(&docx(&[t], "Breaks"));
    let cells: Vec<String> = tables
        .iter()
        .flat_map(|t| t.rows.iter().flat_map(|r| &r.cells))
        .map(|c| c.blocks.iter().filter_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p.plain_text()) } else { None }).collect())
        .collect();
    assert!(cells.contains(&"Meter\nnumber".to_string()) && cells.contains(&"kWh\tunit".to_string()), "{cells:?}");
}

#[test]
fn checked_rtf_reports_omitted_pictures_once_per_page_without_dropping_text() {
    let mut first = page();
    first.images[0].rotation = f64::NAN;
    first.images.push(first.images[0].clone());
    let clean = page();
    let mut third = first.clone();
    third.blocks[0].text = "Surviving last-page text".into();
    let pages = [first, clean, third];
    let (output, omitted) = crate::rtf_with_title_checked(&pages, "Partial");
    assert_eq!(omitted, [0, 2]);
    assert!(output.contains("Surviving last-page text"));
    assert_eq!(output, crate::rtf_with_title(&pages, "Partial"));
}

/// A Tagged PDF's table (`Table` > `TR` > `TD`) is a Word table even where its layout alone
/// would not make one: two columns, two rows and no ruled lines. A cell's two paragraphs are
/// one cell, and a cell as wide as the table spans both columns.
#[test]
fn a_tagged_table_is_a_table_whatever_its_layout() {
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    let blocks = vec![
        Block { cell: tag(10, 100), ..block("Prepared for", 72.0, 700.0, 400.0, 712.0) },
        Block { cell: tag(11, 101), ..block("Name", 72.0, 680.0, 120.0, 692.0) },
        Block { cell: tag(11, 102), ..block("Address line 1", 250.0, 680.0, 400.0, 692.0) },
        Block { cell: tag(11, 102), ..block("Address line 2", 250.0, 666.0, 380.0, 678.0) },
        block("A paragraph after the table.", 72.0, 600.0, 400.0, 612.0),
    ];
    let (found, consumed) = tables(&blocks, &[]);
    assert_eq!(found.len(), 1, "{found:?}");
    let t = &found[0];
    assert_eq!(t.cols.len(), 2);
    let text = |r: usize| t.rows[r].iter().map(|c| (c.text.as_str(), c.span)).collect::<Vec<_>>();
    assert_eq!(text(0), [("Prepared for", 2)]);
    assert_eq!(text(1), [("Name", 1), ("Address line 1\nAddress line 2", 1)]);
    assert_eq!(consumed, [true, true, true, true, false]);
    let page = Page {
        rule_widths: Vec::new(),
        rule_colors: Vec::new(),
        paths: Vec::new(),
        fills: Vec::new(),
        width: 612.0,
        height: 792.0,
        blocks,
        images: Vec::new(),
        background: None,
        rules: Vec::new(),
    };
    assert_eq!(docx_tables(&docx(&[page], "Tagged")).len(), 1);
}

/// What a page sets between two rows of a table without being one of its cells (a flow chart's
/// "AND" between its boxes, a picture) is read where it stands: the table ends above it and
/// goes on below. Text beside the table, outside its width, parts nothing.
#[test]
fn an_item_between_two_rows_of_a_table_stands_between_its_parts() {
    use crate::layout::{Item, items};
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    for size in [9.0, 12.0] {
        let pitch = 6.0 * size;
        let row = |k: u32| {
            let top = 700.0 - pitch * f64::from(k);
            [
                Block { size, cell: tag(k, 10 * k), ..block(&format!("Condition {k}"), 72.0, top - size, 200.0, top) },
                Block { size, cell: tag(k, 10 * k + 1), ..block(&format!("What it means {k}"), 250.0, top - size, 400.0, top) },
            ]
        };
        let mut blocks: Vec<Block> = (0..4).flat_map(row).collect();
        // Between the second and third rows, across the table.
        let gap = 700.0 - pitch * 1.5;
        blocks.push(Block { size, ..block("AND", 220.0, gap - size / 2.0, 250.0, gap + size / 2.0) });
        // Beside the table, right of it, level with the gap between the last two.
        blocks
            .push(Block { size, ..block("A note in the margin.", 450.0, 700.0 - pitch * 2.5 - size / 2.0, 560.0, 700.0 - pitch * 2.5 + size / 2.0) });
        let gap = 700.0 - pitch * 0.5;
        let image = Image {
            ext: "png",
            bytes: b"\x89PNG\r\n\x1a\n".as_slice().into(),
            rect: [100.0, gap - size, 140.0, gap + size],
            size: [40.0, 2.0 * size],
            rotation: 0.0,
        };
        let page = Page { width: 612.0, height: 792.0, blocks, images: vec![image], ..Page::default() };
        let kinds: Vec<String> = items(std::slice::from_ref(&page), &crate::flow::Words::default())
            .iter()
            .map(|it| match it {
                Item::Table(t) => format!("table of {}", t.rows.len()),
                Item::Img(_) => "picture".into(),
                Item::Para(runs, _) => runs.iter().map(|r| r.text.as_str()).collect(),
                _ => "other".into(),
            })
            .collect();
        let tables: Vec<&String> = kinds.iter().filter(|k| k.starts_with("table")).collect();
        assert_eq!(tables, ["table of 1", "table of 1", "table of 2"], "{size}: {kinds:?}");
        let at = |k: &str| kinds.iter().position(|x| x == k);
        let (Some(picture), Some(and)) = (at("picture"), at("AND")) else { panic!("{size}: {kinds:?}") };
        assert!(
            kinds.get(picture - 1).is_some_and(|k| k.starts_with("table")) && kinds.get(picture + 1).is_some_and(|k| k.starts_with("table")),
            "{size}: {kinds:?}"
        );
        assert!(
            kinds.get(and - 1).is_some_and(|k| k.starts_with("table")) && kinds.get(and + 1).is_some_and(|k| k.starts_with("table")),
            "{size}: {kinds:?}"
        );
    }
}

/// A picture behind a table (a page's background, a watermark across the page, a box drawn
/// under the whole table) is not between its rows, though its middle falls in the gap between
/// two of them: the table stays whole.
#[test]
fn a_picture_behind_a_table_leaves_it_whole() {
    use crate::layout::{Item, items};
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    for size in [9.0, 12.0] {
        let pitch = 6.0 * size;
        let row = |k: u32| {
            let top = 700.0 - pitch * f64::from(k);
            [
                Block { size, cell: tag(k, 10 * k), ..block(&format!("Condition {k}"), 72.0, top - size, 200.0, top) },
                Block { size, cell: tag(k, 10 * k + 1), ..block(&format!("What it means {k}"), 250.0, top - size, 400.0, top) },
            ]
        };
        let blocks: Vec<Block> = (0..4).flat_map(row).collect();
        let image = |rect: [f64; 4]| Image {
            ext: "png",
            bytes: b"\x89PNG\r\n\x1a\n".as_slice().into(),
            rect,
            size: [rect[2] - rect[0], rect[3] - rect[1]],
            rotation: 0.0,
        };
        // Each picture's middle is in the gap between the second and third rows.
        let gap = 700.0 - pitch * 1.5 - size / 2.0;
        let behind = [
            // A watermark across the page, wider than the table.
            image([0.0, gap - 150.0, 612.0, gap + 150.0]),
            // A box drawn under the whole table.
            image([70.0, 700.0 - 3.0 * pitch - size - 2.0, 402.0, 702.0]),
        ];
        for im in behind {
            let page = Page { width: 612.0, height: 792.0, blocks: blocks.clone(), images: vec![im], ..Page::default() };
            let tables: Vec<usize> = items(std::slice::from_ref(&page), &crate::flow::Words::default())
                .iter()
                .filter_map(|it| match it {
                    Item::Table(t) => Some(t.rows.len()),
                    _ => None,
                })
                .collect();
            assert_eq!(tables, [4], "{size}: {:?}", page.images.first().map(|im| im.rect));
        }
    }
}

/// Two tables one under the other stay two tables, kept apart by a paragraph with no text,
/// which takes next to no room (a line exactly 1 pt tall) rather than a line of body text the page
/// does not have between them.
#[test]
fn the_paragraph_between_two_tables_takes_no_room() {
    use craft_wordmodel::props::LineSpacing;
    for size in [9.0, 14.0] {
        let tag = |table: u32, row: u32, cell: u32| Some(CellTag { table, row, cell, header: false, ..CellTag::default() });
        let mut blocks = Vec::new();
        for (table, top) in [(1u32, 700.0), (2, 700.0 - 6.0 * size)] {
            for row in 0..2u32 {
                let y = top - 2.0 * size * f64::from(row);
                blocks.push(Block {
                    size,
                    cell: tag(table, 10 * table + row, 100 * table + 10 * row),
                    ..block("Question", 72.0, y - size, 200.0, y)
                });
                blocks.push(Block {
                    size,
                    cell: tag(table, 10 * table + row, 100 * table + 10 * row + 1),
                    ..block("Answer", 250.0, y - size, 400.0, y)
                });
            }
        }
        let page = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
        let doc = craft_docx::read(&docx(&[page], "Tables")).unwrap();
        let kinds: Vec<&craft_wordmodel::Block> = doc.body.iter().map(|b| &**b).collect();
        let at = kinds.iter().position(|b| matches!(b, craft_wordmodel::Block::Table(_)));
        let Some(at) = at else { panic!("{size}: no table") };
        let (Some(craft_wordmodel::Block::Para(between)), Some(craft_wordmodel::Block::Table(_))) = (kinds.get(at + 1), kinds.get(at + 2)) else {
            panic!("{size}: two tables kept apart by a paragraph")
        };
        assert!(between.plain_text().is_empty(), "{size}");
        assert_eq!(between.props.line_spacing, Some(LineSpacing::Exactly(1.0)), "{size}: {:?}", between.props);
    }
}

/// A cell with no text, and a cell that pads a short row to the grid, are lines of the row's own
/// text: their paragraph marks take its size and they keep no space around them, so the row is
/// no taller than its text.
#[test]
fn empty_and_padding_cells_are_lines_of_their_rows_text() {
    for size in [7.5, 9.5] {
        let cell = |t: &str, x0: f64, top: f64| Cell { text: t.into(), size, span: 1, rect: [x0, top - size, x0 + 60.0, top], ..Cell::default() };
        let t = Table {
            rect: [72.0, 600.0, 400.0, 700.0],
            cols: vec![72.0, 200.0, 330.0],
            rows: vec![
                vec![cell("1.", 72.0, 700.0), cell("Enter the amount", 200.0, 700.0), cell("1.", 330.0, 700.0)],
                vec![cell("2.", 72.0, 680.0), Cell { text: String::new(), size: 11.0, span: 1, ..Cell::default() }],
            ],
            ruled: None,
        };
        let word = crate::as_word::table(&t);
        let row = &word.rows[1];
        assert_eq!(row.cells.len(), 3, "{size}");
        for c in row.cells.iter().skip(1) {
            let craft_wordmodel::Block::Para(p) = &*c.blocks[0] else { panic!("{size}: a paragraph") };
            assert!(p.plain_text().is_empty(), "{size}");
            assert_eq!(p.mark.size, Some(size as f32), "{size}: {:?}", p.mark);
            assert_eq!(p.props.space_after, Some(0.0), "{size}: {:?}", p.props);
        }
    }
}

/// A one-line cell beside a cell that wraps is spaced as a line, not at the row's pitch from top
/// to top, which is several lines: its text stays on the row's first line. Rows of one line set
/// solid keep their pitch.
#[test]
fn a_one_line_cell_beside_a_wrapped_one_keeps_a_lines_spacing() {
    use craft_wordmodel::props::LineSpacing;
    for size in [8.0, 9.5] {
        let cell = |t: &str, x0: f64, top: f64, lines: f64| Cell {
            text: t.into(),
            size,
            span: 1,
            rect: [x0, top - lines * size, x0 + 120.0, top],
            ..Cell::default()
        };
        // Lines set solid: each row's text box is a little taller than the pitch to the next.
        let pitch = 0.95 * size;
        let rows = vec![
            vec![cell("101", 72.0, 700.0, 1.0), cell("IRS services, outreach programs, and identity theft", 110.0, 700.0, 3.0)],
            vec![cell("102", 72.0, 700.0 - 3.0 * pitch, 1.0), cell("Tax assistance", 110.0, 700.0 - 3.0 * pitch, 1.0)],
            vec![cell("103", 72.0, 700.0 - 4.0 * pitch, 1.0), cell("Tax help", 110.0, 700.0 - 4.0 * pitch, 1.0)],
        ];
        let t = Table { rect: [72.0, 600.0, 230.0, 700.0], cols: vec![72.0, 110.0], rows, ruled: None };
        let word = crate::as_word::table(&t);
        let spacing = |r: usize| {
            let craft_wordmodel::Block::Para(p) = &*word.rows[r].cells[0].blocks[0] else { return None };
            p.props.line_spacing
        };
        let exactly = |v: Option<LineSpacing>, at: f64| matches!(v, Some(LineSpacing::Exactly(x)) if (f64::from(x) - at).abs() < 0.05);
        assert!(!exactly(spacing(0), 3.0 * pitch), "{size}: {:?}", spacing(0));
        assert!(exactly(spacing(1), pitch), "{size}: {:?}", spacing(1));
    }
}

/// A cell's lines keep the pitch the page sets them at, not the page's paragraphs': a flow
/// chart's boxes set their small text tighter than the body, and at the body's pitch each box,
/// and the table, would be taller than the PDF's. A cell of one line has no pitch of its own and
/// takes the page's.
#[test]
fn a_cells_lines_keep_their_own_pitch() {
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    // The body: 10 pt lines 12 pt apart.
    let row = |k: f64, top: f64, size: f64, pitch: f64| [72.0, top - k * pitch - size, 400.0, top - k * pitch];
    let body = Block {
        size: 10.0,
        row_boxes: (0..3).map(|k| row(f64::from(k), 740.0, 10.0, 12.0)).collect(),
        ..block("A body paragraph of three lines set at twelve points from one baseline to the next.", 72.0, 706.0, 400.0, 740.0)
    };
    // A cell of three 9 pt lines 9.5 pt apart, beside a cell of one line.
    let boxed = Block {
        size: 9.0,
        cell: tag(0, 1),
        row_boxes: (0..3).map(|k| [300.0, 600.0 - f64::from(k) * 9.5 - 9.0, 450.0, 600.0 - f64::from(k) * 9.5]).collect(),
        ..block("Did you receive a notice from the agency about this?", 300.0, 572.0, 450.0, 600.0)
    };
    let label = Block { size: 9.0, cell: tag(0, 0), ..block("Step 1", 72.0, 591.0, 120.0, 600.0) };
    let below = |c: u32, x0: f64| Block { size: 9.0, cell: tag(1, c), ..block("Yes", x0, 550.0, x0 + 20.0, 559.0) };
    let p = Page { width: 612.0, height: 792.0, blocks: vec![body, label, boxed, below(0, 72.0), below(1, 300.0)], ..Page::default() };
    let xml = part(&docx(&[p], "Cells"), "word/document.xml");
    let spacing = |start: &str| {
        let p = xml.split("<w:p>").find(|p| p.contains(start)).unwrap_or_default();
        p.split("w:line=\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or_default().to_string()
    };
    assert_eq!(spacing("A body paragraph"), "240", "{xml}");
    assert_eq!(spacing("Did you receive"), "190", "9.5 pt, its own: {xml}");
    assert_eq!(spacing("Step 1"), "216", "the page's 1.2 times its size: {xml}");
}

/// A link set inside a cell's paragraph splits it into the part before, which ends on the link's
/// line, and the part after, which starts there though its box reaches back to the cell's edge
/// on the rows below: the cell reads in the order of those rows, the links where they stand.
#[test]
fn a_link_in_a_cell_stays_where_it_stands() {
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    let rows = |b: Block, boxes: Vec<[f64; 4]>| Block { cell: tag(11, 101), row_boxes: boxes, ..b };
    let blocks = vec![
        Block { cell: tag(10, 100), ..block("Question", 72.0, 700.0, 300.0, 712.0) },
        Block {
            space_around: [false, true],
            ..rows(
                block(
                    "Was your main home in the
United States for most of the year? See",
                    72.0,
                    666.0,
                    300.0,
                    692.0,
                ),
                vec![[72.0, 680.0, 300.0, 692.0], [72.0, 666.0, 200.0, 678.0]],
            )
        },
        rows(block("Main home", 200.0, 666.0, 245.0, 678.0), Vec::new()),
        Block {
            space_around: [true, false],
            ..rows(
                block(
                    "and the rest, later. Members
of the military",
                    72.0,
                    652.0,
                    300.0,
                    678.0,
                ),
                vec![[245.0, 666.0, 300.0, 678.0], [72.0, 652.0, 150.0, 664.0]],
            )
        },
        Block { cell: tag(10, 102), ..block("Answer", 320.0, 700.0, 400.0, 712.0) },
        Block { cell: tag(11, 103), ..block("Yes", 320.0, 680.0, 400.0, 692.0) },
    ];
    let (found, _) = tables(&blocks, &[]);
    let cell = found.iter().flat_map(|t| t.rows.iter().flatten()).find(|c| c.text.contains("Main home")).map(|c| c.text.clone());
    assert_eq!(
        cell.as_deref(),
        Some(
            "Was your main home in the
United States for most of the year? See Main home and the rest, later. Members
of the military"
        ),
        "{found:?}"
    );
}

/// A tagged table whose tags leave out the header the page draws over it (p1040's EIC tables)
/// takes that header as its first rows, on the grid its rules draw: a heading over two columns
/// spans them, one beside two header rows spans those, and the table's figures, set flush right,
/// fall in the columns of the headers above them, not in a staircase of loose paragraphs, though
/// their left edges differ so much that the tags' grid takes them for two columns ("1,234" and "34").
#[test]
fn a_tagged_table_takes_the_header_its_rules_draw() {
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    let blocks = vec![
        block("Amount", 45.0, 735.0, 90.0, 755.0),
        block("Your credit is", 110.0, 748.0, 190.0, 757.0),
        block("0", 135.0, 733.0, 140.0, 742.0),
        block("1", 185.0, 733.0, 190.0, 742.0),
        Block { cell: tag(10, 100), ..block("37,600", 60.0, 715.0, 90.0, 725.0) },
        Block { cell: tag(10, 101), ..block("12", 138.0, 715.0, 145.0, 725.0) },
        Block { cell: tag(10, 102), ..block("1,234", 178.0, 715.0, 195.0, 725.0) },
        Block { cell: tag(11, 103), ..block("37,650", 60.0, 702.0, 90.0, 712.0) },
        Block { cell: tag(11, 104), ..block("9", 141.0, 702.0, 145.0, 712.0) },
        Block { cell: tag(11, 105), ..block("34", 186.0, 702.0, 195.0, 712.0) },
        block("A paragraph after the table.", 40.0, 600.0, 300.0, 612.0),
    ];
    // The header's grid: its outline, the rule under the heading, and the rule between "0" and "1".
    let rules = vec![
        [40.0, 760.0, 200.0, 760.5],
        [100.0, 745.0, 200.0, 745.5],
        [40.0, 730.0, 200.0, 730.5],
        [40.0, 730.0, 40.5, 760.0],
        [100.0, 730.0, 100.5, 760.0],
        [150.0, 730.0, 150.5, 745.0],
        [200.0, 730.0, 200.5, 760.0],
    ];
    let (found, consumed) = tables(&blocks, &rules);
    assert_eq!(found.len(), 1, "{found:?}");
    let t = &found[0];
    let text = |r: usize| t.rows[r].iter().map(|c| (c.text.as_str(), c.span, c.rows_below, c.merged)).collect::<Vec<_>>();
    assert_eq!(text(0), [("Amount", 1, 1, false), ("Your credit is", 2, 0, false)]);
    assert_eq!(text(1), [("", 1, 0, true), ("0", 1, 0, false), ("1", 1, 0, false)]);
    assert_eq!(text(2), [("37,600", 1, 0, false), ("12", 1, 0, false), ("1,234", 1, 0, false)]);
    assert_eq!(text(3), [("37,650", 1, 0, false), ("9", 1, 0, false), ("34", 1, 0, false)]);
    assert!(t.cols.len() == 3 && (t.cols[1] - 100.0).abs() < 1.0 && (t.cols[2] - 150.0).abs() < 1.0, "the rules' columns: {:?}", t.cols);
    assert_eq!(consumed, [true, true, true, true, true, true, true, true, true, true, false]);
}

/// A table's drawn header is the boxes stacked on its top, however tall they are at the page's
/// scale: a header drawn three or six times as large is still the header, and a boxed field
/// higher up the page, whose box stands on no header box, is no part of it.
#[test]
fn a_drawn_header_is_the_boxes_stacked_on_its_table_at_any_scale() {
    for k in [1.0, 3.0, 6.0] {
        let (x, y) = (|v: f64| 40.0 + (v - 40.0) * k, |v: f64| 600.0 + (v - 600.0) * k);
        let at = |t: &str, x0: f64, y0: f64, x1: f64, y1: f64| Block { size: 10.0 * k, ..block(t, x(x0), y(y0), x(x1), y(y1)) };
        let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
        let blocks = vec![
            at("Name of the filer", 45.0, 772.0, 120.0, 780.0),
            at("Amount", 45.0, 735.0, 90.0, 755.0),
            at("Your credit is", 110.0, 748.0, 190.0, 757.0),
            at("0", 135.0, 733.0, 140.0, 742.0),
            at("1", 185.0, 733.0, 190.0, 742.0),
            Block { cell: tag(10, 100), ..at("37,600", 60.0, 715.0, 90.0, 725.0) },
            Block { cell: tag(10, 101), ..at("12", 138.0, 715.0, 145.0, 725.0) },
            Block { cell: tag(10, 102), ..at("1,234", 178.0, 715.0, 195.0, 725.0) },
            Block { cell: tag(11, 103), ..at("37,650", 60.0, 702.0, 90.0, 712.0) },
            Block { cell: tag(11, 104), ..at("9", 141.0, 702.0, 145.0, 712.0) },
            Block { cell: tag(11, 105), ..at("34", 186.0, 702.0, 195.0, 712.0) },
        ];
        let r = |x0: f64, y0: f64, x1: f64, y1: f64| [x(x0), y(y0), x(x1), y(y1)];
        let rules = vec![
            // The field's box, apart from the header's.
            r(40.0, 768.0, 200.0, 768.5),
            r(40.0, 785.0, 200.0, 785.5),
            r(40.0, 768.0, 40.5, 785.0),
            r(200.0, 768.0, 200.5, 785.0),
            // The header's grid.
            r(40.0, 760.0, 200.0, 760.5),
            r(100.0, 745.0, 200.0, 745.5),
            r(40.0, 730.0, 200.0, 730.5),
            r(40.0, 730.0, 40.5, 760.0),
            r(100.0, 730.0, 100.5, 760.0),
            r(150.0, 730.0, 150.5, 745.0),
            r(200.0, 730.0, 200.5, 760.0),
        ];
        let (found, consumed) = tables(&blocks, &rules);
        let first = found.first().and_then(|t| t.rows.first()).map(|row| row.iter().map(|c| c.text.clone()).collect::<Vec<_>>());
        assert_eq!(first, Some(vec!["Amount".to_string(), "Your credit is".to_string()]), "{k}: {found:?}");
        assert!(!consumed.first().copied().unwrap_or(true), "{k}: the field is not the header");
    }
}

/// A drawn header box over two columns of figures with no rule between them (a tax table's "Your
/// tax is" over its filing statuses) still takes the table: the box spans the two columns, and
/// each figure keeps a cell of its own, where two figures in one column made the page give up
/// the header and set its labels as a staircase of paragraphs.
#[test]
fn a_header_box_over_two_columns_of_figures_spans_them() {
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    let blocks = vec![
        block("At least", 45.0, 735.0, 90.0, 755.0),
        block("Single Married Your tax is", 105.0, 735.0, 195.0, 755.0),
        Block { cell: tag(10, 100), ..block("3,000", 60.0, 715.0, 90.0, 725.0) },
        Block { cell: tag(10, 101), ..block("303", 110.0, 715.0, 125.0, 725.0) },
        Block { cell: tag(10, 102), ..block("304", 160.0, 715.0, 175.0, 725.0) },
        Block { cell: tag(11, 103), ..block("3,050", 60.0, 702.0, 90.0, 712.0) },
        Block { cell: tag(11, 104), ..block("308", 110.0, 702.0, 125.0, 712.0) },
        Block { cell: tag(11, 105), ..block("309", 160.0, 702.0, 175.0, 712.0) },
    ];
    // The header's outline and the rule between its two boxes: none between the figure columns.
    let rules = vec![
        [40.0, 760.0, 200.0, 760.5],
        [40.0, 730.0, 200.0, 730.5],
        [40.0, 730.0, 40.5, 760.0],
        [100.0, 730.0, 100.5, 760.0],
        [200.0, 730.0, 200.5, 760.0],
    ];
    let (found, consumed) = tables(&blocks, &rules);
    assert_eq!(found.len(), 1, "{found:?}");
    let t = &found[0];
    let text = |r: usize| t.rows[r].iter().map(|c| (c.text.as_str(), c.span)).collect::<Vec<_>>();
    assert_eq!(text(0), [("At least", 1), ("Single Married Your tax is", 2)]);
    assert_eq!(text(1), [("3,000", 1), ("303", 1), ("304", 1)]);
    assert_eq!(text(2), [("3,050", 1), ("308", 1), ("309", 1)]);
    assert!(consumed.iter().all(|c| *c), "{consumed:?}");
}

/// Side-by-side groups a Tagged PDF tags as rows of their own (a tax table: each line holds
/// three `TR`s, one per group of columns) are one row of the grid where the page draws them on
/// one line; rows on lines of their own stay apart.
#[test]
fn tagged_rows_on_one_line_are_one_row() {
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    let mut blocks = Vec::new();
    let mut cell = 100;
    for (n, y) in [700.0, 686.0].into_iter().enumerate() {
        // Group k of line n is TR 10 + 3n + k, a little lower than the group before it.
        for (k, x) in [72.0, 252.0, 432.0].into_iter().enumerate() {
            let row = 10 + 3 * n as u32 + k as u32;
            let y = y - 0.4 * k as f64;
            for (dx, text) in [(0.0, format!("{}000", 3 * n + k)), (60.0, format!("{}", 300 * n + k))] {
                cell += 1;
                blocks.push(Block { cell: tag(row, cell), ..block(&text, x + dx, y, x + dx + 40.0, y + 12.0) });
            }
        }
    }
    let (found, _) = tables(&blocks, &[]);
    assert_eq!(found.len(), 1, "{found:?}");
    let t = &found[0];
    let text = |r: usize| t.rows[r].iter().map(|c| c.text.as_str()).collect::<Vec<_>>();
    assert_eq!(t.rows.len(), 2, "{:?}", (0..t.rows.len()).map(text).collect::<Vec<_>>());
    assert_eq!(text(0), ["0000", "0", "1000", "1", "2000", "2"]);
    assert_eq!(text(1), ["3000", "300", "4000", "301", "5000", "302"]);
}

/// One tagged cell is not a table (a layout box), and tags on rotated text are left to the
/// paragraph flow.
#[test]
fn a_one_cell_tagged_table_stays_a_paragraph() {
    let tag = Some(CellTag { table: 1, row: 2, cell: 3, header: false, ..CellTag::default() });
    let blocks = vec![Block { cell: tag, ..block("Note", 72.0, 700.0, 300.0, 712.0) }, block("Body", 72.0, 680.0, 300.0, 692.0)];
    let (found, consumed) = tables(&blocks, &[]);
    assert!(found.is_empty());
    assert_eq!(consumed, [false, false]);
}

/// A tagged cell whose name is set in three runs (a letter in a fallback font sits a little
/// lower, and the last run goes on to the next line, its box starting at the cell's edge) reads
/// as one word on its line, ahead of the lines below it.
#[test]
fn runs_sharing_a_line_in_a_tagged_cell_join_in_place() {
    let tag = |cell: u32| Some(CellTag { table: 1, row: 2, cell, header: false, ..CellTag::default() });
    let blocks = vec![
        Block { cell: tag(10), ..block("Mariuzan Gon", 72.0, 680.0, 140.0, 692.0) },
        Block { cell: tag(10), ..block("alves\nProject Manager", 72.0, 666.0, 220.0, 692.0) },
        Block { cell: tag(10), ..block("ç", 140.0, 679.0, 146.0, 690.5) },
        Block { cell: tag(11), ..block("Other cell", 300.0, 680.0, 400.0, 692.0) },
    ];
    let (found, _) = tables(&blocks, &[]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].rows[0][0].text, "Mariuzan Gonçalves\nProject Manager");
}

/// A block of `rows` (text, x0, x1, first word's width), 14 pt apart from y 700 down, the breaks
/// marked as `marked` says, with its text as the old reflow left it (every break a newline).
fn rows_block(rows: &[(&str, f64, f64, f64)], marked: Option<bool>) -> Block {
    let at = |k: usize, x0: f64, x1: f64| [x0, 700.0 - 14.0 * k as f64, x1, 712.0 - 14.0 * k as f64];
    let texts: Vec<String> = rows.iter().map(|r| r.0.to_string()).collect();
    let wraps: Vec<crate::Wrap> = rows
        .windows(2)
        .enumerate()
        .map(|(k, pair)| crate::Wrap { before: at(k, pair[0].1, pair[0].2), next_word: at(k + 1, pair[1].1, pair[1].1 + pair[1].3), marked, gap: 1 })
        .collect();
    let x1 = rows.iter().map(|r| r.2).fold(0.0, f64::max);
    let top = at(0, 0.0, 0.0)[3];
    let bottom = at(rows.len() - 1, 0.0, 0.0)[1];
    Block { size: 10.0, rows: crate::rows(texts.clone(), &wraps), ..block(&texts.join("\n"), rows[0].1, bottom, x1, top) }
}

/// The text `settle_breaks` leaves `b` with on a page whose text column runs from 72 to 540 pt.
fn settled(mut blocks: Vec<Block>, rules: Vec<[f64; 4]>, fills: Vec<Fill>) -> Vec<String> {
    blocks.push(line("A body line that sets the column's right edge for the page.", 72.0, 540.0, 100.0));
    let mut p = Page { width: 612.0, height: 792.0, blocks, rules, fills, ..Page::default() };
    crate::settle_breaks(&mut p);
    p.blocks.into_iter().map(|b| b.text).collect()
}

/// On a page set in columns, a row ends at its column's edge: beside a figure, or a gap in the next
/// column, a row that wrapped where its next word reached the gutter is a wrap, though the page
/// has room past the gutter.
#[test]
fn a_row_ends_at_its_columns_gutter() {
    for size in [9.0, 12.0] {
        let mut p = two_column_page();
        // The right column has a figure, no text, beside the block.
        p.blocks.retain(|b| !(b.rect[0] >= 315.0 && b.rect[3] > 380.0 && b.rect[1] < 500.0));
        p.blocks.retain(|b| !(b.rect[0] < 300.0 && b.rect[3] > 380.0 && b.rect[1] < 500.0));
        let h = 1.2 * size;
        let at = |k: f64, x0: f64, x1: f64| [x0, 480.0 - h * (k + 1.0), x1, 480.0 - h * k];
        let wraps = [crate::Wrap { before: at(0.0, 72.0, 293.0), next_word: at(1.0, 72.0, 72.0 + 5.0 * size), marked: None, gap: 1 }];
        let texts = vec!["A row of the left column that runs to the gutter".to_string(), "beside the figure.".to_string()];
        let block = Block { size, rows: crate::rows(texts.clone(), &wraps), ..block(&texts.join("\n"), 72.0, 480.0 - 2.0 * h, 293.0, 480.0) };
        p.blocks.push(block);
        crate::settle_breaks(&mut p);
        let got = p.blocks.last().map(|b| b.text.clone()).unwrap_or_default();
        assert_eq!(got, "A row of the left column that runs to the gutter beside the figure.", "{size}");
    }
}

/// Rows that all start at one indent are set flush left, however evenly a row's room falls on its
/// two sides: its room is on its right, and a word wider than that wrapped, at any indent.
#[test]
fn rows_at_one_indent_are_not_centred() {
    for indent in [18.0, 24.0, 30.0] {
        let x0 = 72.0 + indent;
        // The first row's room on the right is about its indent: a centred row's would be.
        let end = 540.0 - indent - 3.0;
        let rows = [
            ("A paragraph set at an indent whose first row ends", x0, end, 0.0),
            ("somewhere and the rest", x0, end + 2.0, indent + 13.0),
            ("follows", x0, 200.0, indent + 13.0),
        ];
        let got = settled(vec![rows_block(&rows, None)], Vec::new(), Vec::new());
        assert!(!got[0].contains('\n'), "{indent}: {got:?}");
    }
}

/// The line under a block, on its right (the next paragraph, a column's line), touches the
/// block's box only with its ascenders: it is no neighbour beside the block, and does not narrow
/// the room its rows had. A row that ended with room for its next word ended on purpose.
#[test]
fn a_line_below_is_no_neighbour_beside_a_block() {
    let rows = [("A label line that ends short", 72.0, 300.0, 0.0), ("Its value", 72.0, 140.0, 30.0)];
    for overlap in [0.5, 2.0] {
        // The block runs from 686 to 712; the line below on the right reaches `overlap` into it.
        let below = line("The next paragraph on the right", 320.0, 540.0, 674.0 + overlap);
        let got = settled(vec![rows_block(&rows, None), below], Vec::new(), Vec::new());
        assert!(got[0].contains('\n'), "{overlap}: {got:?}");
    }
}

/// A ragged line wrapped where its next word had no room left in the column: one paragraph that
/// rewraps, however short the line, and whether or not an earlier rewrite marked it as typed.
#[test]
fn a_wrap_is_told_by_the_room_the_next_word_lacked() {
    let rows = [("Install a new vanity and relocate plumbing as needed for the new sink", 72.0, 500.0, 0.0), ("configuration.", 72.0, 135.0, 63.0)];
    for marked in [None, Some(true)] {
        let got = settled(vec![rows_block(&rows, marked)], Vec::new(), Vec::new());
        assert_eq!(got[0], "Install a new vanity and relocate plumbing as needed for the new sink configuration.", "{marked:?}");
    }
    // A wrap a rewrite marked stays one, whatever the room.
    let short = [("Short line", 72.0, 120.0, 0.0), ("next", 72.0, 95.0, 20.0)];
    assert_eq!(settled(vec![rows_block(&short, Some(false))], Vec::new(), Vec::new())[0], "Short line next");
}

/// A wrap whose next row keeps its word space at its start joins with that one space, not two;
/// spaces inside a row stay as they are.
#[test]
fn a_wrap_before_a_spaced_row_is_one_space() {
    let rows = [("A long heading cell that wraps: check or", 72.0, 500.0, 0.0), (" money order  (sic)", 72.0, 180.0, 60.0)];
    let got = settled(vec![rows_block(&rows, Some(false))], Vec::new(), Vec::new());
    assert_eq!(got[0], "A long heading cell that wraps: check or money order  (sic)");
}

/// A line that ended with room for the next word was ended on purpose: a field label above its
/// value keeps its line break, even when it is the block's widest line.
#[test]
fn a_line_with_room_left_keeps_its_break() {
    let rows = [("Erik Strahm (Homeowner)", 72.0, 190.0, 0.0), ("Phone: 555 0100", 72.0, 160.0, 34.0)];
    let got = settled(vec![rows_block(&rows, None)], Vec::new(), Vec::new());
    assert_eq!(got[0], "Erik Strahm (Homeowner)\nPhone: 555 0100");
}

/// In a table the room ends at the next cell (or a vertical rule), not at the page's margin: a
/// cell's line wrapped when its next word didn't fit before the next cell's text.
#[test]
fn a_cell_wraps_at_the_next_cell() {
    let rows =
        [("M3 — Scoped rough-ins, drywall, waterproofing and", 72.0, 296.0, 0.0), ("substantial tile installation completed.", 72.0, 250.0, 48.0)];
    let amount = Block { size: 10.0, ..block("$75,600.00", 311.5, 686.0, 360.0, 712.0) };
    let got = settled(vec![rows_block(&rows, None), amount.clone()], Vec::new(), Vec::new());
    assert_eq!(got[0], "M3 — Scoped rough-ins, drywall, waterproofing and substantial tile installation completed.");
    // A vertical rule bounds the cell as well.
    let got = settled(vec![rows_block(&rows, None)], vec![[305.0, 600.0, 305.5, 720.0]], Vec::new());
    assert_eq!(got[0], "M3 — Scoped rough-ins, drywall, waterproofing and substantial tile installation completed.");
    // Without either, the line had the room of the whole column: a typed break.
    let got = settled(vec![rows_block(&rows, None)], Vec::new(), Vec::new());
    assert_eq!(got[0], "M3 — Scoped rough-ins, drywall, waterproofing and\nsubstantial tile installation completed.");
}

/// A run that continues a row on its line (a word space away) is part of that row, not the next
/// cell: the row's room ends after it.
#[test]
fn a_run_continuing_the_line_is_not_a_cell_boundary() {
    let rows = [("Please read the terms", 72.0, 180.0, 0.0), ("carefully.", 72.0, 115.0, 45.0)];
    let link = Block { size: 10.0, ..block("and the schedule attached to this proposal before you sign it", 183.0, 700.0, 520.0, 712.0) };
    let got = settled(vec![rows_block(&rows, None), link], Vec::new(), Vec::new());
    assert_eq!(got[0], "Please read the terms carefully.");
}

/// A filled box narrower than the column is the container of the text inside it.
#[test]
fn a_filled_box_is_the_container_of_its_text() {
    let rows = [("CITY DEPOSIT REQUIRED: Mariuzan will apply for", 82.0, 300.0, 0.0), ("permits on behalf of the owner.", 82.0, 230.0, 40.0)];
    let fill = Fill { rect: [72.0, 680.0, 320.0, 716.0], color: [1.0, 0.95, 0.8] };
    let got = settled(vec![rows_block(&rows, None)], Vec::new(), vec![fill]);
    assert_eq!(got[0], "CITY DEPOSIT REQUIRED: Mariuzan will apply for permits on behalf of the owner.");
}

/// Centred lines have their room on both sides.
#[test]
fn a_centred_line_has_room_on_both_sides() {
    // Column 72..540: the row is centred with 30 pt each side, so 60 pt of room.
    let rows = [("IT IS AGAINST THE LAW TO PROCEED WITHOUT A PERMIT AND", 102.0, 510.0, 0.0), ("INSPECTION.", 270.0, 340.0, 70.0)];
    assert_eq!(
        settled(vec![rows_block(&rows, None)], Vec::new(), Vec::new())[0],
        "IT IS AGAINST THE LAW TO PROCEED WITHOUT A PERMIT AND INSPECTION."
    );
    let rows = [("IT IS AGAINST THE LAW TO PROCEED WITHOUT A PERMIT AND", 102.0, 510.0, 0.0), ("A CITY INSPECTION.", 260.0, 350.0, 10.0)];
    assert_eq!(
        settled(vec![rows_block(&rows, None)], Vec::new(), Vec::new())[0],
        "IT IS AGAINST THE LAW TO PROCEED WITHOUT A PERMIT AND\nA CITY INSPECTION."
    );
}

/// A Tagged PDF's paragraph that reading split where its style changed (a bold lead-in ending
/// in a letter an edit drew in another font, then text that starts mid-line and runs on over
/// the next row) is one paragraph, its parts in order.
#[test]
fn parts_of_one_tagged_paragraph_are_one_paragraph() {
    let part = |t: &str, x0: f64, y0: f64, x1: f64, y1: f64, element| Block { element, bold: true, ..block(t, x0, y0, x1, y1) };
    let blocks = vec![
        line("Structural and permit conditions apply to the work described.", 72.0, 400.0, 720.0),
        part("CITY DEPOSIT REQUIRED: Mariu", 72.0, 700.0, 258.0, 712.0, Some(41)),
        Block { font: "Helvetica-Bold".into(), ..part("z", 258.0, 700.0, 264.0, 712.0, Some(41)) },
        // Its box is its rows' together: from the column's left edge, though its first row
        // starts after the "z".
        part("an will apply for the permits on behalf of SCI and coordinate City approvals.", 72.0, 672.0, 540.0, 712.0, Some(41)),
        line("Schedule", 72.0, 120.0, 640.0),
    ];
    assert_eq!(
        word_texts(blocks),
        [
            "Structural and permit conditions apply to the work described.",
            "CITY DEPOSIT REQUIRED: Mariuzan will apply for the permits on behalf of SCI and coordinate City approvals.",
            "Schedule"
        ]
    );
}

/// A table is as wide as the band and rules drawn across it, not as its cells' text: the text
/// stops a cell's padding short of the table's edges. Its columns are fixed at those widths.
#[test]
fn a_word_table_is_as_wide_as_its_drawn_frame() {
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: row == 10, ..CellTag::default() });
    let blocks = vec![
        Block { cell: tag(10, 100), ..block("Milestone", 80.0, 700.0, 130.0, 712.0) },
        Block { cell: tag(10, 101), ..block("Amount", 320.0, 700.0, 360.0, 712.0) },
        Block { cell: tag(11, 102), ..block("Deposit", 80.0, 680.0, 120.0, 692.0) },
        Block { cell: tag(11, 103), ..block("$1,000.00", 320.0, 680.0, 370.0, 692.0) },
    ];
    // The header band and the rule under the last row span 72..540.
    let fills = vec![Fill { rect: [72.0, 696.0, 540.0, 716.0], color: [0.08, 0.2, 0.3] }];
    let rules = vec![[72.0, 676.0, 540.0, 676.5]];
    let page = Page { width: 612.0, height: 792.0, blocks, fills, rules, ..Page::default() };
    let xml = part(&docx(&[page], "Frame"), "word/document.xml");
    // 468 pt = 9360 twips, in two columns split where the second's text starts less its padding.
    assert!(xml.contains("<w:tblW w:w=\"9360\" w:type=\"dxa\"/>"), "{xml}");
    assert!(xml.contains("<w:gridCol w:w=\"4800\"/><w:gridCol w:w=\"4560\"/>"), "{xml}");
    assert!(xml.contains("<w:tblLayout w:type=\"fixed\"/>"), "{xml}");
}

/// A line the page draws under a paragraph is that paragraph's bottom border, in the line's
/// colour; a line over one is its top border. A table's own rules stay its borders.
#[test]
fn a_rule_by_a_paragraph_is_its_border() {
    let gold = Some([199.0 / 255.0, 166.0 / 255.0, 76.0 / 255.0]);
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    let blocks = vec![
        line("THANK YOU", 72.0, 200.0, 700.0),
        line("We look forward to working with you.", 72.0, 300.0, 600.0),
        line("Payment schedule", 72.0, 160.0, 425.0),
        Block { cell: tag(10, 100), ..line("Deposit", 72.0, 120.0, 400.0) },
        Block { cell: tag(10, 101), ..line("$1,000.00", 320.0, 370.0, 400.0) },
    ];
    // Under the heading (gold), over the second paragraph (black), and the table's top rule,
    // a cell's padding above its text, under a paragraph that sits close over the table.
    let rules = vec![[72.0, 695.0, 540.0, 696.0], [72.0, 615.0, 540.0, 615.0], [72.0, 421.0, 540.0, 421.0]];
    let page = Page { width: 612.0, height: 792.0, blocks, rules, rule_colors: vec![gold, Some([0.0; 3]), Some([0.0; 3])], ..Page::default() };
    let xml = part(&docx(&[page], "Rules"), "word/document.xml");
    let paras: Vec<&str> = xml.split("<w:p>").collect();
    let with = |t: &str| paras.iter().find(|p| p.contains(t)).copied().unwrap_or_default();
    assert!(with("THANK YOU").contains("<w:bottom w:val=\"single\"") && with("THANK YOU").contains("w:color=\"C7A64C\""), "{xml}");
    assert!(with("We look forward").contains("<w:top w:val=\"single\""), "{xml}");
    assert!(!with("Deposit").contains("<w:pBdr>"), "a table rule became a paragraph border: {xml}");
    assert!(!with("Payment schedule").contains("<w:pBdr>"), "the table's top rule went to the paragraph over it: {xml}");
}

/// Pictures side by side (two QR codes) stay side by side in Word: one row of a borderless
/// table. Over a table with a column under each (their captions) they are that table's first
/// row, so each stays over its caption.
#[test]
fn pictures_side_by_side_stay_side_by_side_over_their_captions() {
    let qr = |x0: f64| Image { rect: [x0, 500.0, x0 + 72.0, 572.0], size: [72.0, 72.0], ..page().images[0].clone() };
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    let blocks = vec![
        Block { cell: tag(10, 100), ..line("Scan to pay", 100.0, 180.0, 480.0) },
        Block { cell: tag(10, 101), ..line("Scan for reviews", 360.0, 460.0, 480.0) },
    ];
    let p = Page { width: 612.0, height: 792.0, blocks, images: vec![qr(108.0), qr(374.0)], ..Page::default() };
    let xml = part(&docx(std::slice::from_ref(&p), "QR"), "word/document.xml");
    assert_eq!(xml.matches("<w:tbl>").count(), 1, "{xml}");
    let first_row = xml.split("<w:tr>").nth(1).unwrap_or_default();
    assert_eq!(first_row.matches("<w:drawing>").count(), 2, "{xml}");
    let captions = xml.split("<w:tr>").nth(2).unwrap_or_default();
    assert!(captions.contains("Scan to pay"), "{xml}");
    // Each caption is centred under its picture, in the picture's cell.
    assert_eq!(captions.matches("<w:jc w:val=\"center\"/>").count(), 2, "{captions}");
    let widths = |row: &str| row.split("<w:tcW w:w=\"").skip(1).filter_map(|s| s.split('"').next()).map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(widths(captions), widths(first_row));
    // Alone, the pictures are one row of a borderless table.
    let alone = Page { blocks: Vec::new(), ..p };
    let xml = part(&docx(&[alone], "QR"), "word/document.xml");
    assert_eq!(xml.matches("<w:tbl>").count(), 1, "{xml}");
    assert_eq!(xml.matches("<w:drawing>").count(), 2);
}

/// Of pictures side by side, one that can't be embedded leaves the others in, each a paragraph.
#[test]
fn pictures_side_by_side_keep_the_ones_that_can_be_embedded() {
    let qr = |x0: f64| Image { rect: [x0, 500.0, x0 + 72.0, 572.0], size: [72.0, 72.0], ..page().images[0].clone() };
    let empty = Image { bytes: [].as_slice().into(), ..qr(374.0) };
    let p = Page { width: 612.0, height: 792.0, images: vec![qr(108.0), empty], ..Page::default() };
    let doc = craft_docx::read(&docx(&[p], "QR")).unwrap();
    let placed = body_objects(&doc).into_iter().filter(|o| matches!(o, craft_wordmodel::InlineObject::Image { .. })).count();
    assert_eq!(placed, 1);
}

/// Pictures merged over their captions take the media budget once: the pictures after them still
/// fit.
#[test]
fn pictures_over_their_captions_take_the_media_budget_once() {
    let qr = |x0: f64| Image { rect: [x0, 500.0, x0 + 72.0, 572.0], size: [72.0, 72.0], ..page().images[0].clone() };
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    let blocks = vec![
        Block { cell: tag(10, 100), ..line("Scan to pay", 100.0, 180.0, 480.0) },
        Block { cell: tag(10, 101), ..line("Scan for reviews", 360.0, 460.0, 480.0) },
    ];
    let first = Page { width: 612.0, height: 792.0, blocks, images: vec![qr(108.0), qr(374.0)], ..Page::default() };
    let mut rest = page();
    let one = rest.images[0].clone();
    rest.images = std::iter::repeat_n(one, MAX_MEDIA - 2).collect();
    let doc = craft_docx::read(&docx(&[first, rest], "QR")).unwrap();
    let placed = body_objects(&doc).into_iter().filter(|o| matches!(o, craft_wordmodel::InlineObject::Image { .. })).count();
    // The two over their captions are in a table, which this does not count.
    assert_eq!(placed, MAX_MEDIA - 2);
}

/// In two columns, the next column bounds the room of every row of a paragraph beside it, even
/// rows that share no line with the other column's text: a wrapped row in the left column
/// rejoins (a hyphen too) though the page's text runs on far to its right.
#[test]
fn the_next_column_bounds_the_room_of_a_paragraph() {
    let rows = [
        ("Compilers for dynamic languages need type infor-", 72.0, 290.0, 0.0),
        ("mation to emit fast code for the loops that matter", 72.0, 292.0, 40.0),
        ("most.", 72.0, 100.0, 26.0),
    ];
    let mut para = rows_block(&rows, None);
    para.rect = [72.0, 672.0, 292.0, 712.0];
    // The right column's lines sit between the left column's.
    let right = Block { size: 10.0, ..block("Tracing records the information a hot loop gives and compiles it.", 310.0, 650.0, 540.0, 705.0) };
    let got = settled(vec![para, right], Vec::new(), Vec::new());
    // The word broken over the wrap ("information", set whole in the right column) keeps a soft
    // hyphen, shown only where it breaks again.
    assert_eq!(got[0], "Compilers for dynamic languages need type infor\u{ad}mation to emit fast code for the loops that matter most.");
}

/// Bullets typed at the start of lines inside one tagged paragraph are items of their own.
#[test]
fn typed_bullets_in_one_tagged_paragraph_stay_items() {
    let item = |bullet_y: f64, text: &str| {
        [
            Block { element: Some(7), font: "OpenSymbol".into(), ..line("\u{F0B7}", 72.0, 76.3, bullet_y) },
            Block { element: Some(7), ..line(text, 76.3, 400.0, bullet_y) },
        ]
    };
    let blocks: Vec<Block> =
        [item(700.0, " Install a new toilet"), item(686.0, " Install the sink faucet"), item(672.0, " Install new shower valves")].concat();
    assert_eq!(word_list_items(blocks), ["Install a new toilet", "Install the sink faucet", "Install new shower valves"]);
}

/// Justified rows that all end at one edge wrap there, though the gutter before the next column
/// would have had room for a short word.
#[test]
fn justified_rows_wrap_at_their_own_edge() {
    let rows = [
        ("Dynamic languages such as JavaScript are more difficult to com-", 54.0, 293.0, 0.0),
        ("pile than statically typed ones. Since no concrete type infor-", 54.0, 293.0, 13.4),
        ("mation is available, traditional compilers need to emit generic", 54.0, 293.0, 30.0),
        ("code that can handle all possible type combinations.", 54.0, 250.0, 15.0),
    ];
    // The right column, one block level with every row, starts 24pt past the left column.
    let right = Block { size: 10.0, ..block("The right column: compile information row for row.", 317.0, 655.0, 540.0, 712.0) };
    let got = settled(vec![rows_block(&rows, None), right], Vec::new(), Vec::new());
    assert_eq!(
        got[0],
        "Dynamic languages such as JavaScript are more difficult to com\u{ad}pile than statically typed ones. Since no concrete type infor\u{ad}mation is available, traditional compilers need to emit generic code that can handle all possible type combinations."
    );
}

/// A list label Word sets wider than the PDF's hang (an italic "a)" in a face Word draws wider)
/// gets a tab stop past its end, so the item's first line starts there and not at Word's next
/// half-inch stop; a label that fits its hang keeps the hang alone.
#[test]
fn a_label_wider_than_its_hang_gets_a_stop_past_it() {
    let item = |label: &str, text_x: f64| {
        let size = 11.0;
        let blocks = vec![
            Block { size, italic: true, font: "MinionPro-It".into(), ..block(label, 56.69, 700.0, 66.01, 711.0) },
            Block { size, font: "Times-Roman".into(), ..block("a plenitude de defesa;", text_x, 700.0, 180.0, 711.0) },
        ];
        let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
        part(&docx(&[p], "List"), "word/document.xml")
    };
    let attr = |xml: &str, name: &str| -> Option<f64> { xml.split(&format!("{name}=\"")).nth(1)?.split('"').next()?.parse().ok() };
    // The PDF's text starts 9.05 pt after the label's start; Word sets "a)" in its label font,
    // Arial, 9.78 pt wide.
    let xml = item("a)", 65.74);
    let (left, hang) = (attr(&xml, "w:left").unwrap_or(0.0), attr(&xml, "w:hanging").unwrap_or(0.0));
    let label_w = pdfcraft_fonts::Std14::Helvetica.text_width("a)", 11.0) * 20.0;
    let stop = attr(&xml, "w:pos");
    assert!(stop.is_some_and(|s| s - (left - hang) > label_w && s > left), "{stop:?} {left} {hang}: {xml}");
    // An 18 pt hang holds it.
    assert!(!item("a)", 56.69 + 18.0).contains("<w:tabs>"), "{}", item("a)", 74.69));
}

/// A bullet set tight against its text ("•Install") hangs as far as its neighbours do: a hang
/// narrower than the bullet would push the text to Word's next tab stop.
#[test]
fn a_tight_bullet_hangs_like_its_neighbours() {
    let blocks = vec![
        Block { font: "OpenSymbol".into(), ..line("\u{F0B7}", 72.0, 76.3, 700.0) },
        line("Install a new toilet in the existing location", 76.3, 400.0, 700.0),
    ];
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let xml = part(&docx(&[p], "List"), "word/document.xml");
    assert!(xml.contains("w:hanging=\"360\""), "{xml}");
}

/// Without a footer, a page's body reaches a little below its lowest line: Word's line box ends
/// a little below the descenders the PDF's box ends at, and a column holding exactly the PDF's
/// lines must not push its last one on.
#[test]
fn the_body_reaches_below_its_lowest_line() {
    let pages: Vec<Page> = ["Scope of the work.", "Payment and schedule."]
        .into_iter()
        .map(|body| Page {
            width: 612.0,
            height: 792.0,
            blocks: vec![line(body, 72.0, 400.0, 700.0), line(body, 72.0, 400.0, 60.0)],
            ..Page::default()
        })
        .collect();
    let xml = part(&docx(&pages, "No footer"), "word/document.xml");
    let bottoms: Vec<f64> = xml.split("w:bottom=\"").skip(1).filter_map(|s| s.split('"').next()?.parse().ok()).collect();
    assert_eq!(bottoms.len(), 2, "{xml}");
    // The lowest line ends 60pt up (1200 twentieths).
    assert!(bottoms.iter().all(|b| *b < 1200.0 && *b > 1100.0), "{bottoms:?}");
}

/// A justified paragraph whose lines the PDF set narrower than they set in Word's font (TeX
/// shrinks a full line's word spaces) is condensed just enough that each line still fits; one
/// whose lines fit is left as it is.
#[test]
fn a_line_set_tight_still_fits_in_word() {
    let rows = ["Calling external functions from TraceMonkey is potentially dif-", "ficult because traces do not update the interpreter state."];
    let natural: Vec<f64> = rows.iter().map(|t| pdfcraft_fonts::Std14::TimesRoman.text_width(t, 9.0)).collect();
    let para = |shrink: f64| {
        let wraps = [crate::Wrap {
            before: [54.0, 700.0, 54.0 + natural[0] - shrink, 709.0],
            next_word: [54.0, 690.0, 70.0, 699.0],
            marked: Some(false),
            gap: 1,
        }];
        let boxes = vec![[54.0, 700.0, 54.0 + natural[0] - shrink, 709.0], [54.0, 690.0, 54.0 + natural[1], 699.0]];
        let b = Block {
            size: 9.0,
            font: "Times-Roman".into(),
            rows: crate::rows(rows.iter().map(|t| t.to_string()), &wraps),
            row_boxes: boxes,
            ..block(&rows.join(" "), 54.0, 690.0, 54.0 + natural[0], 709.0)
        };
        let p = Page { width: 612.0, height: 792.0, blocks: vec![b], ..Page::default() };
        part(&docx(&[p], "Tight"), "word/document.xml")
    };
    let tight = para(2.5);
    let spacing: Vec<f64> = tight.split("<w:spacing w:val=\"").skip(1).filter_map(|s| s.split('"').next()?.parse().ok()).collect();
    // 2.5pt over 63 characters: at least 0.04pt (0.8 twentieths) a character, rounded up.
    assert!(!spacing.is_empty() && spacing.iter().all(|s| *s < 0.0 && *s >= -2.0), "{spacing:?}: {tight}");
    assert!(!para(0.0).contains("<w:spacing w:val=\""), "a paragraph that fits keeps its spacing");
}

/// A page's body may run down to just above its footer: Word setting a line a little lower than
/// the PDF must not push it onto a page of its own.
#[test]
fn the_body_runs_down_to_the_footer() {
    let pages: Vec<Page> = [(1, "Scope of the work."), (2, "Payment and schedule."), (3, "Warranty and changes.")]
        .into_iter()
        .map(|(n, body)| Page {
            width: 612.0,
            height: 792.0,
            blocks: vec![line(body, 72.0, 400.0, 400.0), line(&format!("ACME | Page {n}"), 250.0, 360.0, 24.0)],
            ..Page::default()
        })
        .collect();
    let xml = part(&docx(&pages, "Footer"), "word/document.xml");
    let bottoms: Vec<&str> = xml.split("w:bottom=\"").skip(1).filter_map(|s| s.split('"').next()).collect();
    assert_eq!(bottoms.len(), 3, "{xml}");
    // The footer's top is 36pt up; the body may come within 4pt of it.
    assert!(bottoms.iter().all(|b| *b == "800"), "{bottoms:?}");
}

/// A page shorter than two inches has a default bottom margin under Word's smallest one; a
/// footer repeated on such pages still exports, with the room below the body bounded by that
/// margin.
#[test]
fn short_pages_with_a_footer_export() {
    let pages: Vec<Page> = (1..=3)
        .map(|n| Page {
            width: 300.0,
            height: 100.0,
            blocks: vec![
                line(&format!("Ticket body {n}."), 20.0, 200.0, 60.0),
                Block { size: 8.0, ..block(&format!("ACME | Page {n}"), 100.0, 2.0, 200.0, 10.0) },
            ],
            ..Page::default()
        })
        .collect();
    let xml = part(&docx(&pages, "Short"), "word/document.xml");
    let bottoms: Vec<f64> = xml.split("w:bottom=\"").skip(1).filter_map(|s| s.split('"').next()?.parse().ok()).collect();
    assert_eq!(bottoms.len(), 3, "{xml}");
    // An eighth of 100pt is 12.5pt (250 twentieths).
    assert!(bottoms.iter().all(|b| *b <= 250.0), "{bottoms:?}");
}

/// A running header keeps its lines as the PDF sets them: a title at the left and the page number
/// at the right of one line are one paragraph with a right tab stop, and a date set flush right
/// below them is a right-aligned line of its own. The footer's first line takes no room from the
/// header built before it.
#[test]
fn a_running_header_keeps_its_lines_and_their_alignment() {
    let pages: Vec<Page> = (1..=3)
        .map(|n| Page {
            width: 612.0,
            height: 792.0,
            blocks: vec![
                line("ACME Annual Report", 72.0, 170.0, 740.0),
                line(&format!("Page {n}"), 505.0, 540.0, 740.0),
                line("March 2026", 482.0, 540.0, 726.0),
                line("The body of the page.", 72.0, 400.0, 400.0),
                line("Printed in the USA", 72.0, 160.0, 30.0),
            ],
            ..Page::default()
        })
        .collect();
    let doc = craft_docx::read(&docx(&pages, "Header")).unwrap();
    let paras = |kind: craft_wordmodel::PartKind| -> Vec<craft_wordmodel::Paragraph> {
        doc.parts
            .values()
            .filter(|p| p.kind == kind)
            .flat_map(|p| p.blocks.iter().filter_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p.clone()) } else { None }))
            .collect()
    };
    let header = paras(craft_wordmodel::PartKind::Header);
    let texts: Vec<String> = header.iter().map(|p| p.plain_text()).collect();
    assert_eq!(texts.len(), 2, "one paragraph per line: {texts:?}");
    let (top, date) = (&header[0], &header[1]);
    assert!(texts[0].starts_with("ACME Annual Report\t") && texts[0].contains("Page"), "{texts:?}");
    assert!(matches!(top.props.align, None | Some(craft_wordmodel::props::Align::Left)), "{:?}", top.props.align);
    let tabs = top.props.tabs.clone().unwrap_or_default();
    assert!(tabs.iter().any(|t| t.align == craft_wordmodel::props::TabAlign::Right), "{tabs:?}");
    assert_eq!(texts[1], "March 2026");
    assert_eq!(date.props.align, Some(craft_wordmodel::props::Align::Right));
    let footer = paras(craft_wordmodel::PartKind::Footer);
    assert!(footer.first().is_some_and(|p| p.props.space_before.unwrap_or(0.0) < 12.0), "{:?}", footer.first().map(|p| p.props.space_before));
}

/// A book's heads, the book's title on even pages and the chapter's on odd ones, set in a smaller
/// italic above the text, are even and odd header parts: the settings turn them on, each page's
/// section shows its own head on both sides, so a page Word sets longer than the PDF does not
/// swap the heads of the pages after it, a chapter's head is a part of its own, a page with no
/// head shows an empty part, and no head is left in the body.
#[test]
fn a_books_alternating_heads_are_even_and_odd_parts() {
    let head = |t: &str, x0: f64, x1: f64| Block { size: 8.0, italic: true, ..block(t, x0, 750.0, x1, 759.0) };
    let chapters = ["Of the Rights of Persons", "Of the Organisation of the State"];
    let pages: Vec<Page> = (1..=8usize)
        .map(|n| {
            // The first page opens the book with no head.
            let mut blocks = if n == 1 {
                Vec::new()
            } else if n % 2 == 0 {
                vec![head(&n.to_string(), 72.0, 80.0), head("The Book of Rules", 410.0, 540.0)]
            } else {
                let chapter = chapters[usize::from(n > 4)];
                vec![head(chapter, 72.0, 72.0 + 4.0 * chapter.len() as f64), head(&n.to_string(), 532.0, 540.0)]
            };
            let words = ["alder", "birch", "cedar", "maple", "rowan", "hazel", "aspen", "larch"][n - 1];
            for k in 0..20 {
                blocks.push(line(
                    &format!("The {words} text, line {}.", ["one", "two", "three", "four"][k % 4]),
                    72.0,
                    540.0,
                    700.0 - 13.0 * k as f64,
                ));
            }
            Page { width: 612.0, height: 792.0, blocks, ..Page::default() }
        })
        .collect();
    let zip = docx(&pages, "Book");
    assert!(part(&zip, "word/settings.xml").contains("w:evenAndOddHeaders"));
    let doc = craft_docx::read(&zip).unwrap();
    let text = |id: Option<u32>| {
        doc.parts
            .get(&id.unwrap_or(u32::MAX))
            .map(|p| {
                p.blocks
                    .iter()
                    .filter_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p.plain_text()) } else { None })
                    .collect::<String>()
            })
            .unwrap_or_default()
    };
    let sections: Vec<&craft_wordmodel::SectionProps> = doc.sections().into_iter().map(|(_, s)| s).collect();
    assert_eq!(sections.len(), pages.len());
    // The opening page shows an empty part, not the head of a page before it.
    assert!(sections[0].headers.default.is_some() && text(sections[0].headers.default).is_empty());
    for (i, s) in sections.iter().enumerate().skip(1) {
        let expected = if i % 2 == 0 { chapters[usize::from(i >= 4)] } else { "The Book of Rules" };
        for side in [s.headers.default, s.headers.even] {
            assert!(text(side).contains(expected), "page {}: {:?}", i + 1, text(side));
        }
    }
    let body = part(&zip, "word/document.xml");
    assert!(chapters.iter().chain(&["The Book of Rules"]).all(|h| !body.contains(h)), "{body}");
}

/// A page number set in white on a coloured band at the foot of each page keeps the band's colour
/// in the footer part; the band holds a note of the page's own too, which stays in the body on
/// the band, so the part takes the band's colour and not its room.
#[test]
fn a_footer_on_a_coloured_band_keeps_its_colour() {
    let navy = [0.1, 0.2, 0.45];
    let white = [1.0; 3];
    let notes = ["Printed on recycled paper.", "Figures are in thousands.", "See the notes at the end."];
    let pages: Vec<Page> = (1..=3usize)
        .map(|n| {
            let blocks = vec![
                line("The body of the page, set well above the band.", 72.0, 400.0, 400.0),
                Block { color: white, size: 7.0, ..block(notes[n - 1], 72.0, 30.0, 300.0, 38.0) },
                Block { color: white, size: 8.0, ..block(&n.to_string(), 530.0, 12.0, 540.0, 21.0) },
            ];
            let fills = vec![crate::layout::Fill { rect: [0.0, 0.0, 612.0, 50.0], color: navy }];
            Page { width: 612.0, height: 792.0, blocks, fills, ..Page::default() }
        })
        .collect();
    let doc = craft_docx::read(&docx(&pages, "Band")).unwrap();
    let footer: Vec<craft_wordmodel::Paragraph> = doc
        .parts
        .values()
        .filter(|p| p.kind == craft_wordmodel::PartKind::Footer)
        .flat_map(|p| p.blocks.iter().filter_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p.clone()) } else { None }))
        .filter(|p| !p.plain_text().is_empty())
        .collect();
    assert!(!footer.is_empty());
    for p in &footer {
        assert_eq!(p.props.shading, Some(craft_wordmodel::Rgb(26, 51, 115)), "{:?}", p.props);
        assert!(p.props.borders.is_none(), "the band's room is the body's: {:?}", p.props.borders);
    }
}

/// A page that sets a note lower than the margins Word is given by default, beside and below its
/// page number, keeps it there: its section's bottom margin reaches down to the note, and its
/// footer, which in the body's flow would push the note up past the page's end, is set in a
/// frame anchored to the page where the PDF has it, its part starting at the page's edge. Without
/// the note, the footer stays in the flow and the margins keep their default.
#[test]
fn a_note_set_below_the_footer_keeps_its_place() {
    for (size, note_bottom) in [(7.0, 5.0), (8.0, 9.0), (6.0, 12.0)] {
        for with_note in [true, false] {
            let pages: Vec<Page> = (1..=4usize)
                .map(|n| {
                    let mut blocks: Vec<Block> =
                        (0..30).map(|k| line(&format!("Body text of page {n}, line {k}."), 72.0, 540.0, 700.0 - 13.0 * k as f64)).collect();
                    // The page number, at the foot of every page.
                    blocks.push(Block { size, ..block(&n.to_string(), 560.0, 17.0, 566.0, 17.0 + 1.3 * size) });
                    if n == 4 && with_note {
                        // The last page's note runs to the edge, under and beside the number.
                        blocks.push(Block {
                            size,
                            ..block("All rights reserved by the publisher.", 72.0, note_bottom, 300.0, note_bottom + 1.3 * size)
                        });
                    }
                    Page { width: 612.0, height: 792.0, blocks, ..Page::default() }
                })
                .collect();
            let doc = craft_docx::read(&docx(&pages, "Note")).unwrap();
            let sections: Vec<&craft_wordmodel::SectionProps> = doc.sections().into_iter().map(|(_, s)| s).collect();
            assert_eq!(sections.len(), pages.len());
            let framed = |id: Option<u32>| {
                doc.parts.get(&id.unwrap_or(u32::MAX)).is_some_and(|p| {
                    p.blocks
                        .iter()
                        .any(|b| matches!(&**b, craft_wordmodel::Block::Para(p) if p.props.frame.as_ref().is_some_and(|f| f.v_anchor == "page")))
                })
            };
            let last = sections[3];
            assert!(last.footers.default.is_some(), "{size}: the page number is a footer");
            assert_eq!(framed(last.footers.default), with_note, "{size} {with_note}");
            // A framed footer starts at the page's edge: Word ends the body above the part's line.
            assert_eq!(last.footer == 0.0, with_note, "{size} {with_note}: {}", last.footer);
            assert_eq!(f64::from(last.margin_bottom) < note_bottom, with_note, "{size} {with_note}: {}", last.margin_bottom);
            assert!(f64::from(sections[0].margin_bottom) > note_bottom, "{size}: {}", sections[0].margin_bottom);
        }
    }
}

/// A tagged cell whose column span reaches a slot a cell above covers by its row span does not
/// take that slot: every cell a row span covers keeps its place below it.
#[test]
fn tagged_spans_that_overlap_keep_the_cells_above() {
    let tag = |row: u32, cell: u32, row_span: u32, col_span: u32| Some(CellTag { table: 1, row, cell, row_span, col_span, ..CellTag::default() });
    let at = |t: &str, x0: f64, y0: f64, cell| Block { cell, size: 10.0, ..block(t, x0, y0, x0 + 40.0, y0 + 10.0) };
    let blocks = vec![
        at("Alpha", 72.0, 700.0, tag(10, 101, 1, 1)),
        at("Beta", 172.0, 700.0, tag(10, 102, 2, 1)),
        at("Gamma", 72.0, 680.0, tag(11, 111, 1, 2)),
    ];
    for t in tables(&blocks, &[]).0 {
        for (r, row) in t.rows.iter().enumerate() {
            let mut col = 0;
            for c in row {
                for below in 1..=c.rows_below {
                    let mut at = 0;
                    let covered = t.rows.get(r + below).is_some_and(|next| {
                        next.iter().any(|n| {
                            let here = at == col;
                            at += n.span.max(1);
                            here && n.merged
                        })
                    });
                    assert!(covered, "{:?}", t.rows);
                }
                col += c.span.max(1);
            }
        }
    }
}

/// A spanned table whose last column is narrow ends past that column's start, not on the rule
/// that starts it.
#[test]
fn a_spanned_tables_narrow_last_column_keeps_its_width() {
    let tag = |row: u32, cell: u32, col_span: u32| Some(CellTag { table: 1, row, cell, row_span: 1, col_span, ..CellTag::default() });
    let at = |t: &str, x0: f64, x1: f64, y0: f64, cell| Block { cell, size: 10.0, ..block(t, x0, y0, x1, y0 + 10.0) };
    let blocks = vec![
        at("Heading", 25.0, 80.0, 252.0, tag(10, 101, 2)),
        at("#", 165.0, 171.0, 252.0, tag(10, 102, 1)),
        at("Alpha", 25.0, 55.0, 227.0, tag(11, 111, 1)),
        at("Beta", 100.0, 130.0, 227.0, tag(11, 112, 1)),
        at("1", 165.0, 171.0, 227.0, tag(11, 113, 1)),
    ];
    let v = |x: f64| [x - 0.25, 220.0, x + 0.25, 270.0];
    let h = |y: f64| [20.0, y - 0.25, 200.0, y + 0.25];
    let rules = vec![v(20.0), v(95.0), v(160.0), v(200.0), h(270.0), h(245.0), h(220.0)];
    let (found, _) = tables(&blocks, &rules);
    assert_eq!(found.len(), 1, "{found:?}");
    let t = &found[0];
    let last = t.cols.last().copied().unwrap_or(f64::MAX);
    assert!(t.rect[2] > last + 1.0, "{:?} {:?}", t.cols, t.rect);
}

/// A tagged table with spans is laid out as its tags place the cells: a header spanning two rows
/// (by `RowSpan`, or drawn down beside the next row though its tags leave `RowSpan` out), one
/// spanning two columns over its sub-headers, and a header whose words the tags put in a
/// paragraph outside the table, all in their columns, the tall headers merged down.
#[test]
fn a_tagged_table_keeps_its_row_and_column_spans() {
    let tag = |row: u32, cell: u32, row_span: u32, col_span: u32| Some(CellTag { table: 1, row, cell, row_span, col_span, ..CellTag::default() });
    let at =
        |t: &str, x0: f64, x1: f64, y0: f64, y1: f64, cell| Block { cell, size: 10.0, font: "BCDEEE+Calibri".into(), ..block(t, x0, y0, x1, y1) };
    let stray = |t: &str, y0: f64| Block { element: Some(99), ..at(t, 72.0, 120.0, y0, y0 + 10.0, None) };
    let blocks = vec![
        stray("Disability", 685.0),
        stray("Category", 673.0),
        at("Participants", 140.0, 200.0, 675.0, 685.0, tag(10, 101, 2, 1)),
        at("Ballots Incomplete", 220.0, 280.0, 668.0, 700.0, tag(10, 102, 1, 1)),
        at("Results", 345.0, 380.0, 690.0, 700.0, tag(10, 103, 1, 2)),
        at("Accuracy", 300.0, 345.0, 670.0, 680.0, tag(11, 111, 1, 1)),
        at("Time", 380.0, 420.0, 670.0, 680.0, tag(11, 112, 1, 1)),
        at("Blind", 72.0, 100.0, 640.0, 650.0, tag(12, 121, 1, 1)),
        at("5", 150.0, 156.0, 640.0, 650.0, tag(12, 122, 1, 1)),
        at("4", 230.0, 236.0, 640.0, 650.0, tag(12, 123, 1, 1)),
        at("34.5%", 300.0, 330.0, 640.0, 650.0, tag(12, 124, 1, 1)),
        at("1199 sec", 380.0, 420.0, 640.0, 650.0, tag(12, 125, 1, 1)),
    ];
    // Its ruled frame: no rule inside a merged cell, the columns starting at their rules.
    let v = |x: f64, y0: f64, y1: f64| [x - 0.25, y0, x + 0.25, y1];
    let h = |y: f64, x0: f64, x1: f64| [x0, y - 0.25, x1, y + 0.25];
    let rules = vec![
        v(68.0, 635.0, 705.0),
        v(136.0, 635.0, 705.0),
        v(216.0, 635.0, 705.0),
        v(296.0, 635.0, 705.0),
        v(376.0, 635.0, 685.0),
        v(432.0, 635.0, 705.0),
        h(705.0, 68.0, 432.0),
        h(685.0, 296.0, 432.0),
        h(660.0, 68.0, 432.0),
        h(635.0, 68.0, 432.0),
    ];
    let ruled = Page { width: 612.0, height: 792.0, blocks: blocks.clone(), rules, ..Page::default() };
    let xml = part(&docx(&[ruled], "Spans"), "word/document.xml");
    for side in ["top", "left", "bottom", "right", "insideH", "insideV"] {
        assert!(xml.contains(&format!("<w:{side} w:val=\"single\"")), "{side}: {xml}");
    }
    assert!(
        xml.contains("<w:gridCol w:w=\"1360\"/><w:gridCol w:w=\"1600\"/><w:gridCol w:w=\"1600\"/><w:gridCol w:w=\"1600\"/><w:gridCol w:w=\"1120\"/>"),
        "{xml}"
    );
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let xml = part(&docx(&[p], "Spans"), "word/document.xml");
    assert_eq!(xml.matches("<w:tbl>").count(), 1, "{xml}");
    // Each cell's text, a line break read as a space.
    let text = |cell: &str| cell.split("<w:t xml:space=\"preserve\">").skip(1).filter_map(|t| t.split("</w:t>").next()).collect::<Vec<_>>().join(" ");
    let rows: Vec<Vec<String>> = xml.split("<w:tr>").skip(1).map(|r| r.split("<w:tc>").skip(1).map(text).collect()).collect();
    assert_eq!(rows.first().map(|r| r.join("|")).unwrap_or_default(), "Disability Category|Participants|Ballots Incomplete|Results", "{rows:?}");
    assert_eq!(rows.get(1).map(|r| r.join("|")).unwrap_or_default(), "|||Accuracy|Time", "{rows:?}");
    assert_eq!(rows.get(2).map(|r| r.join("|")).unwrap_or_default(), "Blind|5|4|34.5%|1199 sec", "{rows:?}");
    assert_eq!(xml.matches("<w:vMerge w:val=\"restart\"/>").count(), 3, "{xml}");
    assert_eq!(xml.matches("<w:vMerge/>").count(), 3, "{xml}");
    assert!(xml.contains("<w:gridSpan w:val=\"2\"/>"), "{xml}");
    // The cells keep their font.
    let blind = xml.split("Blind").next().and_then(|before| before.rsplit("<w:r>").next()).unwrap_or_default();
    assert!(blind.contains("w:ascii=\"Calibri\""), "{blind}");
    // Hostile spans: as wide and tall as a number allows. The table keeps every cell's text.
    let huge = vec![
        at("Wide", 72.0, 120.0, 690.0, 700.0, tag(10, 101, u32::MAX, u32::MAX)),
        at("Next", 140.0, 200.0, 690.0, 700.0, tag(10, 102, 1, 1)),
        at("Below", 72.0, 120.0, 670.0, 680.0, tag(11, 111, 1, 1)),
    ];
    let p = Page { width: 612.0, height: 792.0, blocks: huge, ..Page::default() };
    let xml = part(&docx(&[p], "Spans"), "word/document.xml");
    assert!(["Wide", "Next", "Below"].iter().all(|t| xml.contains(t)), "{xml}");
}

/// Numbered paragraphs are items of Word numbered lists that show the same numbers: a list goes
/// on across a paragraph between its items, starts again where the numbers do, and a lettered
/// label is a lettered list. A number that is not a label stays text.
#[test]
fn numbered_paragraphs_are_word_numbered_lists() {
    let blocks = vec![
        line("1. Remove the kitchen cabinets.", 72.0, 300.0, 700.0),
        line("2. Install the new sink.", 72.0, 250.0, 680.0),
        line("Then, once the plumbing is inspected:", 72.0, 320.0, 660.0),
        line("3. Paint the walls.", 72.0, 220.0, 640.0),
        line("1. Order the tiles.", 72.0, 220.0, 600.0),
        line("a) Floor tiles first.", 90.0, 240.0, 580.0),
        line("1.5 mm sheeting goes under them.", 72.0, 320.0, 540.0),
        line("J. Smith signs for the delivery.", 72.0, 320.0, 520.0),
        line("300. ACM New York, NY, USA, 1998.", 72.0, 320.0, 500.0),
    ];
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let d = docx(&[p], "Numbers");
    let xml = part(&d, "word/document.xml");
    let nums: Vec<&str> = xml.split("<w:numId w:val=\"").skip(1).filter_map(|s| s.split('"').next()).collect();
    assert_eq!(nums.len(), 5, "{xml}");
    assert!(nums[0] == nums[1] && nums[1] == nums[2], "1, 2 and 3 are one list: {nums:?}");
    assert!(nums[3] != nums[2] && nums[4] != nums[3], "a restart and a lettered list are lists of their own: {nums:?}");
    assert_eq!(word_list_items(vec![line("1. Remove the kitchen cabinets.", 72.0, 300.0, 700.0)]), ["Remove the kitchen cabinets."]);
    for text in ["1.5 mm sheeting goes under them.", "J. Smith signs for the delivery.", "300. ACM New York, NY, USA, 1998."] {
        assert!(xml.contains(text), "{text} stays text: {xml}");
    }
    let numbering = part(&d, "word/numbering.xml");
    assert!(numbering.contains("<w:lvlText w:val=\"%1.\"/>") && numbering.contains("<w:numFmt w:val=\"lowerLetter\"/>"), "{numbering}");
}

/// The labels a numbered list item can open with, and look-alikes that are not labels.
#[test]
fn number_labels_are_read_strictly() {
    use crate::flow::{Numbering, number_of};
    assert_eq!(number_of("12."), Some((Numbering::Dot, 12)));
    assert_eq!(number_of("3)"), Some((Numbering::Paren, 3)));
    assert_eq!(number_of("c)"), Some((Numbering::LetterParen, 3)));
    for not in ["0.", "1234.", "1.5", "a.", "A)", "J.", "", ")", "1", "1.)", "١."] {
        assert_eq!(number_of(not), None, "{not}");
    }
}

/// On a page whose tags mark its headings, the tags say which paragraphs are headings: a large
/// line tagged as a paragraph is body text, a small one tagged `H1` a heading. A page with no
/// heading tags keeps telling headings by size.
#[test]
fn heading_tags_decide_the_headings() {
    let tagged = |t: &str, size: f64, y: f64, l: u8| Block { size, tag_level: Some(l), ..line(t, 72.0, 400.0, y) };
    let styles = |blocks: Vec<Block>| {
        let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
        let xml = part(&docx(&[p], "Tags"), "word/document.xml");
        xml.split("<w:p>")
            .skip(1)
            .map(|p| p.split("<w:pStyle w:val=\"").nth(1).and_then(|s| s.split('"').next()).unwrap_or("").to_string())
            .collect::<Vec<_>>()
    };
    let body = |y: f64| tagged("Ordinary body text runs along at the body size.", 10.0, y, 0);
    let page = vec![tagged("Example table", 10.0, 700.0, 1), tagged("This is an example of a data table.", 16.0, 680.0, 0), body(660.0), body(640.0)];
    assert_eq!(styles(page), ["Heading1", "", "", ""]);
    // Untagged, the large line is a heading by its size.
    let plain = vec![
        Block { size: 16.0, ..line("A large line.", 72.0, 400.0, 700.0) },
        Block { tag_level: None, ..body(660.0) },
        Block { tag_level: None, ..body(640.0) },
    ];
    assert_eq!(styles(plain).first().map(String::as_str), Some("Heading1"));
}

/// A positioned page (a form) keeps its drawing: its filled cells as boxes and its rules as lines
/// in their colours and thicknesses, behind the text, a box's edge stroked in pieces drawn as one
/// line. White paper is no box, and a hostile number of rules stays capped.
#[test]
fn a_positioned_page_keeps_its_boxes_and_lines() {
    // The turned stamp across the text makes the page positioned.
    let stamp = Block { rotation: 90.0, ..line("VOID", 200.0, 212.0, 400.0) };
    let field = line("Name (as shown on your income tax return)", 72.0, 300.0, 700.0);
    let h = |y: f64, x0: f64, x1: f64| [x0, y, x1, y];
    let v = |x: f64, y0: f64, y1: f64| [x, y0, x, y1];
    // A box from 72 to 540 across, 690 to 720 up, its top edge stroked in two pieces; and a field
    // underline at 660.
    let rules = vec![
        h(720.0, 72.0, 300.0),
        h(720.0, 300.0, 540.0),
        h(690.0, 72.0, 540.0),
        v(72.0, 690.0, 720.0),
        v(540.0, 690.0, 720.0),
        h(660.0, 72.0, 300.0),
    ];
    let red = Some([0.8, 0.0, 0.0]);
    let rule_colors = vec![None, None, None, None, None, red];
    let rule_widths = vec![1.0, 1.0, 1.0, 1.0, 1.0, 2.0];
    let fills = vec![Fill { rect: [72.0, 600.0, 200.0, 620.0], color: [0.85, 0.9, 1.0] }, Fill { rect: [0.0, 0.0, 612.0, 300.0], color: [1.0; 3] }];
    let p = Page { width: 612.0, height: 792.0, blocks: vec![field, stamp], rules, rule_colors, rule_widths, fills, ..Page::default() };
    let xml = part(&docx(std::slice::from_ref(&p), "Form"), "word/document.xml");
    assert_eq!(xml.matches("prst=\"line\"").count(), 5, "four box edges and the underline: {xml}");
    // The box is filled in its colour (D9E6FF), the paper is not drawn (two text boxes and one
    // box), the underline is red and 2 pt.
    assert!(xml.contains("D9E6FF"), "{xml}");
    assert_eq!(xml.matches("prst=\"rect\"").count(), 3, "{xml}");
    assert!(xml.contains("<a:ln w=\"25400\"><a:solidFill><a:srgbClr val=\"CC0000\"/>"), "{xml}");
    assert!(xml.matches("behindDoc=\"1\"").count() >= 6, "{xml}");
    // Hostile: far more rules than a page draws.
    let many =
        Page { rules: (0..5000).map(|k| h(10.0 + f64::from(k) * 0.15, 72.0, 80.0)).collect(), rule_colors: Vec::new(), rule_widths: Vec::new(), ..p };
    let xml = part(&docx(&[many], "Form"), "word/document.xml");
    assert!(xml.matches("prst=\"line\"").count() <= 2000, "capped");
}

/// A page of plain text with a turned identifier in its margin and a picture with labels set on
/// it flows: the stamp and the labels are text boxes at their places, the picture is anchored at
/// its own with the text kept above and below it, and everything else is paragraphs.
#[test]
fn a_margin_stamp_and_a_labelled_figure_do_not_position_the_page() {
    use craft_wordmodel::para::{Anchor, Wrap};
    let stamp = Block { rotation: 90.0, ..line("arXiv:0000.00000v1 [cs.PL] 1 Jan 2026", 20.0, 32.0, 300.0) };
    let mut blocks: Vec<Block> =
        (0..12).map(|k| line(&format!("Body line {k} of the paper, set in the column."), 72.0, 300.0, 700.0 - 14.0 * f64::from(k))).collect();
    blocks.push(line("loop", 90.0, 110.0, 400.0));
    blocks.push(line("exit", 200.0, 220.0, 360.0));
    blocks.push(stamp);
    let picture = Image { rect: [80.0, 340.0, 290.0, 440.0], size: [210.0, 100.0], ..page().images.remove(0) };
    let p = Page { width: 612.0, height: 792.0, blocks, images: vec![picture], ..Page::default() };
    let doc = craft_docx::read(&docx(std::slice::from_ref(&p), "Paper")).unwrap();
    let objects = body_objects(&doc);
    let mut boxes: Vec<String> =
        objects.iter().filter(|o| matches!(o, craft_wordmodel::InlineObject::Shape { .. })).map(|o| shape_text(&doc, o)).collect();
    boxes.sort();
    assert_eq!(boxes, ["arXiv:0000.00000v1 [cs.PL] 1 Jan 2026", "exit", "loop"], "only the stamp and the labels are text boxes");
    let paras: Vec<String> = body_paragraphs(&doc).iter().map(|p| p.plain_text()).filter(|t| t.starts_with("Body line")).collect();
    assert_eq!(paras.len(), 12, "the body flows: {paras:?}");
    let pic = objects
        .iter()
        .find_map(|o| if let craft_wordmodel::InlineObject::Image { float, .. } = o { Some(float) } else { None })
        .expect("the picture");
    assert_eq!((pic.wrap, pic.h_rel, pic.v_rel), (Wrap::TopAndBottom, Anchor::Page, Anchor::Page));
    assert_eq!((pic.x, pic.y), (80.0, 792.0 - 440.0), "at its place");
}

/// A paper's page: a title across the page, then two columns of running text.
fn two_column_page() -> Page {
    let mut blocks = vec![Block { size: 18.0, ..block("A Study of Two Columns", 150.0, 720.0, 460.0, 740.0) }];
    for k in 0..14 {
        let y = 680.0 - 30.0 * f64::from(k);
        blocks.push(block(&format!("Left paragraph {k} runs across the whole of the left column and wraps."), 72.0, y, 297.0, y + 24.0));
        blocks.push(block(&format!("Right paragraph {k} runs across the whole of the right column and wraps."), 315.0, y, 540.0, y + 24.0));
    }
    Page { width: 612.0, height: 792.0, blocks, ..Page::default() }
}

/// A column is as wide as its text, and the gap between two columns is the room between their
/// text: a page number set near the page's edge, which sets the section's right margin, does not
/// widen the last column, and the first column ends where its text does, not at the gutter.
#[test]
fn columns_are_as_wide_as_their_text() {
    let mut page = two_column_page();
    // Each paragraph wraps after its first row, which reaches the column's edge.
    for b in page.blocks.iter_mut().skip(1) {
        let [x0, y0, x1, y1] = b.rect;
        b.row_boxes = vec![[x0, y1 - 12.0, x1, y1], [x0, y0, x0 + 100.0, y0 + 12.0]];
    }
    page.blocks.push(block("3", 572.0, 30.0, 580.0, 40.0));
    let xml = part(&docx(&[page], "Columns"), "word/document.xml");
    // Both columns 225 pt (4500 twips) wide, 18 pt (360 twips) apart: 72 to 297 and 315 to 540.
    assert!(xml.contains("<w:col w:w=\"4500\" w:space=\"360\"/><w:col w:w=\"4500\" w:space=\"0\"/>"), "{xml}");
}

/// A line that sticks out past the measure most of a column's wrapped lines end at (TeX's
/// overfull box, a line it could not break within the measure) does not widen the column: the
/// column is as wide as its text block, 225 pt, not as its widest line.
#[test]
fn an_overfull_line_does_not_widen_its_column() {
    let mut page = two_column_page();
    for b in page.blocks.iter_mut().skip(1) {
        let [x0, y0, x1, y1] = b.rect;
        b.row_boxes = vec![[x0, y1 - 12.0, x1, y1], [x0, y0, x0 + 100.0, y0 + 12.0]];
    }
    // One paragraph of the left column has its first line run 5 pt past the others.
    if let Some(b) = page.blocks.get_mut(3) {
        b.rect[2] = 302.0;
        if let Some(row) = b.row_boxes.first_mut() {
            row[2] = 302.0;
        }
    }
    page.blocks.push(block("3", 572.0, 30.0, 580.0, 40.0));
    let xml = part(&docx(&[page], "Overfull"), "word/document.xml");
    assert!(xml.contains("<w:col w:w=\"4500\" w:space=\"360\"/><w:col w:w=\"4500\" w:space=\"0\"/>"), "{xml}");
}

/// A table ruled as a grid above the columns is one object across them, though its cells stand
/// each on one side of the gutter or reach into it from both sides: its text is the band above,
/// and the gutter is found in the columns' text below it. Without the grid, the cells that stand
/// on one side are that column's.
#[test]
fn a_ruled_table_above_the_columns_is_the_band_above() {
    for size in [10.0, 12.0] {
        let mut page = two_column_page();
        page.blocks.remove(0);
        for b in &mut page.blocks {
            b.size = size;
        }
        // Two ruled rows over the columns, of cells at 72, 180, 309 and 420 to 540.
        let (top, mid, bottom) = (770.0, 750.0, 712.0);
        let edges = [72.0, 180.0, 309.0, 420.0, 540.0];
        let cell = |t: &str, x0: f64, x1: f64, y1: f64| Block { size, ..block(t, x0, y1 - size, x1, y1) };
        page.blocks.extend([
            cell("1", 76.0, 90.0, top - 4.0),
            cell("(a) Amount of tips reported by the employer", 185.0, 305.0, top - 4.0),
            cell("(b) Tips", 312.0, 415.0, top - 4.0),
            cell("(c) Greater of (a) or (b)", 424.0, 536.0, top - 4.0),
            cell("A", 76.0, 90.0, mid - 4.0),
            cell("1,000", 185.0, 230.0, mid - 4.0),
            cell("2,000", 320.0, 360.0, mid - 4.0),
            cell("2,000", 424.0, 470.0, mid - 4.0),
        ]);
        let h = |y: f64| [72.0, y - 0.25, 540.0, y + 0.25];
        let v = |x: f64| [x - 0.25, bottom, x + 0.25, top];
        let grid: Vec<[f64; 4]> = [top, mid, bottom].into_iter().map(h).chain(edges.into_iter().map(v)).collect();
        let split = |rules: Vec<[f64; 4]>| crate::columns::columns(&Page { rules, ..page.clone() });
        let ruled = split(grid);
        assert!(ruled.as_ref().is_some_and(|s| s.columns.len() == 2), "{size}: {ruled:?}");
        let top_band: Vec<&str> = ruled.as_ref().map(|s| s.top.blocks.iter().map(|b| b.text.as_str()).collect()).unwrap_or_default();
        assert_eq!(top_band.len(), 8, "{size}: {top_band:?}");
        // Unruled, the cells that stand on one side are that column's text.
        let bare = split(Vec::new());
        assert!(bare.as_ref().is_none_or(|s| s.top.blocks.len() < 8), "{size}: {bare:?}");
    }
}

/// The band above two columns may hold a figure whose labels stand in one column's width, several
/// lines tall but narrower than the column's measure: they are the figure's, and the page is
/// still in columns. A piece as tall that fills the column's measure is a column's paragraph,
/// which the band does not hold.
#[test]
fn a_figure_label_in_the_band_above_is_no_column_paragraph() {
    for size in [10.0, 12.0] {
        let page = |label_right: f64| {
            let mut blocks = vec![
                Block { size: 1.5 * size, ..block("Where the money comes from and where it goes", 72.0, 740.0, 540.0, 760.0) },
                Block { size, ..block("Figure 1. Income and outlays, shown as shares of the whole.", 72.0, 600.0, 540.0, 600.0 + size) },
                // Five lines of a label, 60 pt from the column's left edge.
                Block {
                    size,
                    ..block("Social security, Medicare, unemployment and other retirement taxes 25%", 132.0, 620.0, label_right, 620.0 + 5.2 * size)
                },
            ];
            for k in 0..14 {
                let y = 560.0 - 2.6 * size * f64::from(k);
                blocks.push(Block {
                    size,
                    ..block(&format!("Left paragraph {k} runs across the whole of the left column and wraps."), 72.0, y - 2.2 * size, 297.0, y)
                });
                blocks.push(Block {
                    size,
                    ..block(&format!("Right paragraph {k} runs across the whole of the right column and wraps."), 315.0, y - 2.2 * size, 540.0, y)
                });
            }
            Page { width: 612.0, height: 792.0, blocks, ..Page::default() }
        };
        let split = crate::columns::columns(&page(232.0));
        assert!(split.as_ref().is_some_and(|s| s.columns.len() == 2 && s.top.blocks.len() == 3), "{size}: {split:?}");
        assert!(crate::columns::columns(&page(295.0)).is_none(), "{size}: a paragraph filling the column in the band");
    }
}

/// A title and a line of introduction set over the first column, above a rule across both, are
/// the band above when the second column starts under the rule: columns start together, so the
/// rule is the band's foot, not a rule between a table's cells.
#[test]
fn a_rule_the_later_columns_start_under_ends_the_band_above() {
    for size in [10.0, 12.0] {
        let mut page = two_column_page();
        page.blocks.remove(0);
        for b in &mut page.blocks {
            b.size = size;
        }
        page.blocks.push(Block { size: 2.0 * size, ..block("Topics", 72.0, 740.0, 160.0, 740.0 + 2.0 * size) });
        page.blocks.push(Block { size, ..block("You can read these topics online.", 72.0, 715.0, 280.0, 715.0 + size) });
        page.rules = vec![[72.0, 708.0, 540.0, 708.5]];
        let split = crate::columns::columns(&page);
        assert!(split.as_ref().is_some_and(|s| s.columns.len() == 2 && s.top.blocks.len() == 2), "{size}: {split:?}");
        // The same rule with the second column's text reaching above it joins the two sides.
        page.blocks.push(Block { size, ..block("Right paragraph above the rule, set beside the introduction.", 315.0, 712.0, 540.0, 712.0 + size) });
        assert!(crate::columns::columns(&page).is_none_or(|s| s.top.blocks.len() != 2), "{size}");
    }
}

/// The band above may stand over any one column: a title and its introduction set over the second
/// column (as right-to-left text sets them over its first, rightmost column), above a rule across
/// both, are the band above when the first column starts under the rule.
#[test]
fn a_rule_under_a_title_over_any_one_column_ends_the_band_above() {
    for size in [10.0, 12.0] {
        let mut page = two_column_page();
        page.blocks.remove(0);
        for b in &mut page.blocks {
            b.size = size;
        }
        page.blocks.push(Block { size: 2.0 * size, ..block("Topics", 315.0, 740.0, 403.0, 740.0 + 2.0 * size) });
        page.blocks.push(Block { size, ..block("You can read these topics online.", 315.0, 715.0, 523.0, 715.0 + size) });
        page.rules = vec![[72.0, 708.0, 540.0, 708.5]];
        let split = crate::columns::columns(&page);
        assert!(split.as_ref().is_some_and(|s| s.columns.len() == 2 && s.top.blocks.len() == 2), "{size}: {split:?}");
        // The same rule with the first column's text reaching above it too joins the two sides.
        page.blocks.push(Block { size, ..block("Left paragraph above the rule, set beside the introduction.", 72.0, 712.0, 297.0, 712.0 + size) });
        assert!(crate::columns::columns(&page).is_none_or(|s| s.top.blocks.len() != 2), "{size}");
    }
}

/// Columns the PDF balanced above its page's foot end with a continuous section break, so Word
/// balances them too (ECMA-376 §17.18.77) and no column is broken; columns Word fills one after
/// another keep the PDF's division: a first column ended short of the foot, beside a longer
/// second, ends with a column break, and one that runs to the foot needs none.
#[test]
fn balanced_columns_end_on_their_page_and_others_keep_their_division() {
    use craft_wordmodel::section::SectionStart;
    for size in [10.0, 12.0] {
        let pitch = 2.6 * size;
        let columns = |left: u32, right: u32| {
            let mut blocks = Vec::new();
            for (x0, x1, rows, name) in [(72.0, 297.0, left, "Left"), (315.0, 540.0, right, "Right")] {
                for k in 0..rows {
                    let y = 700.0 - pitch * f64::from(k);
                    blocks.push(Block {
                        size,
                        ..block(&format!("{name} paragraph {k} runs across the whole of its column and wraps."), x0, y - 2.2 * size, x1, y)
                    });
                }
            }
            Page { width: 612.0, height: 792.0, blocks, ..Page::default() }
        };
        // A page of one column that runs to the foot, below an inch from the bottom, where a first
        // column of `to_foot` rows ends: it sets the margins.
        let to_foot = ((640.0 - 2.2 * size) / pitch).ceil() as u32 + 1;
        let foot = 700.0 - pitch * f64::from(to_foot - 1) - 2.2 * size;
        let line_at = |k: u32| foot + size + (700.0 - foot - size) * f64::from(k) / 23.0;
        let full = Page {
            width: 612.0,
            height: 792.0,
            blocks: (0..24)
                .map(|k| Block { size, ..block(&format!("Line {k} of a page set in one column."), 72.0, line_at(k) - size, 540.0, line_at(k)) })
                .collect(),
            ..Page::default()
        };
        // Per section, its columns and how the section after it starts.
        let sections = |left: u32, right: u32| {
            let doc = craft_docx::read(&docx(&[columns(left, right), full.clone()], "Columns")).unwrap();
            let mut secs: Vec<(u32, SectionStart)> =
                body_paragraphs(&doc).iter().filter_map(|p| p.section.as_ref()).map(|s| (s.columns.count, s.start)).collect();
            secs.push((doc.last_section.columns.count, doc.last_section.start));
            let breaks = body_paragraphs(&doc).iter().filter(|p| p.plain_text().contains(craft_wordmodel::para::COLUMN_BREAK)).count();
            let after = secs.windows(2).find(|w| w[0].0 == 2).map(|w| w[1].1);
            (after, breaks)
        };
        assert_eq!(sections(10, 10), (Some(SectionStart::Continuous), 0), "{size}: balanced");
        assert_eq!(sections(6, 10), (Some(SectionStart::NextPage), 1), "{size}: the first ended short");
        assert_eq!(sections(10, 6), (Some(SectionStart::NextPage), 1), "{size}: the last ended well short of the first");
        assert_eq!(sections(to_foot, 10), (Some(SectionStart::NextPage), 0), "{size}: the first runs to the foot");
    }
}

/// A first column that ends short of the foot inside a paragraph the second goes on with (one
/// element of a Tagged PDF) was ended there by balancing, not by a break between paragraphs: the
/// columns end with a continuous section break, so Word balances them too, though balancing left
/// the last column shorter. Without the paragraph running on, the same columns were filled in
/// turn.
#[test]
fn a_paragraph_cut_short_of_the_foot_shows_balanced_columns() {
    use craft_wordmodel::section::SectionStart;
    let size = 10.0;
    let pitch = 2.6 * size;
    let columns = |run_on: bool| {
        let mut blocks = Vec::new();
        for (c, (x0, x1, rows, name)) in [(72.0, 297.0, 10_u32, "Left"), (315.0, 540.0, 7, "Right")].into_iter().enumerate() {
            for k in 0..rows {
                let y = 700.0 - pitch * f64::from(k);
                // Elements 0.. for the left column's paragraphs, 100.. for the right's; the right's
                // first is the left's last when the paragraph runs on.
                let element = if run_on && c == 1 && k == 0 { 9 } else { 100 * c as u32 + k };
                blocks.push(Block {
                    size,
                    element: Some(element),
                    ..block(&format!("{name} paragraph {k} runs across the whole of its column and wraps."), x0, y - 2.2 * size, x1, y)
                });
            }
        }
        Page { width: 612.0, height: 792.0, blocks, ..Page::default() }
    };
    // A page of one column that runs to the foot sets the margins.
    let full = Page {
        width: 612.0,
        height: 792.0,
        blocks: (0..24)
            .map(|k| {
                let y = 72.0 + 26.0 * f64::from(k);
                Block { size, ..block(&format!("Line {k} of a page set in one column."), 72.0, y, 540.0, y + size) }
            })
            .collect(),
        ..Page::default()
    };
    let after = |run_on: bool| {
        let doc = craft_docx::read(&docx(&[columns(run_on), full.clone()], "Columns")).unwrap();
        let mut secs: Vec<(u32, SectionStart)> =
            body_paragraphs(&doc).iter().filter_map(|p| p.section.as_ref()).map(|s| (s.columns.count, s.start)).collect();
        secs.push((doc.last_section.columns.count, doc.last_section.start));
        secs.windows(2).find(|w| w[0].0 == 2).map(|w| w[1].1)
    };
    assert_eq!(after(true), Some(SectionStart::Continuous), "cut short by balancing");
    assert_eq!(after(false), Some(SectionStart::NextPage), "filled in turn");
}

/// A page set in two columns is a Word section of two columns as wide as the PDF's, the left
/// column's text before the right's with no forced break between them, and the title above them
/// in a section of one column.
#[test]
fn a_two_column_page_is_two_word_columns() {
    let xml = part(&docx(&[two_column_page()], "Paper"), "word/document.xml");
    // 72..297 and 315..540: 225 pt columns (4500 twips) 18 pt (360) apart.
    assert_eq!(xml.matches("w:num=\"2\"").count(), 1, "{xml}");
    assert!(xml.contains("<w:col w:w=\"4500\" w:space=\"360\"/><w:col w:w=\"4500\""), "{xml}");
    let (last_left, first_right) = (xml.find("Left paragraph 13").unwrap_or(usize::MAX), xml.find("Right paragraph 0").unwrap_or(0));
    assert!(last_left < first_right, "left, then right");
    assert!(!xml.contains("w:type=\"column\""), "the text runs on from one column to the next");
    // The title's section ends before the columns, in one column; the columns' starts below it.
    let title = xml.find("A Study of Two Columns").unwrap_or(usize::MAX);
    let first_sect = xml.find("<w:sectPr").unwrap_or(0);
    assert!(title < first_sect && first_sect < last_left, "{xml}");
    assert!(xml.contains("<w:type w:val=\"continuous\"/>"), "{xml}");
}

/// A tagged paragraph that the left column ends with a word broken at a hyphen and the right
/// column goes on with is one paragraph in Word, its word whole behind a soft hyphen: Word runs
/// it on from one column into the next.
#[test]
fn a_tagged_paragraph_runs_on_into_the_next_column() {
    let mut p = two_column_page();
    let last_left = p.blocks.iter().rposition(|b| b.text.starts_with("Left")).unwrap_or(0);
    let first_right = p.blocks.iter().position(|b| b.text.starts_with("Right paragraph 0")).unwrap_or(0);
    if let Some(b) = p.blocks.get_mut(last_left) {
        b.text = "The last paragraph received by the left column ends with a word re-".into();
        b.element = Some(41);
    }
    if let Some(b) = p.blocks.get_mut(first_right) {
        b.text = "ceived at the top of the right column.".into();
        b.element = Some(41);
    }
    assert!(crate::columns::columns(&p).is_some_and(|s| s.columns.len() == 2), "the page is in columns");
    let xml = part(&docx(&[p], "Paper"), "word/document.xml");
    let joined = xml.find("word re</w:t><w:softHyphen/><w:t xml:space=\"preserve\">ceived at the top");
    assert!(joined.is_some(), "{xml}");
}

/// Two columns of an instruction booklet stand a little less than an em of their text apart: a
/// gutter of 10 pt between columns of 12 pt text still splits the page.
#[test]
fn columns_a_little_less_than_an_em_apart_are_columns() {
    let mut p = two_column_page();
    for b in p.blocks.iter_mut().filter(|b| b.rect[0] >= 315.0) {
        b.rect[0] -= 8.0;
    }
    let split = crate::columns::columns(&p).map(|s| (s.columns.len(), s.gutters));
    assert!(split.as_ref().is_some_and(|(n, g)| *n == 2 && g.len() == 1 && g[0][1] - g[0][0] < 12.0), "{split:?}");
}

/// Whether a gap between two stretches of text is a gutter depends on the page's word spaces: at
/// any text size, a gap of more than three word spaces parts columns set with tight spacing, and
/// the same gap on a page whose words stand half as far apart as it is wide is no gutter.
#[test]
fn a_gutter_is_wider_than_the_word_spaces_beside_it() {
    for size in [9.0, 12.0] {
        let page = |space: f64, gutter: f64| {
            let width = 30.0 * size;
            let mut blocks = Vec::new();
            for k in 0..14 {
                let top = 700.0 - 2.6 * size * f64::from(k);
                for x0 in [72.0, 72.0 + width + gutter] {
                    // Two rows of words of 3 em, `space` apart, filling the column.
                    let row = |y1: f64| {
                        let mut words = Vec::new();
                        let mut x = x0;
                        while x + 3.0 * size <= x0 + width {
                            words.push([x, y1 - size, x + 3.0 * size, y1]);
                            x += 3.0 * size + space;
                        }
                        words
                    };
                    let rows = vec![row(top), row(top - 1.2 * size)];
                    let text = format!("Paragraph {k} at {x0} runs across the whole of its column and wraps.");
                    blocks.push(Block { size, row_words: rows, ..block(&text, x0, top - 2.2 * size, x0 + width, top) });
                }
            }
            Page { width: 72.0 * 2.0 + 2.0 * width + gutter, height: 792.0, blocks, ..Page::default() }
        };
        let columns = |p: &Page| crate::columns::columns(p).is_some_and(|s| s.columns.len() == 2);
        assert!(columns(&page(0.2 * size, 0.9 * size)), "{size}: tight spaces, a gutter of more than three");
        assert!(!columns(&page(0.4 * size, 0.9 * size)), "{size}: a gutter of two spaces");
    }
}

/// A justified page stretches the spaces of every row of a paragraph but its last, which keeps the
/// face's natural spacing: a gutter is counted in natural spaces. Columns of justified text a
/// little less than an em apart (well over two natural spaces, under three stretched ones) are
/// columns; the same page with a gap of one and a half natural spaces is not.
#[test]
fn a_gutter_is_counted_in_the_natural_spaces_of_last_lines() {
    for size in [12.0, 16.0] {
        let page = |gutter: f64| {
            let width = 30.0 * size;
            let mut blocks = Vec::new();
            for k in 0..10 {
                let top = 700.0 - 4.0 * size * f64::from(k);
                for x0 in [72.0, 72.0 + width + gutter] {
                    // Words of 3 em: the first rows justified to the column, `0.4` em apart, the
                    // last ragged, `0.25` em apart.
                    let row = |y1: f64, space: f64, end: f64| {
                        let mut words = Vec::new();
                        let mut x = x0;
                        while x + 3.0 * size <= end {
                            words.push([x, y1 - size, x + 3.0 * size, y1]);
                            x += 3.0 * size + space;
                        }
                        words
                    };
                    let rows = vec![
                        row(top, 0.4 * size, x0 + width),
                        row(top - 1.2 * size, 0.4 * size, x0 + width),
                        row(top - 2.4 * size, 0.25 * size, x0 + 0.6 * width),
                    ];
                    let text = format!("Paragraph {k} at {x0} is justified across its column, its last line ragged.");
                    blocks.push(Block { size, row_words: rows, ..block(&text, x0, top - 3.4 * size, x0 + width, top) });
                }
            }
            Page { width: 72.0 * 2.0 + 2.0 * width + gutter, height: 792.0, blocks, ..Page::default() }
        };
        let columns = |p: &Page| crate::columns::columns(p).is_some_and(|s| s.columns.len() == 2);
        assert!(columns(&page(0.75 * size)), "{size}: three natural spaces apart");
        assert!(!columns(&page(0.375 * size)), "{size}: one and a half natural spaces apart");
    }
}

/// A rule drawn across both columns above them is no border of a column's first paragraph, which
/// it would push down; a rule under a paragraph inside its column still is. The rule across is
/// drawn where the page has it, a line behind the text.
#[test]
fn a_rule_across_both_columns_is_no_column_paragraph_border() {
    use craft_wordmodel::para::{Anchor, ShapeKind, Wrap};
    let mut p = two_column_page();
    p.blocks.remove(0);
    p.rules = vec![[72.0, 712.0, 540.0, 712.5], [72.0, 677.0, 297.0, 677.5]];
    let doc = craft_docx::read(&docx(&[p], "Paper")).unwrap();
    let bordered: Vec<(String, bool)> = body_paragraphs(&doc)
        .iter()
        .filter_map(|p| p.props.borders.as_ref().map(|b| (p.plain_text(), b.top.as_ref().is_some_and(|l| l.width > 0.0))))
        .collect();
    assert_eq!(bordered.len(), 1, "{bordered:?}");
    assert!(bordered.iter().all(|(text, top)| text.starts_with("Left paragraph 0") && !top), "{bordered:?}");
    let across: Vec<_> = body_objects(&doc)
        .into_iter()
        .filter_map(|o| match o {
            craft_wordmodel::InlineObject::Shape { kind: ShapeKind::Line, w, float, .. } => Some((*w, float.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(across.len(), 1, "{across:?}");
    let (w, float) = &across[0];
    // 468 pt wide, 80 pt from the top (792 - 712.5, plus half its height), placed on the page.
    assert!((f64::from(*w) - 468.0).abs() < 1.0 && (f64::from(float.x) - 72.0).abs() < 1.0 && (f64::from(float.y) - 79.75).abs() < 1.0, "{across:?}");
    assert!(float.wrap == Wrap::BehindText && float.h_rel == Anchor::Page && float.v_rel == Anchor::Page, "{float:?}");
}

/// A page whose upper part holds full-width listings and captions sets the text below them in two
/// columns: the listings reach part of the way across, over the gutter, and the captions stand low
/// on the page, but the columns are still two Word columns, the listings and captions above them.
#[test]
fn columns_below_full_width_figures_are_word_columns() {
    let listing = |top: f64| -> Vec<Block> {
        (0..10).map(|k| line(&format!("v{k} := ld state[{k}] // load a value from the record"), 72.0, 380.0, top - 14.0 * f64::from(k))).collect()
    };
    let caption = |n: u32, y: f64| line(&format!("Figure {n}. A listing of the program, compiled for the trace and set full width."), 72.0, 540.0, y);
    let mut blocks = listing(700.0);
    blocks.push(caption(1, 545.0));
    blocks.extend(listing(520.0));
    blocks.push(caption(2, 365.0));
    for k in 0..12 {
        let y = 330.0 - 14.0 * f64::from(k);
        blocks.push(line(&format!("Left column line {k}, running text set across its column."), 72.0, 290.0, y));
        blocks.push(line(&format!("Right column line {k}, running text set across its column."), 322.0, 540.0, y));
    }
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let xml = part(&docx(&[p], "Paper"), "word/document.xml");
    assert_eq!(xml.matches("w:num=\"2\"").count(), 1, "{xml}");
    let at = |s: &str| xml.find(s).unwrap_or(usize::MAX);
    let first_sect = at("<w:sectPr");
    assert!(at("Figure 2.") < first_sect && first_sect < at("Left column line 0"), "{xml}");
    assert!(at("Left column line 11") < at("Right column line 0"), "left, then right");
}

/// A page of one column, a two-column table with a cell per line, and a ruled table get no
/// columns; hostile geometry gives none and no panic.
#[test]
fn only_running_text_in_two_columns_is_word_columns() {
    let one: Vec<Block> =
        (0..20).map(|k| line(&format!("Line {k} of a page set in one column across its width."), 72.0, 540.0, 700.0 - 14.0 * f64::from(k))).collect();
    let mut cells = Vec::new();
    for k in 0..12 {
        cells.push(line(&format!("Item {k}"), 72.0, 120.0, 700.0 - 14.0 * f64::from(k)));
        cells.push(line(&format!("${k}.00"), 400.0, 440.0, 700.0 - 14.0 * f64::from(k)));
    }
    let mut ruled = two_column_page();
    ruled.rules = vec![[72.0, 500.0, 540.0, 500.0]];
    for page in [
        Page { width: 612.0, height: 792.0, blocks: one, ..Page::default() },
        Page { width: 612.0, height: 792.0, blocks: cells, ..Page::default() },
        ruled,
    ] {
        let xml = part(&docx(&[page], "One"), "word/document.xml");
        assert!(!xml.contains("w:num=\"2\""), "{xml}");
    }
    let mut nan = two_column_page();
    nan.blocks[3].rect = [f64::NAN, 0.0, f64::INFINITY, 1.0];
    let single = Page { blocks: vec![block("Alone", 72.0, 700.0, 540.0, 712.0)], ..two_column_page() };
    let many = Page {
        blocks: (0..10_000).map(|k| block("x", f64::from(k % 500), f64::from(k / 500), f64::from(k % 500) + 1.0, f64::from(k / 500) + 1.0)).collect(),
        ..two_column_page()
    };
    for page in [nan, single, many] {
        let _ = docx(&[page], "Hostile");
    }
}

/// The left and right edges of the three columns of an instruction booklet's page.
const THREE: [[f64; 2]; 3] = [[42.0, 209.0], [223.0, 391.0], [405.0, 570.0]];

/// A booklet's page: a title across the page, then three columns of running text, paragraphs of
/// four lines, the last one short.
fn three_column_page() -> Page {
    let mut blocks = vec![Block { size: 18.0, ..block("A Booklet in Three Columns", 150.0, 720.0, 460.0, 740.0) }];
    for (c, [x0, x1]) in THREE.iter().enumerate() {
        for k in 0..36u32 {
            let y = 690.0 - 14.0 * f64::from(k) - 6.0 * f64::from(k / 4);
            let end = if k % 4 == 3 { x0 + 0.5 * (x1 - x0) } else { *x1 };
            blocks.push(line(&format!("Column {c} line {k} runs on across its narrow column"), *x0, end, y));
        }
    }
    Page { width: 612.0, height: 792.0, blocks, ..Page::default() }
}

/// A page set in three columns is a Word section of three columns, each as wide as the PDF's,
/// each column's text after the one before it, and each paragraph measured from its own column's
/// left edge: no paragraph is pushed right by the columns before it.
#[test]
fn a_three_column_page_is_three_word_columns() {
    let zip = docx(&[three_column_page()], "Booklet");
    let xml = part(&zip, "word/document.xml");
    assert_eq!(xml.matches("w:num=\"3\"").count(), 1, "{xml}");
    // Three columns, each within a point of the PDF's width.
    let widths: Vec<f64> = xml.split("<w:col w:w=\"").skip(1).filter_map(|s| s.split('"').next()?.parse().ok()).collect();
    assert_eq!(widths.len(), 3, "{xml}");
    assert!(widths.iter().zip(THREE).all(|(w, [x0, x1])| (w / 20.0 - (x1 - x0)).abs() <= 1.0), "{widths:?}");
    let at = |s: &str| xml.find(s).unwrap_or_else(|| panic!("{s} is in the export"));
    assert!(at("Column 0 line 35") < at("Column 1 line 0"), "the first column, then the second");
    assert!(at("Column 1 line 35") < at("Column 2 line 0"), "the second column, then the third");
    let doc = craft_docx::read(&zip).unwrap();
    let indented: Vec<(String, Option<f32>)> = body_paragraphs(&doc)
        .iter()
        .filter(|p| p.plain_text().starts_with("Column"))
        .map(|p| (p.plain_text(), p.props.indent_left))
        .filter(|(_, l)| l.is_some_and(|l| l > 1.0))
        .collect();
    assert!(indented.is_empty(), "{indented:?}");
}

/// Three columns are taken only with the safeguards two have: text across a gutter between the
/// columns' text, a rule or a picture across one, a tagged table across one, a column too narrow
/// or nearly empty give no columns; hostile geometry gives none and no panic.
#[test]
fn only_running_text_in_three_columns_is_word_columns() {
    let columns_of = |p: &Page| crate::columns::columns(p).map(|s| (s.columns.len(), s.gutters.len()));
    assert_eq!(columns_of(&three_column_page()), Some((3, 2)));
    // A paragraph across the second gutter, in the middle of the columns of paragraphs (each
    // paragraph's lines one block, too tall for a band).
    let mut across = three_column_page();
    let lines = across.blocks.split_off(1);
    across.blocks.extend(lines.chunks(4).map(|c| {
        let rect = c.iter().map(|b| b.rect).reduce(|a, r| [a[0].min(r[0]), a[1].min(r[1]), a[2].max(r[2]), a[3].max(r[3])]).unwrap();
        Block { rect, text: c.iter().map(|b| b.text.as_str()).collect::<Vec<_>>().join(" "), ..c[0].clone() }
    }));
    assert_eq!(columns_of(&across), Some((3, 2)), "a page of paragraph blocks is in columns");
    across.blocks.push(line("A note set across two columns between their paragraphs.", 223.0, 570.0, 420.0));
    // A rule across the first gutter, between the columns' text.
    let mut ruled = three_column_page();
    ruled.rules = vec![[100.0, 500.0, 300.0, 500.0]];
    // A picture across the second gutter.
    let mut pictured = three_column_page();
    pictured.images = vec![Image { rect: [300.0, 300.0, 500.0, 400.0], ..page().images[0].clone() }];
    // The blocks of a tagged table, one in each column, between the columns' text.
    let mut table = three_column_page();
    for (k, b) in table.blocks.iter_mut().skip(1 + 18).step_by(36).enumerate() {
        b.cell = Some(CellTag { table: 1, row: 0, cell: u32::try_from(k).unwrap(), ..CellTag::default() });
    }
    // The second column holds two lines, though the third is full: columns fill in order.
    let mut sparse = three_column_page();
    sparse.blocks.retain(|b| !(220.0..400.0).contains(&b.rect[0]) || b.rect[3] > 680.0);
    for (name, p) in [("across", across), ("ruled", ruled), ("pictured", pictured), ("table", table), ("sparse", sparse)] {
        assert!(columns_of(&p).is_none_or(|(n, _)| n < 3), "{name}: {:?}", columns_of(&p));
    }
    // Hostile geometry: no panic.
    let base = three_column_page();
    let mut hostile = Vec::new();
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1e308, 1e308, 0.0] {
        let mut p = base.clone();
        for (k, b) in p.blocks.iter_mut().enumerate().step_by(3) {
            b.rect[k % 4] = bad;
            b.size = bad;
        }
        p.rules = vec![[bad, 0.0, 600.0, bad]];
        hostile.push(p);
    }
    // Columns squeezed into nothing, wider than the page, and overlapping one another.
    for k in [0.0, 1e-9, 1e9] {
        hostile.push(Page { blocks: base.blocks.iter().map(|b| Block { rect: b.rect.map(|v| v * k), ..b.clone() }).collect(), ..base.clone() });
    }
    hostile.push(Page {
        blocks: base.blocks.iter().map(|b| Block { rect: [b.rect[0], b.rect[1], b.rect[0] + 400.0, b.rect[3]], ..b.clone() }).collect(),
        ..base.clone()
    });
    // Many narrow columns of one character each.
    hostile.push(Page {
        blocks: (0..10_000)
            .map(|k| block("x", f64::from(k % 100) * 6.0, f64::from(k / 100), f64::from(k % 100) * 6.0 + 1.0, f64::from(k / 100) + 1.0))
            .collect(),
        ..base.clone()
    });
    for p in &hostile {
        if let Some(s) = crate::columns::columns(p) {
            assert!((2..=4).contains(&s.columns.len()) && s.gutters.len() + 1 == s.columns.len(), "{:?}", s.gutters);
        }
        let _ = docx(std::slice::from_ref(p), "Hostile");
    }
}

/// The three columns of [`three_column_page`] below `band`: a title in the first column and an
/// introduction across the other two, as a booklet opens a chapter.
fn under_a_band(band: Vec<Block>) -> Page {
    let mut p = three_column_page();
    p.blocks.retain(|b| b.rect[3] < 630.0);
    p.blocks.extend(band);
    p
}

/// Whether the Word document for `page` sets it in three columns with `title` above them.
fn three_columns_under(page: Page, title: &str) -> bool {
    let xml = part(&docx(&[page], "Booklet"), "word/document.xml");
    let at = |s: &str| xml.find(s).unwrap_or(usize::MAX);
    xml.matches("w:num=\"3\"").count() == 1 && at(title) < at("<w:sectPr") && at("<w:sectPr") < at("Column 0 line")
}

/// A booklet lays out the band above its columns as a tagged table: a title in the first column
/// beside an introduction over the other two. The table's cells are on both sides of a gutter,
/// but in the band, which flows in one column: the page is still three columns.
#[test]
fn a_layout_table_in_the_band_is_no_table_across_the_columns() {
    let cell = |k: u32, b: Block| Block { cell: Some(CellTag { table: 7, row: 0, cell: k, ..CellTag::default() }), ..b };
    let band = vec![
        cell(0, Block { size: 14.0, bold: true, ..block("Filing Basics", 42.0, 718.0, 196.0, 740.0) }),
        cell(1, line("These rules apply to everyone who files a return this year, wherever", 223.0, 570.0, 718.0)),
        cell(1, line("Have you tried filing online?", 233.0, 380.0, 700.0)),
        cell(1, line("It is the fastest way to get a refund, and it is free if you are eligible.", 223.0, 570.0, 686.0)),
    ];
    assert!(three_columns_under(under_a_band(band), "Filing Basics"));
}

/// A tagged table under the columns whose rows stand across the gutters, a cell in each column
/// on one line, is one object across them, as a ruled table is: it is the band below, and the page
/// is three columns. One with column text above and below it is between the columns' text, and
/// the page is not three columns.
#[test]
fn a_tagged_table_under_the_columns_is_in_the_band_below() {
    let mut p = three_column_page();
    for row in 0..3u32 {
        let y = 120.0 - 14.0 * f64::from(row);
        for (cell, (t, x0, x1)) in [("Single", 57.0, 140.0), ("under 65", 235.0, 300.0), ("$15,750", 456.0, 489.0)].into_iter().enumerate() {
            let tag = CellTag { table: 5, row, cell: u32::try_from(cell).unwrap(), ..CellTag::default() };
            p.blocks.push(Block { cell: Some(tag), ..line(t, x0, x1, y) });
        }
    }
    let split = crate::columns::columns(&p).expect("three columns");
    assert_eq!(split.columns.len(), 3);
    assert_eq!(split.bottom.blocks.iter().filter(|b| b.cell.is_some()).count(), 9, "{:?}", split.bottom.blocks);
    // The table moved up between the columns' text.
    for b in p.blocks.iter_mut().filter(|b| b.cell.is_some()) {
        b.rect[1] += 300.0;
        b.rect[3] += 300.0;
    }
    assert!(crate::columns::columns(&p).is_none_or(|s| s.columns.len() < 3));
}

/// A block with no extent (a zero-size mark a table's row holds, as a form's dot leaders can
/// leave) has no place to tell its part of a page in columns by: it goes with the content it
/// reads with, its table's (here the band below) wherever the content sets it, not the band
/// above. Untagged, it goes with the block before it in the content's order.
#[test]
fn a_block_with_no_extent_goes_with_what_it_reads_with() {
    let mut p = three_column_page();
    let dot = |x: f64, tag: Option<CellTag>| Block { cell: tag, size: 0.0, ..block(".", x, 120.0, x, 120.0) };
    // The table's header row, then a row of zero-size dots, then a row of figures.
    for (row, y) in [(0u32, Some(132.0)), (1, None), (2, Some(106.0))] {
        for (cell, (t, x0, x1)) in [("Type", 57.0, 140.0), ("Time", 235.0, 300.0), ("Cost", 456.0, 489.0)].into_iter().enumerate() {
            let tag = CellTag { table: 5, row, cell: u32::try_from(cell).unwrap(), ..CellTag::default() };
            p.blocks.push(match y {
                Some(y) => Block { cell: Some(tag), ..line(t, x0, x1, y) },
                None => dot(x1 + 20.0, Some(tag)),
            });
        }
    }
    // An untagged dot after the last block of the band below; and one of the table's with no
    // finite box, which the content sets right after the title: its table places it.
    p.blocks.push(dot(300.0, None));
    let tag = CellTag { table: 5, row: 1, cell: 9, ..CellTag::default() };
    p.blocks.insert(1, Block { rect: [f64::NAN; 4], ..dot(0.0, Some(tag)) });
    let split = crate::columns::columns(&p).expect("three columns");
    assert_eq!(split.columns.len(), 3);
    let dots = |page: &Page| page.blocks.iter().filter(|b| b.text == ".").count();
    assert_eq!(dots(&split.bottom), 5, "the dots go with the table: {:?}", split.bottom.blocks);
    assert_eq!(dots(&split.top), 0, "{:?}", split.top.blocks);
}

/// The end of a chapter in three columns over a burden table set across the page, as a booklet's
/// last page sets it: a few lines in each column, a title, a tagged table whose header cells and
/// figures stand across both gutters, and footnotes. The table is one object across the columns,
/// as a ruled table is: the gutters are looked for beside it, not through its cells, and its text
/// is not the page's running text when the share in columns is weighed. The page is three
/// columns over the band; without its table the band's text alone weighs as before.
#[test]
fn a_tagged_table_across_the_page_under_short_columns_is_in_the_band() {
    // Text of `n` characters.
    let text = |n: usize| "lorem ipsum dolor sit amet ".chars().cycle().take(n).collect::<String>();
    let at = |n: usize, r: [f64; 4]| Block { size: 10.0, ..block(&text(n), r[0], r[1], r[2], r[3]) };
    let mut blocks = vec![
        at(198, [42.0, 702.3, 213.9, 759.3]),
        at(44, [221.3, 736.8, 390.7, 759.3]),
        at(73, [221.3, 704.8, 390.9, 727.3]),
        at(115, [400.6, 725.3, 572.5, 759.3]),
        at(28, [400.6, 713.8, 572.5, 736.3]),
        Block { size: 12.0, bold: true, ..block("Estimated Average Burden for Each Kind of Filer, by Activity", 42.0, 688.0, 399.2, 705.2) },
    ];
    let cell = |table: u32, row: u32, cell: u32, n: usize, r: [f64; 4]| Block {
        size: 8.5,
        cell: Some(CellTag { table, row, cell, ..CellTag::default() }),
        ..at(n, r)
    };
    let header = [
        (0, 14, [362.7, 671.4, 428.1, 683.5]),
        (1, 20, [325.4, 656.3, 414.4, 668.4]),
        (2, 24, [520.8, 635.3, 562.7, 668.4]),
        (3, 16, [46.2, 609.7, 114.3, 621.8]),
        (4, 21, [170.5, 609.7, 216.6, 632.3]),
        (5, 11, [241.7, 609.7, 264.9, 632.3]),
        (6, 14, [295.9, 609.7, 328.3, 632.3]),
        (7, 13, [350.5, 609.7, 388.8, 632.3]),
        (8, 30, [403.3, 609.7, 452.6, 653.3]),
        (9, 9, [474.2, 609.7, 497.0, 632.3]),
    ];
    for (k, n, r) in header {
        let row = match k {
            0 => 0,
            1 | 2 => 1,
            _ => 2,
        };
        blocks.push(cell(1, row, k, n, r));
    }
    for (row, y) in [595.3, 583.7, 572.1, 560.5].into_iter().enumerate() {
        let row = u32::try_from(row).unwrap() + 3;
        let figures = [
            (14, 46.2, 125.0),
            (4, 165.1, 184.9),
            (2, 254.0, 262.5),
            (1, 315.0, 319.3),
            (1, 372.5, 376.7),
            (1, 431.1, 435.4),
            (1, 490.0, 494.2),
            (4, 531.6, 548.6),
        ];
        for (k, (n, x0, x1)) in figures.into_iter().enumerate() {
            blocks.push(cell(1, row, u32::try_from(k).unwrap(), n, [x0, y, x1, y + 9.4]));
        }
    }
    for (n, r) in [(52, [46.0, 537.2, 212.5, 546.1]), (37, [46.0, 526.2, 167.9, 535.1]), (261, [46.0, 504.2, 546.7, 524.1])] {
        blocks.push(cell(2, 0, 0, n, r));
    }
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let split = crate::columns::columns(&p).expect("three columns");
    assert_eq!(split.columns.len(), 3, "{:?}", split.gutters);
    assert_eq!(split.bottom.blocks.iter().filter(|b| b.cell.is_some_and(|c| c.table == 1)).count(), 42, "{:?}", split.bottom.blocks);
    assert!(split.columns.iter().all(|c| c.blocks.iter().all(|b| b.cell.is_none())));
    // The same page with as much text set across it in the band below, but no table: a few lines
    // side by side over a page of one column, not columns.
    let mut plain = p.clone();
    for b in plain.blocks.iter_mut().filter(|b| b.cell.is_some_and(|c| c.table == 1)) {
        b.cell = None;
        b.rect = [46.0, b.rect[1], 546.7, b.rect[3]];
    }
    assert!(crate::columns::columns(&plain).is_none_or(|s| s.columns.len() < 3));
}

/// A heading set at the foot of the first column, under all the columns' text and nearer the
/// band below than that text, heads the band (a chart's title over the chart across the page): it
/// is the band's, not the first column's last paragraph. One nearer the column text stays there.
#[test]
fn a_heading_over_the_band_below_is_in_the_band() {
    let heading = |y0: f64| Block { size: 14.0, bold: true, ..block("Chart A, For Most People", 42.0, y0, 190.0, y0 + 14.0) };
    let with = |y0: f64| {
        let mut p = three_column_page();
        p.blocks.push(heading(y0));
        p.blocks.push(line("If your filing status is single, then file a return if your income was at least the amount.", 57.0, 552.0, 100.0));
        p.blocks.push(line("If you were born on January 1, you are considered to be a year older at the end of the year.", 57.0, 552.0, 86.0));
        crate::columns::columns(&p)
    };
    let holds = |blocks: &[Block]| blocks.iter().any(|b| b.text.starts_with("Chart A"));
    // The columns end at 152; the band starts at 112.
    let split = with(120.0).expect("three columns");
    assert_eq!(split.columns.len(), 3);
    assert!(holds(&split.bottom.blocks) && !split.columns.iter().any(|c| holds(&c.blocks)), "{:?}", split.bottom.blocks);
    let split = with(136.0).expect("three columns");
    assert!(split.columns.first().is_some_and(|c| holds(&c.blocks)) && !holds(&split.bottom.blocks));
}

/// A title in the first column that reaches a little lower than the introduction beside it, over
/// the other two columns, is in the band above the columns with it, not the first column's text;
/// the rule under the band then crosses no column text, and the page is three columns.
#[test]
fn a_title_beside_the_band_is_in_the_band() {
    let band = vec![
        Block { size: 14.0, bold: true, ..block("Filing Basics", 42.0, 699.0, 196.0, 727.0) },
        line("These rules apply to everyone who files a return this year, wherever", 223.0, 570.0, 718.0),
        line("they live, and whatever they earn, unless a later section says otherwise.", 223.0, 570.0, 700.0),
    ];
    let mut p = under_a_band(band);
    p.rules = vec![[42.0, 695.0, 570.0, 695.0]];
    assert!(three_columns_under(p, "Filing Basics"));
}

/// A title set large in the first column, beside the introduction over the other two, may stand
/// taller than a band's short pieces: it is in the band, and the page is three columns.
#[test]
fn a_tall_title_beside_the_band_is_in_the_band() {
    let mut band = vec![Block { size: 23.0, bold: true, ..block("Line Instructions\nfor Forms\nOne and Two", 42.0, 656.0, 182.0, 740.0) }];
    for k in 0..6 {
        band.push(line(
            &format!("Introduction line {k} set across the second and third columns of the page."),
            223.0,
            570.0,
            726.0 - 14.0 * f64::from(k),
        ));
    }
    assert!(three_columns_under(under_a_band(band), "Line Instructions"));
}

/// A heading of three lines in the first column beside the band's introduction is in the band at
/// any size the export takes for a heading, a second-level one as much as a display title.
#[test]
fn a_heading_of_any_level_beside_the_band_is_in_the_band() {
    for size in [13.0, 16.0, 23.0] {
        let top = 740.0;
        let title = Block {
            size,
            bold: true,
            ..block(
                "Line Instructions
for Forms
One and Two",
                42.0,
                top - 3.6 * size,
                182.0,
                top,
            )
        };
        let mut band = vec![title];
        for k in 0..6 {
            band.push(line(
                &format!("Introduction line {k} set across the second and third columns of the page."),
                223.0,
                570.0,
                726.0 - 14.0 * f64::from(k),
            ));
        }
        assert!(three_columns_under(under_a_band(band), "Line Instructions"), "{size}");
    }
}

/// A ruled form header as Word draws it: a centred title row across the table, three rows of two
/// centred cells, and a centred row across the table under them, every cell boxed.
fn ruled_form_header() -> Page {
    let y = |top: f64| 792.0 - top;
    let cell = |t: &str, x0: f64, x1: f64, top: f64| Block { bold: true, ..block(t, x0, y(top + 11.0), x1, y(top)) };
    let blocks = vec![
        cell("IN THE UNITED STATES PATENT AND TRADEMARK OFFICE", 129.8, 482.2, 75.6),
        cell("Inventor:", 164.8, 219.5, 89.7),
        cell("Confirmation No.", 368.9, 465.5, 89.7),
        cell("Appln. No.", 153.1, 211.8, 104.0),
        cell("Art Unit:", 386.9, 443.5, 104.0),
        cell("Filed:", 171.1, 204.1, 118.3),
        cell("Examiner:", 386.9, 447.5, 118.3),
        cell("Title:", 288.0, 319.0, 132.6),
    ];
    let h = |top: f64| [72.0, y(top), 540.0, y(top)];
    let v = |x: f64, t0: f64, t1: f64| [x, y(t1), x, y(t0)];
    // A double rule under the title row, and the title's underline just over it.
    let rules = vec![
        h(74.0),
        [129.8, y(85.8), 482.2, y(85.8)],
        h(87.0),
        h(88.5),
        h(102.5),
        h(117.0),
        h(131.0),
        h(145.5),
        v(72.0, 74.0, 145.5),
        v(540.0, 74.0, 145.5),
        v(306.0, 88.5, 131.0),
    ];
    Page { width: 612.0, height: 792.0, blocks, rules, ..Page::default() }
}

/// The ruled form header stays one table: five rows, the title row and the last row across both
/// columns, the three in between of two cells; a double rule is one line, and each label stays
/// centred in its cell.
#[test]
fn a_ruled_header_with_rows_across_is_one_table() {
    let xml = part(&docx(&[ruled_form_header()], "Form"), "word/document.xml");
    assert_eq!(xml.matches("<w:tbl>").count(), 1, "{xml}");
    assert_eq!(xml.matches("<w:tr>").count() + xml.matches("<w:tr ").count(), 5, "{xml}");
    assert_eq!(xml.matches("<w:gridSpan w:val=\"2\"/>").count(), 2, "{xml}");
    // Every label is centred in its cell, as on the page.
    assert_eq!(xml.matches("<w:jc w:val=\"center\"/>").count(), 8, "{xml}");
    // Hostile grids: non-finite rules, and far more rules than a page draws.
    let mut bad = ruled_form_header();
    bad.rules.push([f64::NAN, 0.0, f64::INFINITY, 0.0]);
    let _ = docx(&[bad], "Form");
    let many = Page { rules: (0..6000).map(|k| [72.0, f64::from(k) * 0.1, 540.0, f64::from(k) * 0.1]).collect(), ..ruled_form_header() };
    let _ = docx(&[many], "Form");
}

/// A PDF's standard fonts and their clones are set in the Word family with the same widths.
#[test]
fn standard_fonts_are_set_in_their_word_families() {
    let family = |base: &str| {
        let p = Page {
            width: 612.0,
            height: 792.0,
            blocks: vec![Block { font: base.into(), ..block("Text", 72.0, 700.0, 200.0, 712.0) }],
            ..Page::default()
        };
        let xml = part(&docx(&[p], "Fonts"), "word/document.xml");
        xml.split("w:ascii=\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or_default().to_string()
    };
    assert_eq!(family("KUYGUP+NimbusRomNo9L-Regu"), "Times New Roman");
    assert_eq!(family("Times-Roman"), "Times New Roman");
    assert_eq!(family("Helvetica-Bold"), "Arial");
    assert_eq!(family("RRLDLB+CMTT9"), "Courier New");
    assert_eq!(family("DAAAAA+Carlito-Bold"), "Calibri");
    assert_eq!(family("Caladea-Regular"), "Cambria");
    assert_eq!(family("ABCDEF+Calibri-Bold"), "Calibri");
    // Computer Modern's math italic and symbols are serif faces.
    assert_eq!(family("LNDLDG+CMMI6"), "Times New Roman");
    assert_eq!(family("NXYQZX+CMSY9"), "Times New Roman");
}

/// Text in a face Word lacks that the document doesn't embed is written in the family whose
/// widths the export fitted it to, the standard face of its generic family: a reader without the
/// face would draw one of its own choosing, wider or narrower than the one the lines were fitted
/// to. A face Word has keeps its name.
#[test]
fn a_face_word_lacks_is_written_in_the_substitute_it_was_fitted_to() {
    let family = |base: &str, own: &str| {
        let p = Page {
            width: 612.0,
            height: 792.0,
            blocks: vec![Block { font: base.into(), ..block("Text", 72.0, 700.0, 200.0, 712.0) }],
            ..Page::default()
        };
        let zip = docx(&[p], "Fonts");
        let fonts = part(&zip, "word/fontTable.xml");
        assert_eq!(fonts.contains(own), own == "Georgia", "{base}: {fonts}");
        let xml = part(&zip, "word/document.xml");
        xml.split("w:ascii=\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or_default().to_string()
    };
    assert_eq!(family("ABCDEF+OpenSans-Bold", "Open Sans"), "Arial");
    assert_eq!(family("ABCDEF+MinionPro-Regular", "Minion"), "Times New Roman");
    assert_eq!(family("ABCDEF+SourceCodePro-Regular", "Source Code"), "Courier New");
    assert_eq!(family("ABCDEF+Georgia", "Georgia"), "Georgia");
}

/// A hyphen ending a wrapped line before a lower-case letter is a soft hyphen when the document
/// sets the word whole elsewhere: it reads whole wherever it reflows. One the document also sets
/// inside a line ("auxílio-reclusão") stays a hyphen, and so does one nothing tells about, before
/// a capital or a digit, or in a monospace font.
#[test]
fn a_hyphen_at_a_wrap_is_soft_only_inside_a_word() {
    let rows = ["The interpreter pays the auxílio-reclusão and the e-mail", "to an email address, a com-", "pound word left whole nowhere."];
    let b = Block { rows: crate::rows(rows.iter().map(|t| t.to_string()), &[]), ..block(&rows.join("\n"), 72.0, 600.0, 400.0, 640.0) };
    let words = crate::flow::Words::of(&[Page { blocks: vec![b], ..Page::default() }]);
    let soften_in = |out: &str, next: &str, font: &str| {
        let mut s = out.to_string();
        crate::flow::soften_wrap_hyphen(&mut s, next, font, &words);
        s
    };
    let soften = |out: &str, next: &str| soften_in(out, next, "NimbusRomNo9L-Regu");
    assert_eq!(soften("in-", "terpreter"), "in\u{ad}");
    assert_eq!(soften("an In-", "terpreter, then"), "an In\u{ad}");
    // Set with its hyphen inside a line, though both its pieces are words of the document too.
    assert_eq!(soften("o auxílio-", "reclusão de"), "o auxílio-");
    assert_eq!(soften("an e-", "mail"), "an e-", "set both ways: the hyphen stays");
    // "compound" is nowhere whole: the row that ends "com-" gives no word.
    assert_eq!(soften("a com-", "pound"), "a com-");
    assert_eq!(soften("unex-", "pectedly"), "unex-");
    assert_eq!(soften("Trace-", "Monkey"), "Trace-");
    assert_eq!(soften("pages 10-", "12"), "pages 10-");
    assert_eq!(soften("a -", "b"), "a -");
    assert_eq!(soften("", "x"), "");
    // An identifier set in a monospace font keeps its hyphen.
    for font in ["RRLDLB+CMTT9", "Courier", "DejaVuSansMono", "Consolas"] {
        assert_eq!(soften_in("bitops-bitwise-", "and", font), "bitops-bitwise-", "{font}");
    }
}

/// A paragraph of three rows the page drew, `size` pt, its rows `pitch` apart from `top` down,
/// the first indented by `indent`, the last ending at `last_end`.
fn paragraph_rows(text: &str, top: f64, pitch: f64, indent: f64, last_end: f64) -> Block {
    let size = 10.0;
    let row = |k: f64, x0: f64, x1: f64| [x0, top - k * pitch - size, x1, top - k * pitch];
    let row_boxes = vec![row(0.0, 72.0 + indent, 540.0), row(1.0, 72.0, 540.0), row(2.0, 72.0, last_end)];
    Block { size, row_boxes, ..block(text, 72.0, top - 2.0 * pitch - size, 540.0, top) }
}

/// Paragraphs keep the PDF's spacing in Word: their lines exactly as far apart, the gap between
/// them as space before, the first line's indent, and justification when every line but the last
/// reaches the column's edge.
#[test]
fn paragraphs_keep_their_measured_spacing() {
    let first = paragraph_rows("The first paragraph runs over three justified rows of text here.", 700.0, 12.0, 18.0, 300.0);
    // The second starts 18 pt below the first's last row: 6 pt more than a line.
    let second = paragraph_rows("The second paragraph is set the same way below the first one.", 700.0 - 2.0 * 12.0 - 18.0, 12.0, 18.0, 300.0);
    let p = Page { width: 612.0, height: 792.0, blocks: vec![first, second], ..Page::default() };
    let xml = part(&docx(&[p], "Spacing"), "word/document.xml");
    assert_eq!(xml.matches("w:line=\"240\" w:lineRule=\"exact\"").count(), 2, "12 pt exactly: {xml}");
    assert!(xml.contains("w:before=\"120\""), "6 pt before the second: {xml}");
    assert_eq!(xml.matches("w:firstLine=\"360\"").count(), 2, "an 18 pt first-line indent: {xml}");
    assert_eq!(xml.matches("<w:jc w:val=\"both\"/>").count(), 2, "justified: {xml}");
}

/// A paragraph wraps where the page's text block ends, not at the section's margin: a page
/// number further right sets the margin, but the lines the PDF wrapped end at 400 pt, so the
/// paragraph is indented from the right to there and, its lines ending together at that edge,
/// stays justified. Text in a face Word lacks wraps there too: it is written in the substitute
/// its lines were fitted to, which the reader draws.
#[test]
fn a_paragraph_wraps_at_its_text_block_not_at_a_stray_mark() {
    let size = 10.0;
    let row = |k: f64, x1: f64| [72.0, 700.0 - k * 12.0 - size, x1, 700.0 - k * 12.0];
    let para = |font: &str| -> String {
        let para = Block {
            size,
            font: font.into(),
            row_boxes: vec![row(0.0, 400.0), row(1.0, 400.0), row(2.0, 400.0), row(3.0, 250.0)],
            ..block("A paragraph set in a column narrower than the page, its rows justified to the column's edge.", 72.0, 654.0, 400.0, 700.0)
        };
        let number = Block { font: font.into(), ..block("7", 552.0, 40.0, 560.0, 50.0) };
        let p = Page { width: 612.0, height: 792.0, blocks: vec![para, number], ..Page::default() };
        let xml = part(&docx(&[p], "Measure"), "word/document.xml");
        // The section's right edge is the page number's, 560 pt: a 52 pt margin.
        assert!(xml.contains("w:right=\"1040\""), "the page number sets a 52 pt margin: {xml}");
        xml.split("<w:p>").find(|p| p.contains("A paragraph set")).unwrap_or_default().to_string()
    };
    let own = para("ABCDEF+TimesNewRomanPSMT");
    assert!(own.contains("w:right=\"3200\""), "indented 160 pt from the right, to the text block's edge: {own}");
    assert!(own.contains("<w:jc w:val=\"both\"/>"), "justified at that edge: {own}");
    let substitute = para("ABCDEF+MinionPro-Regular");
    assert!(substitute.contains("w:right=\"3200\""), "a substitute wraps at the text block's edge: {substitute}");
}

/// A page's first paragraph starts as far below the top of the text column as the PDF sets it:
/// the section's top margin is the smallest the pages leave, and a page whose text starts lower
/// keeps the difference as its first paragraph's space before.
#[test]
fn a_pages_first_paragraph_starts_where_the_pdf_has_it() {
    let size = 10.0;
    let para = |text: &str, top: f64| {
        let row = |k: f64, x1: f64| [72.0, top - k * 12.0 - size, x1, top - k * 12.0];
        Block {
            size,
            font: "ABCDEF+TimesNewRomanPSMT".into(),
            row_boxes: vec![row(0.0, 400.0), row(1.0, 400.0), row(2.0, 250.0)],
            ..block(text, 72.0, top - 24.0 - size, 400.0, top)
        }
    };
    let page = |b: Block| Page { width: 612.0, height: 792.0, blocks: vec![b], ..Page::default() };
    // The first page's text starts 72 pt from the top, the second's 112 pt.
    let pages =
        [page(para("The first page starts at the top margin with this paragraph.", 720.0)), page(para("The second page starts lower down.", 680.0))];
    let xml = part(&docx(&pages, "Top"), "word/document.xml");
    let spacing =
        |start: &str| xml.split("<w:p>").find(|p| p.contains(start)).and_then(|p| p.split("<w:spacing").nth(1)).unwrap_or_default().to_string();
    assert!(xml.contains("w:top=\"1440\""), "a 72 pt top margin: {xml}");
    assert!(spacing("The first page").contains("w:before=\"0\""), "{xml}");
    // Its first line's box (12 pt, exactly) tops out at 682 pt: 38 pt (760 twips) below the margin.
    assert!(spacing("The second page").contains("w:before=\"760\""), "{xml}");
}

/// A page with a table starts its first paragraph where the PDF has it too: the table's cells
/// keep their own pitch ([`Cell::pitch`]), so Word sets the page no taller than the PDF.
#[test]
fn a_page_with_a_table_starts_its_first_paragraph_where_the_pdf_has_it() {
    let size = 10.0;
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    let page = |text: &str, top: f64| {
        let row = |k: f64, x1: f64| [72.0, top - k * 12.0 - size, x1, top - k * 12.0];
        let para = Block {
            size,
            font: "ABCDEF+TimesNewRomanPSMT".into(),
            row_boxes: vec![row(0.0, 400.0), row(1.0, 400.0), row(2.0, 250.0)],
            ..block(text, 72.0, top - 24.0 - size, 400.0, top)
        };
        let cell = |r: u32, c: u32, t: &str, x0: f64| Block {
            size,
            font: "ABCDEF+TimesNewRomanPSMT".into(),
            cell: tag(r, c),
            ..block(t, x0, 500.0 - f64::from(r) * 14.0, x0 + 60.0, 510.0 - f64::from(r) * 14.0)
        };
        let blocks = vec![para, cell(0, 0, "Line", 72.0), cell(0, 1, "Amount", 300.0), cell(1, 0, "1a", 72.0), cell(1, 1, "100", 300.0)];
        Page { width: 612.0, height: 792.0, blocks, ..Page::default() }
    };
    let pages = [page("The first page starts at the top margin with this paragraph.", 720.0), page("The second page starts lower down.", 680.0)];
    let xml = part(&docx(&pages, "Top"), "word/document.xml");
    assert_eq!(xml.matches("<w:tbl>").count(), 2, "a table on each page: {xml}");
    let spacing =
        |start: &str| xml.split("<w:p>").find(|p| p.contains(start)).and_then(|p| p.split("<w:spacing").nth(1)).unwrap_or_default().to_string();
    assert!(spacing("The first page").contains("w:before=\"0\""), "{xml}");
    assert!(spacing("The second page").contains("w:before=\"760\""), "{xml}");
}

/// Under a header the first paragraph starts where the PDF has it: the header's lines are set
/// exactly, so the export knows where its last line ends, and Word starts the body at that or at
/// the top margin, whichever is lower. The space before is measured from there.
#[test]
fn a_first_paragraph_under_a_header_starts_where_the_pdf_has_it() {
    let size = 10.0;
    let page = |n: usize, top: f64, head_y: f64| {
        let row = |k: f64, x1: f64| [72.0, top - k * 12.0 - size, x1, top - k * 12.0];
        let para = Block {
            size,
            font: "ABCDEF+TimesNewRomanPSMT".into(),
            row_boxes: vec![row(0.0, 400.0), row(1.0, 400.0), row(2.0, 250.0)],
            ..block(&format!("Page {n} starts its text with this paragraph of three lines."), 72.0, top - 24.0 - size, 400.0, top)
        };
        let head = Block { font: "ABCDEF+TimesNewRomanPSMT".into(), ..line("ACME Annual Report", 72.0, 170.0, head_y) };
        Page { width: 612.0, height: 792.0, blocks: vec![head, para], ..Page::default() }
    };
    let before = |head_y: f64| {
        let pages = [page(1, 700.0, head_y), page(2, 660.0, head_y), page(3, 700.0, head_y)];
        let zip = docx(&pages, "Top");
        let header = part(&zip, "word/header1.xml");
        assert!(header.contains("ACME Annual Report"), "a running header");
        assert!(header.contains("w:line=\"240\" w:lineRule=\"exact\""), "its line set exactly: {header}");
        let xml = part(&zip, "word/document.xml");
        let p = xml.split("<w:p>").find(|p| p.contains("Page 2 starts")).unwrap_or_default();
        p.split("w:before=\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or_default().to_string()
    };
    // The header ends 54 pt from the top, above the 72 pt margin: the body starts at the margin,
    // and the paragraph's first line, 130 pt from the top with its 12 pt pitch, 58 pt below it.
    assert_eq!(before(738.0), "1160");
    // A header 72 pt from the top ends 84 pt from it, below the margin: the body starts there.
    assert_eq!(before(708.0), "920");
}

/// A rule the page draws over a paragraph (a footnote's) becomes its top border, and Word adds
/// the border's line and its distance from the text to the paragraph's height. The rule lies in
/// the gap the PDF leaves, so the space before shrinks by as much: the paragraph starts as far
/// down as it does without the rule, and a column that fills a PDF page still fits a Word page.
#[test]
fn a_rule_over_a_paragraph_takes_its_room_from_the_space_before() {
    let first = paragraph_rows("The column's last paragraph runs over three rows of text here.", 700.0, 12.0, 18.0, 300.0);
    let note = paragraph_rows("A footnote set under a short rule at the foot of the column.", 636.0, 12.0, 0.0, 300.0);
    // The room the note's paragraph takes above its first line, points: space before, and the
    // top border's line (`w:sz`, eighths of a point) and distance (`w:space`, points).
    let room = |rules: Vec<[f64; 4]>| {
        let page = Page { width: 612.0, height: 792.0, blocks: vec![first.clone(), note.clone()], rules, ..Page::default() };
        let xml = part(&docx(&[page], "Rule"), "word/document.xml");
        let para = xml.split("<w:p>").find(|p| p.contains("A footnote")).unwrap_or_default().to_string();
        let attr = |tag: &str, name: &str| -> f64 {
            let Some(at) = para.find(tag) else { return 0.0 };
            let rest = &para[at..];
            let rest = &rest[..rest.find("/>").unwrap_or(rest.len())];
            let key = format!("{name}=\"");
            rest.find(&key).and_then(|k| rest[k + key.len()..].split('"').next()?.parse().ok()).unwrap_or(0.0)
        };
        (attr("<w:spacing", "w:before") / 20.0 + attr("<w:top ", "w:sz") / 8.0 + attr("<w:top ", "w:space"), para)
    };
    let (plain, _) = room(Vec::new());
    let (ruled, para) = room(vec![[72.0, 642.0, 540.0, 642.0]]);
    assert!(para.contains("<w:top w:val=\"single\""), "the rule is the note's top border: {para}");
    assert!(plain > 20.0, "the note sits below a gap: {plain}");
    assert!((ruled - plain).abs() <= 0.5, "the border's room comes out of the gap: {ruled} against {plain}");
}

/// A paragraph the reader split where a word is set in italic, its rest starting mid-line after
/// that word and running on over the next rows, is one paragraph, spaced as the page has it.
#[test]
fn a_paragraph_that_resumes_after_an_italic_word_stays_whole() {
    let a = block("Hence, recording and compiling a trace", 54.0, 700.0, 194.0, 708.0);
    let b = Block { italic: true, ..block("speculates", 197.0, 700.0, 235.0, 708.0) };
    let c = Block {
        row_boxes: vec![[238.0, 700.0, 293.0, 708.0], [54.0, 690.0, 293.0, 698.0], [54.0, 680.0, 150.0, 688.0]],
        ..block("that the path and typing will be exactly as they were during recording.", 54.0, 680.0, 293.0, 708.0)
    };
    let texts = word_texts(vec![a, b, c]);
    assert_eq!(
        texts.iter().filter(|t| !t.is_empty()).collect::<Vec<_>>(),
        ["Hence, recording and compiling a trace speculates that the path and typing will be exactly as they were during recording."]
    );
}

/// Each page keeps its own size and orientation: a landscape page between portrait ones is a
/// landscape section.
#[test]
fn a_landscape_page_is_a_landscape_section() {
    let page =
        |w: f64, h: f64| Page { width: w, height: h, blocks: vec![block("Text on the page.", 72.0, h - 100.0, 300.0, h - 88.0)], ..Page::default() };
    let xml = part(&docx(&[page(612.0, 792.0), page(792.0, 612.0), page(612.0, 792.0)], "Mixed"), "word/document.xml");
    assert_eq!(xml.matches("w:orient=\"landscape\"").count(), 1, "{xml}");
    assert!(xml.contains("<w:pgSz w:w=\"15840\" w:h=\"12240\" w:orient=\"landscape\"/>"), "{xml}");
}

/// A figure the page draws with boxes and lines (a flow chart) keeps its place on a flowing page:
/// its boxes and lines are drawn where they are, its labels are text boxes on them, and an empty
/// frame as big as the figure keeps the flowing text above and below it. Its labels do not flow
/// as paragraphs.
#[test]
fn a_drawn_figure_keeps_its_place_on_a_flowing_page() {
    use craft_wordmodel::para::{Anchor, Wrap};
    let mut blocks: Vec<Block> =
        (0..12).map(|k| line(&format!("Body line {k} of the paper, set in the column."), 72.0, 300.0, 700.0 - 14.0 * f64::from(k))).collect();
    blocks.push(line("Interpret", 90.0, 140.0, 395.0));
    blocks.push(line("Record", 200.0, 240.0, 395.0));
    blocks.push(line("Compile", 90.0, 140.0, 335.0));
    let grey = [0.85, 0.85, 0.85];
    let fills = [[80.0, 385.0, 160.0, 415.0], [190.0, 385.0, 270.0, 415.0], [80.0, 325.0, 160.0, 355.0]]
        .map(|rect| crate::layout::Fill { rect, color: grey })
        .to_vec();
    // Arrows from box to box.
    let rules = vec![[160.0, 400.0, 190.0, 400.0], [120.0, 355.0, 120.0, 385.0]];
    let p = Page { width: 612.0, height: 792.0, blocks, fills, rule_colors: vec![None; 2], rule_widths: vec![1.0; 2], rules, ..Page::default() };
    let doc = craft_docx::read(&docx(std::slice::from_ref(&p), "Paper")).unwrap();
    let objects = body_objects(&doc);
    let mut boxes: Vec<String> =
        objects.iter().filter(|o| matches!(o, craft_wordmodel::InlineObject::Shape { story: Some(_), .. })).map(|o| shape_text(&doc, o)).collect();
    boxes.sort();
    assert_eq!(boxes, ["Compile", "Interpret", "Record"], "the labels are text boxes");
    let paras: Vec<String> = body_paragraphs(&doc).iter().map(|p| p.plain_text()).filter(|t| !t.trim().is_empty()).collect();
    assert!(paras.iter().all(|t| t.starts_with("Body line")), "only the body flows: {paras:?}");
    assert_eq!(paras.len(), 12, "{paras:?}");
    let frame = objects
        .iter()
        .find_map(|o| match o {
            craft_wordmodel::InlineObject::Shape { float, fill: None, stroke: None, story: None, w, h, .. } if float.wrap == Wrap::TopAndBottom => {
                Some((float, *w, *h))
            }
            _ => None,
        })
        .expect("a frame the text keeps clear of");
    assert_eq!((frame.0.h_rel, frame.0.v_rel), (Anchor::Page, Anchor::Page));
    assert_eq!((frame.0.x, frame.0.y, frame.1, frame.2), (80.0, 792.0 - 415.0, 190.0, 90.0), "the figure's box");
    let drawn = objects
        .iter()
        .filter(|o| matches!(o, craft_wordmodel::InlineObject::Shape { float, story: None, .. } if float.wrap == Wrap::BehindText))
        .count();
    assert_eq!(drawn, 5, "three boxes and two arrows drawn in place");
}

/// A page with body text down its left column and, on the right, a figure drawn as one group of
/// artwork at `FIGURE`, with its labels: "Interpret" and "Record".
const FIGURE: [f64; 4] = [320.0, 400.0, 520.0, 550.0];
fn figure_page() -> Page {
    let mut blocks: Vec<Block> =
        (0..12).map(|k| line(&format!("Body line {k} of the paper, set in the column."), 72.0, 300.0, 700.0 - 14.0 * f64::from(k))).collect();
    blocks.push(line("Interpret", 420.0, 470.0, 500.0));
    blocks.push(line("Record", 340.0, 380.0, 410.0));
    Page { width: 612.0, height: 792.0, blocks, ..Page::default() }
}

/// A page with body text down its left column and, on the right, a pie chart drawn with curves
/// (three slices, each filled and outlined, in [340, 420, 500, 480]) with its labels around it:
/// two above, one below, one beside it with a heading over it (past the pie's corner), a note's
/// mark set beside the end of one above it (past the corner too), a heading farther above its labels than the pie is tall, and below it a
/// note whose first words are set apart in bold, as a run-in heading.
fn pie_page() -> Page {
    let mut blocks: Vec<Block> =
        (0..12).map(|k| line(&format!("Body line {k} of the paper, set in the column."), 72.0, 300.0, 700.0 - 14.0 * f64::from(k))).collect();
    blocks.push(line("Wages 40%", 360.0, 420.0, 490.0));
    blocks.push(line("Taxes 35%", 380.0, 430.0, 400.0));
    blocks.push(Block { size: 10.0, ..block("Other income 25%", 510.0, 445.0, 560.0, 469.0) });
    blocks.push(line("All sources", 541.0, 566.0, 482.0));
    blocks.push(line("Rents 9%", 480.0, 530.0, 490.0));
    blocks.push(Block { size: 6.0, ..block("2", 531.0, 498.0, 534.0, 506.0) });
    blocks.push(line("Income", 340.0, 380.0, 580.0));
    blocks.push(line("Note.", 340.0, 365.0, 380.0));
    blocks.push(line("The shares are of the year's whole income and outlays, rounded to the nearest whole percent.", 365.0, 560.0, 380.0));
    let slices = [[340.0, 420.0, 420.0, 480.0], [420.0, 450.0, 500.0, 480.0], [420.0, 420.0, 500.0, 450.0]];
    let paths = slices.iter().flat_map(|&rect| [PathMark { rect, color: Some([0.2, 0.4, 0.8]) }, PathMark { rect, color: Some([0.0; 3]) }]).collect();
    Page { width: 612.0, height: 792.0, blocks, paths, ..Page::default() }
}

/// A figure drawn with curves (a pie chart) is a figure to picture with the labels set around it:
/// above, below and beside its drawing, and the headings over them and marks beside them, but not a heading farther
/// from them than the drawing is tall, a run-in heading, or a label with a paragraph between it
/// and the drawing. A paragraph on the drawing, too few parts, or parts all paper white make no
/// figure. Word leaves such figures to be pictured.
#[test]
fn a_chart_drawn_with_curves_is_a_figure_with_the_labels_around_it() {
    let p = pie_page();
    assert_eq!(drawn_path_figures(&p), vec![[340.0, 400.0, 566.0, 506.0]], "the pie, its labels, a label's heading and the mark");
    assert!(crate::as_word::islands(&p).regions.is_empty(), "Word can't draw the curves: the figure is pictured first");

    let mut between = p.clone();
    between.blocks.retain(|b| b.text != "All sources");
    between.blocks.push(Block { size: 10.0, ..block(&"A sentence of the paper that runs on and on. ".repeat(3), 340.0, 482.0, 500.0, 488.0) });
    assert_eq!(drawn_path_figures(&between), vec![[340.0, 400.0, 560.0, 480.0]], "the labels past the paragraph are its text's");

    let mut edge = p.clone();
    edge.blocks.push(Block { size: 10.0, ..block(&"A sentence of the paper that runs on and on. ".repeat(3), 200.0, 430.0, 345.0, 445.0) });
    assert!(drawn_path_figures(&edge).is_empty(), "a picture of the figure would take in a paragraph reaching into it");

    let mut on = p.clone();
    on.blocks.push(Block { size: 10.0, ..block(&"A sentence of the paper that runs on and on. ".repeat(3), 350.0, 440.0, 490.0, 460.0) });
    assert!(drawn_path_figures(&on).is_empty(), "a paragraph on the drawing keeps it flowing");

    let mut few = p.clone();
    few.paths.truncate(3);
    assert!(drawn_path_figures(&few).is_empty(), "three parts are too few");

    let mut paper = p.clone();
    paper.paths.iter_mut().for_each(|q| q.color = Some([1.0; 3]));
    assert!(drawn_path_figures(&paper).is_empty(), "white paths are paper");
}

/// A group of artwork holding only labels is a figure to picture; one holding a paragraph, an
/// icon too small to be a figure, one that is mostly a picture of the page's own, a grid of
/// figures (a table excerpt) and a box that isn't one are not.
#[test]
fn a_group_of_artwork_with_labels_is_a_figure() {
    let p = figure_page();
    assert!(drawn_figure_at(&p, FIGURE), "two labels, nothing else");
    let mut paragraph = p.clone();
    paragraph.blocks.push(Block { size: 10.0, ..block(&"A sentence of the paper that runs on and on. ".repeat(3), 330.0, 430.0, 510.0, 466.0) });
    assert!(!drawn_figure_at(&paragraph, FIGURE), "a paragraph inside keeps it flowing");
    let icon = [415.0, 495.0, 475.0, 515.0];
    let mut tip = p.clone();
    tip.blocks.push(line("TIP", 420.0, 440.0, 498.0));
    assert!(!drawn_figure_at(&tip, icon), "an icon in the text is too small");
    let mut pictured = p.clone();
    pictured.images = page().images;
    pictured.images[0].rect = [325.0, 405.0, 515.0, 545.0];
    assert!(!drawn_figure_at(&pictured, FIGURE), "a picture with labels on it keeps its labels already");
    pictured.images[0].rect = [330.0, 520.0, 380.0, 545.0];
    assert!(drawn_figure_at(&pictured, FIGURE), "a small picture is a part of the drawing");
    let mut grid = p.clone();
    grid.blocks.truncate(12);
    for (r, y) in [500.0, 486.0, 472.0].into_iter().enumerate() {
        for (c, x) in [330.0, 390.0, 450.0].into_iter().enumerate() {
            grid.blocks.push(line(&format!("{},{}50", r + 1, c + 2), x, x + 40.0, y));
        }
    }
    assert!(!drawn_figure_at(&grid, FIGURE), "a grid of figures is a table");
    let mut ruled = p.clone();
    ruled.blocks.truncate(12);
    for (y, row) in [(500.0, ["North", "South"]), (480.0, ["East", "West"])] {
        for (x, t) in [330.0, 420.0].into_iter().zip(row) {
            ruled.blocks.push(line(t, x + 5.0, x + 45.0, y));
        }
    }
    let words = ruled.clone();
    assert!(drawn_figure_at(&words, FIGURE), "words in rows and columns, unruled, are labels");
    ruled.rules = [476.0, 496.0, 516.0]
        .into_iter()
        .map(|y| [330.0, y, 510.0, y])
        .chain([330.0, 420.0, 510.0].into_iter().map(|x| [x, 476.0, x, 516.0]))
        .collect();
    ruled.rule_widths = vec![1.0; ruled.rules.len()];
    ruled.rule_colors = vec![None; ruled.rules.len()];
    assert!(!drawn_figure_at(&ruled, FIGURE), "a table the page rules is a table");
    assert!(!drawn_figure_at(&p, [f64::NAN, 400.0, 520.0, 550.0]) && !drawn_figure_at(&p, [520.0, 400.0, 320.0, 550.0]));
}

/// A figure pictured from its artwork keeps its place on a flowing page: the picture floats where
/// the figure is, the text keeps above and below it, its labels are text boxes on it, and a
/// smaller picture the figure draws inside it (with no label on it) goes with it instead of
/// flowing as a picture of its own.
#[test]
fn a_pictured_figure_keeps_its_labels_and_parts_in_place() {
    use craft_wordmodel::para::Wrap;
    let mut p = figure_page();
    let png = page().images[0].clone();
    p.images =
        vec![Image { rect: FIGURE, size: [200.0, 150.0], ..png.clone() }, Image { rect: [330.0, 520.0, 380.0, 545.0], size: [50.0, 25.0], ..png }];
    let doc = craft_docx::read(&docx(std::slice::from_ref(&p), "Paper")).unwrap();
    let objects = body_objects(&doc);
    let mut boxes: Vec<String> =
        objects.iter().filter(|o| matches!(o, craft_wordmodel::InlineObject::Shape { story: Some(_), .. })).map(|o| shape_text(&doc, o)).collect();
    boxes.sort();
    assert_eq!(boxes, ["Interpret", "Record"], "the labels are text boxes");
    let pictures: Vec<_> = objects
        .iter()
        .filter_map(|o| match o {
            craft_wordmodel::InlineObject::Image { float, .. } => Some(float),
            _ => None,
        })
        .collect();
    assert_eq!(pictures.len(), 2, "{objects:?}");
    assert!(pictures.iter().all(|f| f.wrap == Wrap::TopAndBottom), "both pictures keep their place: {pictures:?}");
    assert!(pictures[0].z < pictures[1].z, "the part lies on the figure");
    let paras: Vec<String> = body_paragraphs(&doc).iter().map(|p| p.plain_text()).filter(|t| !t.trim().is_empty()).collect();
    assert!(paras.iter().all(|t| t.starts_with("Body line")), "only the body flows: {paras:?}");
}

/// A table whose rows' text sits at `tops` (y up), three 10 pt cells a row, one line each.
fn table_at(tops: &[f64]) -> Table {
    let cell = |x: f64, top: f64| Cell { rect: [x, top - 10.0, x + 60.0, top], text: "cell".into(), size: 10.0, span: 1, ..Cell::default() };
    Table {
        rect: [72.0, tops.last().copied().unwrap_or(0.0) - 10.0, 300.0, tops.first().copied().unwrap_or(0.0)],
        cols: vec![72.0, 150.0, 230.0],
        rows: tops.iter().map(|&top| vec![cell(72.0, top), cell(150.0, top), cell(230.0, top)]).collect(),
        ruled: None,
    }
}

/// A cell's paragraph takes the room its text takes in the PDF: no space after it and no more
/// than single line spacing, where the Normal style would add 6 pt after and 1.16 lines.
#[test]
fn cell_paragraphs_take_no_space_after_and_single_lines() {
    let t = crate::as_word::table(&table_at(&[700.0, 680.0, 660.0]));
    let paras: Vec<&craft_wordmodel::Paragraph> = t
        .rows
        .iter()
        .flat_map(|r| &r.cells)
        .flat_map(|c| &c.blocks)
        .filter_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p) } else { None })
        .collect();
    assert!(!paras.is_empty());
    for p in paras {
        assert_eq!(p.props.space_after, Some(0.0), "{:?}", p.props);
        let single = match p.props.line_spacing {
            Some(craft_wordmodel::props::LineSpacing::Multiple(m)) => m <= 1.0,
            Some(craft_wordmodel::props::LineSpacing::Exactly(pt) | craft_wordmodel::props::LineSpacing::AtLeast(pt)) => pt <= 1.2 * 10.0,
            None => false,
        };
        assert!(single, "{:?}", p.props.line_spacing);
    }
}

/// Each row is at least as tall as the PDF sets it, from one row's text to the next: a row
/// followed by a wider gap is taller, and the last row keeps the room the others leave.
#[test]
fn table_rows_keep_the_height_the_pdf_gives_them() {
    let t = crate::as_word::table(&table_at(&[700.0, 670.0, 655.0, 640.0]));
    let heights: Vec<f32> = t.rows.iter().map(|r| r.props.height.unwrap_or(0.0)).collect();
    assert!(t.rows.iter().all(|r| r.props.height_rule == craft_wordmodel::props::HeightRule::AtLeast));
    let [first, second, third, last] = heights[..] else { panic!("{heights:?}") };
    assert!(first > second, "the wider gap makes the taller row: {heights:?}");
    assert!(second >= 10.0 && (second - third).abs() < 0.5 && (last - third).abs() < 0.5, "{heights:?}");
}

/// A cell whose text the PDF wraps over several lines nearly as wide as its column keeps room for
/// those lines in Word: the cell margins shrink so its lines wrap where the PDF wraps them, not a
/// word early, which would make the row and the page longer.
#[test]
fn a_wrapped_cell_keeps_the_width_of_its_lines() {
    let cell = |text: &str, rect: [f64; 4]| Cell { rect, text: text.into(), size: 8.0, span: 1, font: "Helvetica".into(), ..Cell::default() };
    let wrapped = cell("Exempt payees 1 through 4 and 6 through 11 and all C corporations, as the chart shows.", [170.0, 576.0, 298.0, 612.0]);
    let t = Table {
        rect: [72.0, 576.0, 300.0, 612.0],
        cols: vec![72.0, 170.0],
        rows: vec![vec![cell("Broker transactions", [72.0, 602.0, 150.0, 612.0]), wrapped.clone()]],
        ruled: None,
    };
    let w = crate::as_word::shaded_table(&t, &[], &[], (612.0, 792.0), None);
    let margin = f64::from(w.props.cell_margins.map_or(5.4, |m| m[1]));
    let column = w.grid.get(1).map_or(0.0, |c| f64::from(*c));
    let lines = wrapped.rect[2] - wrapped.rect[0];
    assert!(column - 2.0 * margin >= lines - 0.01, "the column ({column} pt, margins {margin}) leaves less than the {lines} pt its lines take");
}

/// A table of figures set flush right in narrow columns, in a condensed face, keeps each figure
/// on one line in Word's substitute: every column ends right of its figures on the page, and is
/// as wide as its widest figure in the substitute plus the cell margins the table gives it.
#[test]
fn narrow_columns_of_figures_keep_each_figure_on_one_line() {
    // Each column's figures end at `right`; the condensed face sets them 0.75 times as wide as Arial.
    let figure = |text: &str, right: f64, top: f64| {
        let w = pdfcraft_fonts::Std14::Helvetica.text_width(text, 6.5) * 0.75;
        Cell {
            rect: [right - w, top - 9.2, right, top],
            text: text.into(),
            size: 6.5,
            span: 1,
            font: "HelveticaNeue-Condensed".into(),
            ..Cell::default()
        }
    };
    let rights = [75.7, 109.5, 133.3, 156.9, 180.5, 203.8];
    let rows: Vec<Vec<Cell>> = [673.4, 666.4, 659.4]
        .iter()
        .map(|&top| ["37,600", "37,650", "0", "2,047", "4,146", "5,040"].iter().zip(rights).map(|(t, r)| figure(t, r, top)).collect())
        .collect();
    let cols: Vec<f64> = rows[0].iter().map(|c| c.rect[0]).collect();
    let t = Table { rect: [cols[0], 650.2, 203.8, 673.4], cols, rows, ruled: None };
    // The rule under the header runs from the table's left edge, 18 pt left of its first figures.
    let rules = [[42.2, 673.4, 207.0, 675.4]];
    let w = crate::as_word::shaded_table(&t, &[], &rules, (612.0, 792.0), None);
    let margin = f64::from(w.props.cell_margins.map_or(5.4, |m| m[1]));
    let mut edge = 42.2;
    for (k, col) in w.grid.iter().enumerate() {
        edge += f64::from(*col);
        let text = &t.rows[0][k];
        assert!(edge >= text.rect[2], "column {k} ends at {edge}, inside its figures ending at {}", text.rect[2]);
        let arial = pdfcraft_fonts::Std14::Helvetica.text_width(&text.text, 6.5);
        assert!(
            f64::from(*col) - 2.0 * margin >= arial - 0.01,
            "column {k} ({col} pt, margins {margin}) is narrower than {:?} in Arial ({arial})",
            text.text
        );
    }
}

/// Rows of figures set solid, 7 pt apart in 6.5 pt type, keep that pitch in Word: a single line
/// of the font is taller, and a page of such rows ran onto the next page. A row followed by a
/// wider gap keeps its height as before.
#[test]
fn rows_of_figures_set_solid_keep_their_pitch() {
    let figure = |text: &str, x0: f64, top: f64| Cell {
        rect: [x0, top - 9.2, x0 + 20.0, top],
        text: text.into(),
        size: 6.5,
        span: 1,
        font: "Helvetica".into(),
        ..Cell::default()
    };
    let tops = [700.0, 693.0, 686.0, 679.0, 667.5];
    let rows: Vec<Vec<Cell>> = tops.iter().map(|&top| vec![figure("5,600", 72.0, top), figure("430", 110.0, top)]).collect();
    let t = Table { rect: [72.0, 658.3, 130.0, 700.0], cols: vec![72.0, 110.0], rows, ruled: None };
    let w = crate::as_word::shaded_table(&t, &[], &[], (612.0, 792.0), None);
    let spacing = |row: usize| {
        w.rows[row].cells.iter().map(|c| match c.blocks[0].as_ref() {
            craft_wordmodel::Block::Para(p) => p.props.line_spacing,
            _ => None,
        })
    };
    for row in 0..3 {
        for s in spacing(row) {
            assert!(matches!(s, Some(craft_wordmodel::props::LineSpacing::Exactly(pt)) if pt <= 7.01), "row {row}: {s:?}");
        }
    }
    // The fourth row is followed by a gap wider than its text: it keeps its height, its lines single.
    assert!(w.rows[3].props.height.is_some_and(|h| h >= 11.0), "{:?}", w.rows[3].props);
}

/// An empty cell in rows of figures set solid keeps the rows' pitch: a line of its own, in the
/// size a padded cell gets, made each row of a page-long tax table taller than the PDF's.
#[test]
fn an_empty_cell_in_rows_set_solid_keeps_their_pitch() {
    let figure = |text: &str, x0: f64, top: f64| Cell {
        rect: [x0, top - 9.2, x0 + 20.0, top],
        text: text.into(),
        size: 6.5,
        span: 1,
        font: "Helvetica".into(),
        ..Cell::default()
    };
    let empty = Cell { text: String::new(), size: 11.0, span: 1, ..Cell::default() };
    let rows: Vec<Vec<Cell>> =
        [700.0, 693.0, 686.0, 679.0].iter().map(|&top| vec![figure("5,600", 72.0, top), empty.clone(), figure("430", 130.0, top)]).collect();
    let t = Table { rect: [72.0, 669.8, 150.0, 700.0], cols: vec![72.0, 100.0, 130.0], rows, ruled: None };
    let w = crate::as_word::shaded_table(&t, &[], &[], (612.0, 792.0), None);
    for row in 0..3 {
        let Some(craft_wordmodel::Block::Para(p)) = w.rows[row].cells.get(1).and_then(|c| c.blocks.first()).map(|b| b.as_ref()) else {
            panic!("row {row} has no empty cell")
        };
        assert!(
            matches!(p.props.line_spacing, Some(craft_wordmodel::props::LineSpacing::Exactly(pt)) if pt <= 7.01),
            "row {row}: {:?}",
            p.props.line_spacing
        );
    }
}

/// A table the PDF sets below a picture that text keeps above and below starts below it: a
/// paragraph the picture pushes down comes before the table, since a table may run under it.
/// A table with nothing floating above it gets no such paragraph.
#[test]
fn a_table_below_a_float_starts_below_it() {
    // A ruled grid of four rows of three cells, its first row's text at `top`.
    let rules = |top: f64| -> Vec<[f64; 4]> {
        let across = (0..5).map(|r| top + 13.0 - 14.0 * f64::from(r)).map(|y| [70.0, y, 430.0, y + 0.5]);
        let down = [70.0, 190.0, 310.0, 430.0].map(|x| [x, top - 43.0, x + 0.5, top + 13.5]);
        across.chain(down).collect()
    };
    let grid = |top: f64| -> Vec<Block> {
        (0..4)
            .flat_map(|r| {
                (0..3).map(move |c| line(&format!("R{r}C{c}"), 72.0 + 120.0 * f64::from(c), 120.0 + 120.0 * f64::from(c), top - 14.0 * f64::from(r)))
            })
            .collect()
    };
    let text = |y: f64| {
        (0..3).map(move |k| line("Text that runs on over three lines across the page, as body text does.", 72.0, 540.0, y - 14.0 * f64::from(k)))
    };
    let mut blocks: Vec<Block> = text(740.0).collect();
    blocks.push(line("label", 100.0, 140.0, 600.0));
    blocks.push(line("other", 200.0, 240.0, 580.0));
    blocks.extend(grid(500.0));
    let picture = Image { rect: [80.0, 560.0, 290.0, 680.0], size: [210.0, 120.0], ..page().images.remove(0) };
    let below = Page { width: 612.0, height: 792.0, blocks, images: vec![picture.clone()], rules: rules(500.0), ..Page::default() };
    // Whether a paragraph with no text and nothing anchored on it comes right before the table.
    let spaced = |p: &Page| {
        let doc = craft_docx::read(&docx(std::slice::from_ref(p), "Floats")).unwrap();
        let at = doc.body.iter().position(|b| matches!(&**b, craft_wordmodel::Block::Table(_))).expect("a table");
        match doc.body.get(at.wrapping_sub(1)).map(|b| &**b) {
            Some(craft_wordmodel::Block::Para(p)) => p.plain_text().is_empty() && p.objects.is_empty(),
            _ => false,
        }
    };
    assert!(spaced(&below), "a paragraph the picture pushes down");
    // The picture under the table: the table follows the text above it.
    let mut blocks: Vec<Block> = text(740.0).collect();
    blocks.extend(grid(660.0));
    blocks.push(line("label", 100.0, 140.0, 300.0));
    blocks.push(line("other", 200.0, 240.0, 280.0));
    let picture = Image { rect: [80.0, 260.0, 290.0, 380.0], ..picture };
    let above = Page { width: 612.0, height: 792.0, blocks, images: vec![picture], rules: rules(660.0), ..Page::default() };
    assert!(!spaced(&above));
}

/// The width of a shape, and its placement.
fn shape_box(o: &craft_wordmodel::InlineObject) -> Option<(f32, &craft_wordmodel::para::Float)> {
    match o {
        craft_wordmodel::InlineObject::Shape { w, float, .. } => Some((*w, float)),
        _ => None,
    }
}

/// The text boxes of a positioned page (a turned stamp across a form's text), by their text.
fn positioned_boxes(blocks: Vec<Block>) -> Vec<(String, f32, craft_wordmodel::para::Float, craft_wordmodel::Paragraph)> {
    let stamp = Block { rotation: 90.0, ..line("VOID", 200.0, 212.0, 400.0) };
    let mut blocks = blocks;
    blocks.push(stamp);
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let doc = craft_docx::read(&docx(&[p], "Form")).unwrap();
    body_objects(&doc)
        .into_iter()
        .filter_map(|o| {
            let craft_wordmodel::InlineObject::Shape { story: Some(id), .. } = o else { return None };
            let para =
                doc.parts.get(id)?.blocks.iter().find_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p.clone()) } else { None })?;
            let (w, float) = shape_box(o)?;
            Some((shape_text(&doc, o), w, float.clone(), para))
        })
        .collect()
}

/// A line that is one line in the PDF stays one in Word: its text box is wider than the PDF's
/// glyph box, which falls a little short of the advances Word measures, and grows past the
/// line's end so the line still starts where it does in the PDF. A box of several lines keeps
/// the PDF's width, so its text wraps as it does there.
#[test]
fn a_one_line_text_box_has_room_to_stay_one_line() {
    let field = line("468 Example Avenue, Springfield, ST 00000", 190.0, 420.0, 700.0);
    let para = block("A paragraph the page set over two lines in this box.", 72.0, 600.0, 180.0, 624.0);
    let boxes = positioned_boxes(vec![field, para]);
    let find = |t: &str| boxes.iter().find(|b| b.0.starts_with(t)).cloned().expect(t);
    let (_, w, float, _) = find("468 Example");
    assert!(f64::from(w) > 230.0 + 10.0, "room past the line's end: {w}");
    assert_eq!(float.x, 190.0, "the line starts where it does in the PDF");
    let (_, w, _, _) = find("A paragraph");
    assert_eq!(w, 108.0, "a box of two lines keeps its width");
}

/// A one-line text box set in a face whose widths Word's substitute has gets the room the
/// substitute needs past the line's end, measured, at any size and width: no more than an em past
/// the PDF's line, where a share of the width would give a long line far more than it needs.
#[test]
fn a_one_line_text_box_has_the_room_its_substitute_needs() {
    for (size, text) in [(8.0, "A short field"), (12.0, "468 Example Avenue, Springfield, ST 00000"), (20.0, "A title set large across the band")] {
        let pdf = pdfcraft_fonts::Std14::Helvetica.text_width(text, size);
        let field = Block { size, font: "Helvetica".into(), ..block(text, 100.0, 700.0, 100.0 + pdf, 700.0 + 1.2 * size) };
        let other = line("Other text on the page keeps it positioned.", 72.0, 300.0, 400.0);
        let boxes = positioned_boxes(vec![field, other]);
        let Some((_, w, _, _)) = boxes.iter().find(|b| b.0.starts_with(text)).cloned() else { panic!("{size}: {boxes:?}") };
        let w = f64::from(w);
        assert!(w >= pdf + 0.5 * size && w <= pdf + 1.5 * size, "{size}: {w} for a line of {pdf}");
    }
}

/// A block drawn in `rows` (text and left edge, top down, 10 pt apart from `top`) of a column
/// that ends at `right`, its wraps joined with spaces as the reading blocks give them.
fn rowed(rows: &[(&str, f64)], right: f64, top: f64) -> Block {
    let size = 9.0;
    let boxes: Vec<[f64; 4]> = rows.iter().enumerate().map(|(k, (_, x))| [*x, top - 10.0 * (k as f64 + 1.0), right, top - 10.0 * k as f64]).collect();
    let wrap = crate::layout::Wrap { before: [0.0; 4], next_word: [0.0; 4], marked: Some(false), gap: 1 };
    let rows_of: Vec<crate::layout::Row> =
        rows.iter().enumerate().map(|(k, (t, _))| crate::layout::Row { text: (*t).into(), wrap: (k > 0).then_some(wrap) }).collect();
    let left = rows.iter().map(|r| r.1).fold(f64::INFINITY, f64::min);
    let text = rows.iter().map(|r| r.0.trim_end()).collect::<Vec<_>>().join(" ");
    Block { size, rows: rows_of, row_boxes: boxes, ..block(&text, left, top - 10.0 * rows.len() as f64, right, top) }
}

/// A text box of several rows breaks them where the PDF does, with room to spare, so Word does
/// not wrap them again at its own width; a block that starts on a line after a label ("Note:")
/// takes the label as its first run, its rows all starting at the box's edge.
#[test]
fn a_text_box_keeps_the_rows_of_the_pdf() {
    let give = rowed(&[("Give form to the ", 496.0), ("requester. Do not ", 496.0), ("send to the IRS.", 496.0)], 574.0, 748.0);
    let label = Block { bold: true, ..line("Note:", 86.0, 104.0, 590.0) };
    let note = rowed(&[("If the account is in more than one name, see the ", 106.0), ("instructions for line 1.", 86.0)], 440.0, 600.0);
    let boxes = positioned_boxes(vec![give, label, note]);
    let find = |t: &str| boxes.iter().find(|b| b.0.starts_with(t)).cloned().expect(t);
    let (text, w, _, _) = find("Give form");
    assert_eq!(text.lines().collect::<Vec<_>>(), ["Give form to the", "requester. Do not", "send to the IRS."], "{text:?}");
    assert!(w > 78.0, "room past the rows' ends: {w}");
    let (text, _, float, para) = find("Note: If the account");
    assert_eq!(text.lines().count(), 2, "{text:?}");
    assert_eq!(float.x, 86.0, "the box starts where the label and the rows under it do");
    let first = para.props.indent_first.unwrap_or(0.0) + para.props.indent_left.unwrap_or(0.0);
    assert!(first.abs() < 1.0, "the first row starts with the label: {first}");
    assert!(para.props.indent_left.unwrap_or(0.0) < 1.0, "the other rows start at the box's edge");
}

/// A text box set in a font Word stands in for keeps each row as wide as the PDF sets it: rows
/// of a condensed face, narrower in the PDF than in Arial, are condensed to fit, and each row
/// is measured on its own.
#[test]
fn a_text_box_keeps_the_pdf_width_of_its_rows() {
    let rows = [("Married filing jointly or", 300.0), ("qualifying surviving spouse", 300.0)];
    let narrow = |t: &str| 0.85 * pdfcraft_fonts::Std14::Helvetica.text_width(t, 9.0);
    let mut b = rowed(&rows, 0.0, 700.0);
    b.font = "ABCDEF+HelveticaNeueLTStd-Cn".into();
    b.row_boxes = rows.iter().zip(&b.row_boxes).map(|((t, x), r)| [*x, r[1], x + narrow(t), r[3]]).collect();
    b.rect[2] = b.row_boxes.iter().map(|r| r[2]).fold(0.0, f64::max);
    let boxes = positioned_boxes(vec![line("Single", 72.0, 100.0, 692.0), b]);
    let (_, _, _, para) = boxes.iter().find(|b| b.0.starts_with("Married")).cloned().expect("the box");
    let mut at = 0;
    let mut set = Vec::new();
    for r in &para.runs {
        let text = para.text.get(at..at + r.len).unwrap_or_default();
        at += r.len;
        if text.trim().is_empty() {
            continue;
        }
        let w = pdfcraft_fonts::Std14::Helvetica.text_width(text, f64::from(r.props.size.unwrap_or(9.0)));
        set.push(w * f64::from(r.props.scale.unwrap_or(100.0)) / 100.0 + f64::from(r.props.spacing.unwrap_or(0.0)) * text.chars().count() as f64);
    }
    assert_eq!(set.len(), 2, "a run per row: {set:?}");
    for ((t, _), w) in rows.iter().zip(&set) {
        assert!((w - narrow(t)).abs() < 0.03 * narrow(t), "{t:?} set {w}, the PDF's {}", narrow(t));
    }
}

/// A text box's paragraph takes its line's alignment: a title centred on its band is centred
/// in its box, which keeps its centre at the title's; rows centred on one another are centred;
/// a line set flush right on its band stays flush with the line's end. A line set flush left
/// on no band stays left.
#[test]
fn a_text_box_keeps_its_lines_alignment() {
    use craft_wordmodel::props::Align;
    let navy = [0.05, 0.1, 0.3];
    let white = |b: Block| Block { color: [1.0; 3], ..b };
    let title = white(line("THANK YOU FOR YOUR TRUST", 200.0, 412.0, 700.0));
    let address = white(line("Main Street, Springfield", 380.0, 560.0, 680.0));
    let rows = white(rowed(&[("Master Bathroom, Hallway Bathroom & Kitchen", 64.0), ("Remodel", 261.0)], 0.0, 650.0));
    // `rowed` gives every row the same right edge: set each row's own.
    let rows = Block { row_boxes: vec![[64.0, 640.0, 554.0, 650.0], [261.0, 630.0, 351.0, 640.0]], rect: [64.0, 630.0, 554.0, 650.0], ..rows };
    let plain = line("Field label", 72.0, 140.0, 500.0);
    let stamp = Block { rotation: 90.0, ..line("VOID", 200.0, 212.0, 400.0) };
    let fills = vec![Fill { rect: [50.0, 620.0, 562.0, 720.0], color: navy }];
    let p = Page { width: 612.0, height: 792.0, blocks: vec![title, address, rows, plain, stamp], fills, ..Page::default() };
    let doc = craft_docx::read(&docx(&[p], "Bands")).unwrap();
    let boxes: Vec<(String, f32, craft_wordmodel::para::Float, Option<Align>)> = body_objects(&doc)
        .into_iter()
        .filter_map(|o| {
            let craft_wordmodel::InlineObject::Shape { story: Some(id), w, float, .. } = o else { return None };
            let align =
                doc.parts.get(id)?.blocks.iter().find_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p.props.align) } else { None })?;
            Some((shape_text(&doc, o), *w, float.clone(), align))
        })
        .collect();
    let find = |t: &str| boxes.iter().find(|b| b.0.starts_with(t)).cloned().expect(t);
    let (_, w, float, align) = find("THANK YOU");
    assert_eq!(align, Some(Align::Center));
    assert!(w > 212.0 && (float.x + w / 2.0 - 306.0).abs() < 0.5, "centred on the title's centre: {} + {w}", float.x);
    let (_, _, _, align) = find("Master Bathroom");
    assert_eq!(align, Some(Align::Center), "rows centred on one another");
    let (_, w, float, align) = find("Main Street");
    assert_eq!(align, Some(Align::Right));
    assert!((float.x + w - 560.0).abs() < 0.5, "the line ends where it does: {} + {w}", float.x);
    let (_, _, float, align) = find("Field label");
    assert_eq!((align, float.x), (None, 72.0));
}

/// A text box sets its rows as far apart as the PDF does, not at the pitch of the font Word
/// sets them in, and starts as much higher as Word puts that pitch's room above the text, so
/// the first row stays on its baseline.
#[test]
fn a_text_box_keeps_the_pdfs_line_pitch() {
    use craft_wordmodel::props::LineSpacing;
    // Rows 9 pt tall, 12 pt apart.
    let rows = rowed(&[("Request for Taxpayer ", 72.0), ("Identification Number ", 72.0), ("and Certification", 72.0)], 300.0, 700.0);
    let boxes = vec![[72.0, 691.0, 300.0, 700.0], [72.0, 679.0, 300.0, 688.0], [72.0, 667.0, 300.0, 676.0]];
    let block = Block { row_boxes: boxes, rect: [72.0, 667.0, 300.0, 700.0], ..rows };
    let found = positioned_boxes(vec![block]);
    let (_, _, float, para) = found.iter().find(|b| b.0.starts_with("Request")).cloned().expect("the box");
    let Some(LineSpacing::Exactly(pitch)) = para.props.line_spacing else { panic!("{:?}", para.props.line_spacing) };
    assert!((pitch - 12.0).abs() < 0.01, "{pitch}");
    assert!(float.y < 792.0 - 700.0 - 1.0, "the box starts above the first row's top: {}", float.y);
}

/// A flowing paragraph alone on a band much taller than its line keeps the band's height: the
/// band's room above and below the line is shading too, as borders in the band's colour that
/// far from the line. A band holding two paragraphs leaves them as they are.
#[test]
fn a_paragraph_alone_on_a_tall_band_keeps_its_height() {
    let navy = [0.08, 0.2, 0.3];
    let body = |t: &str, y: f64| line(t, 72.0, 500.0, y);
    let title = Block { size: 25.0, color: [1.0; 3], ..block("THANK YOU FOR YOUR TRUST", 120.0, 440.0, 492.0, 470.0) };
    let blocks = vec![body("Opening paragraph above the band.", 600.0), title, body("Closing paragraph below the band.", 300.0)];
    let fills = vec![Fill { rect: [48.0, 405.0, 564.0, 488.0], color: navy }];
    let borders = |blocks: Vec<Block>, fills: Vec<Fill>, text: &str| {
        let p = Page { width: 612.0, height: 792.0, blocks, fills, ..Page::default() };
        let doc = craft_docx::read(&docx(&[p], "Band")).unwrap();
        body_paragraphs(&doc).into_iter().find(|p| p.plain_text().starts_with(text)).and_then(|p| p.props.borders)
    };
    let band = borders(blocks.clone(), fills.clone(), "THANK YOU").expect("the band's room");
    let (Some(top), Some(bottom)) = (band.top, band.bottom) else { panic!("{band:?}") };
    assert_eq!((top.color, bottom.color), (Some(craft_wordmodel::Rgb(20, 51, 77)), Some(craft_wordmodel::Rgb(20, 51, 77))));
    assert!(top.space > 0.0 && bottom.space > 20.0, "{top:?} {bottom:?}");
    // A gold rule painted over the band's bottom edge is its bottom border, as thick.
    let gold = [0.78, 0.65, 0.3];
    let ruled = vec![fills[0], Fill { rect: [48.0, 405.0, 564.0, 408.0], color: gold }];
    let band = borders(blocks.clone(), ruled, "THANK YOU").expect("the band's room");
    let (Some(top), Some(bottom)) = (band.top, band.bottom) else { panic!("{band:?}") };
    assert_eq!(top.color, Some(craft_wordmodel::Rgb(20, 51, 77)), "the top edge has no rule");
    assert_eq!(bottom.color, Some(craft_wordmodel::Rgb(199, 166, 77)), "{bottom:?}");
    assert!(bottom.width > 2.0, "as thick as the rule: {bottom:?}");
    // A second paragraph on the band: neither reaches to its edges.
    let mut two = blocks;
    two.push(Block { color: [1.0; 3], ..line("A second line on the band.", 120.0, 400.0, 415.0) });
    assert_eq!(borders(two, fills, "THANK YOU"), None);
}

/// A picture first on a page keeps its distance from the top of the text column, and what
/// follows it keeps its distance from the picture's bottom, so a logo set well down the page
/// does not move everything under it up.
#[test]
fn a_picture_keeps_the_space_above_and_below_it() {
    let body = |t: &str, y: f64| line(t, 72.0, 540.0, y);
    let first = Page { width: 612.0, height: 792.0, blocks: vec![body("Text that starts at the top of the first page.", 708.0)], ..Page::default() };
    let logo = Image {
        ext: "png",
        bytes: b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x03".as_slice().into(),
        rect: [206.0, 520.0, 406.0, 660.0],
        size: [200.0, 140.0],
        rotation: 0.0,
    };
    let last = Page { width: 612.0, height: 792.0, blocks: vec![body("A line well under the logo.", 460.0)], images: vec![logo], ..Page::default() };
    let doc = craft_docx::read(&docx(&[first, last], "Logo")).unwrap();
    let paras = body_paragraphs(&doc);
    let at = paras.iter().position(|p| p.objects.iter().any(|o| matches!(o, craft_wordmodel::InlineObject::Image { .. }))).expect("the logo");
    let before = |k: usize| paras.get(k).and_then(|p| p.props.space_before).unwrap_or(0.0);
    // The column starts at the first page's text, 720 pt up: the logo's top is 60 pt under it.
    assert!((before(at) - 60.0).abs() < 2.0, "space above the logo: {}", before(at));
    assert!(paras.get(at + 1).is_some_and(|p| p.plain_text().starts_with("A line")));
    assert!(before(at + 1) > 30.0, "space under the logo: {}", before(at + 1));
}

/// A centred paragraph of several lines wraps at the measure the PDF sets it in, narrower than
/// the column: it is indented from both edges to its widest line, with a little room to spare.
#[test]
fn a_centred_paragraph_wraps_at_its_own_measure() {
    use craft_wordmodel::props::Align;
    let rows = [
        ("Our thanks for the chance to work with you on this project, with our", 96.0, 516.0, 20.0),
        ("whole team. We look forward to bringing the remodel to life", 110.0, 502.0, 30.0),
        ("with care, clear communication and good craft.", 150.0, 462.0, 25.0),
    ];
    let wide = 516.0 - 96.0;
    let centred = rows_block(&rows, Some(false));
    let blocks = vec![line("A body line that sets the column's right edge for the page.", 72.0, 540.0, 100.0), centred];
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let doc = craft_docx::read(&docx(&[p], "Centred")).unwrap();
    let para = body_paragraphs(&doc).into_iter().find(|p| p.plain_text().starts_with("Our thanks")).cloned().expect("the paragraph");
    assert_eq!(para.props.align, Some(Align::Center));
    let (l, r) = (f64::from(para.props.indent_left.unwrap_or(0.0)), f64::from(para.props.indent_right.unwrap_or(0.0)));
    let measure = 540.0 - 72.0 - l - r;
    assert!(l > 0.0 && r > 0.0, "indented from both edges: {l} {r}");
    assert!(measure >= wide && measure < wide + 20.0, "about as wide as its widest line: {measure}");
}

/// Centred lines typed one under another keep their breaks, even when two of them happen to be
/// as wide as each other: that is not justified text, whose last line starts where its full
/// lines do. Justified text still wraps at its own measure.
#[test]
fn centred_lines_of_equal_width_keep_their_breaks() {
    // Column 72..540, centred on 306.
    let rows = [
        ("EXAMPLE BUILDERS INC.", 246.0, 366.0, 0.0),
        ("https://example.com | example.org", 193.0, 418.0, 110.0),
        ("office@example.com | (555) 010-0100", 193.0, 418.0, 100.0),
        ("LICENCE #000000", 266.0, 346.0, 50.0),
    ];
    assert_eq!(
        settled(vec![rows_block(&rows, None)], Vec::new(), Vec::new())[0],
        "EXAMPLE BUILDERS INC.
https://example.com | example.org
office@example.com | (555) 010-0100
LICENCE #000000"
    );
    // Justified rows in a narrow column beside other text: they wrap at their own right edge.
    let rows = [
        ("The work covers demolition, preparation and", 72.0, 300.0, 0.0),
        ("installation, each stage inspected before the", 72.0, 300.0, 60.0),
        ("next.", 72.0, 95.0, 30.0),
    ];
    assert_eq!(
        settled(vec![rows_block(&rows, None)], Vec::new(), Vec::new())[0],
        "The work covers demolition, preparation and installation, each stage inspected before the next."
    );
}

/// Row boxes that lie outside their block's box (measured in a space the block's box was not
/// mapped to) say nothing about its rows: the text box keeps the block's box and text, with no
/// indents or line pitch taken from them.
#[test]
fn row_boxes_outside_their_block_are_not_its_rows() {
    let good = rowed(&[("Tax tables and the earned ", 150.0), ("income credit tables.", 150.0)], 375.0, 670.0);
    let stray = vec![[145.0, 907.0, 201.0, 921.0], [247.0, 907.0, 304.0, 921.0]];
    let block = Block { row_boxes: stray, ..good };
    let found = positioned_boxes(vec![block]);
    let (text, w, float, para) = found.iter().find(|b| b.0.starts_with("Tax tables")).cloned().expect("the box");
    assert_eq!(text, "Tax tables and the earned income credit tables.", "the block's own text");
    assert_eq!((w, float.x), (225.0, 150.0), "the block's own box");
    assert_eq!((para.props.indent_left, para.props.indent_first, para.props.line_spacing), (None, None, None));
}

/// On a positioned page, a line set in several styles is one text box with a run per style: a
/// bold lead-in and the paragraph that runs on after it a word space later. As separate boxes,
/// Word's wider substitute bold ran into the text after it. Two labels a rule apart (a form's
/// cells) keep boxes of their own.
#[test]
fn a_line_in_several_styles_is_one_text_box_on_a_positioned_page() {
    let lead = Block { bold: true, ..line("Certification instructions.", 72.0, 190.0, 600.0) };
    let rest = Block {
        rows: vec![
            crate::layout::Row { text: "You must cross out item 2 above.".into(), wrap: None },
            crate::layout::Row { text: "See the instructions.".into(), wrap: None },
        ],
        row_boxes: vec![[193.0, 600.0, 400.0, 612.0], [72.0, 588.0, 300.0, 600.0]],
        size: 10.0,
        ..block("You must cross out item 2 above.\nSee the instructions.", 72.0, 588.0, 400.0, 612.0)
    };
    let name = Block { bold: true, ..line("Name", 72.0, 100.0, 500.0) };
    let value = line("Value", 103.0, 150.0, 500.0);
    let stamp = Block { rotation: 90.0, ..line("VOID", 200.0, 212.0, 400.0) };
    let p = Page {
        width: 612.0,
        height: 792.0,
        blocks: vec![lead, rest, name, value, stamp],
        rules: vec![[101.5, 495.0, 101.5, 515.0]],
        rule_colors: vec![None],
        rule_widths: vec![0.5],
        ..Page::default()
    };
    let doc = craft_docx::read(&docx(&[p], "Form")).unwrap();
    let boxes: Vec<(String, Vec<bool>)> = body_objects(&doc)
        .into_iter()
        .filter_map(|o| {
            let craft_wordmodel::InlineObject::Shape { story: Some(id), .. } = o else { return None };
            let para =
                doc.parts.get(id)?.blocks.iter().find_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p.clone()) } else { None })?;
            Some((shape_text(&doc, o), para.runs.iter().map(|r| r.props.bold == Some(true)).collect()))
        })
        .collect();
    let texts: Vec<&str> = boxes.iter().map(|b| b.0.as_str()).collect();
    let line = boxes.iter().find(|b| b.0.starts_with("Certification instructions. You must")).unwrap_or_else(|| panic!("{texts:?}"));
    assert_eq!(line.1.first(), Some(&true), "the lead-in keeps its bold: {:?}", line.1);
    assert!(line.1.iter().any(|b| !b), "the rest stays regular: {:?}", line.1);
    assert!(!texts.iter().any(|t| t.starts_with("You must")), "{texts:?}");
    assert!(texts.contains(&"Name") && texts.contains(&"Value"), "a rule between them keeps them apart: {texts:?}");
}

/// A note that wraps around a small sign: its first three lines start right of the sign, the
/// rest at the column's edge, so the note's box covers the sign though none of its lines does.
/// The sign is a picture (`sign`) or a group of artwork with its word on it (`None`).
fn note_around_a_sign(sign: Option<[f64; 4]>) -> Page {
    let rows: Vec<[f64; 4]> = (0..6)
        .map(|k| {
            let top = 710.0 - 12.0 * f64::from(k);
            [if k < 3 { 112.0 } else { 72.0 }, top - 11.0, 300.0, top]
        })
        .collect();
    let note = Block {
        size: 10.0,
        row_boxes: rows,
        ..block(
            "Keep a copy of every form you file, with the records that support it, for at least three years after you file.",
            72.0,
            639.0,
            300.0,
            710.0,
        )
    };
    let mut blocks = vec![line("The return is due on the fifteenth day of the fourth month.", 72.0, 300.0, 730.0), note];
    blocks.push(line("Interest is charged on tax not paid by the due date.", 72.0, 300.0, 610.0));
    let images = sign
        .map(|rect| Image {
            ext: "png",
            bytes: b"\x89PNG\r\n\x1a\n".as_slice().into(),
            rect,
            size: [rect[2] - rect[0], rect[3] - rect[1]],
            rotation: 0.0,
        })
        .into_iter()
        .collect();
    Page { width: 612.0, height: 792.0, blocks, images, ..Page::default() }
}

/// A small picture that the text beside it wraps around floats where the PDF sets it, beside the
/// paragraph that wraps around it, which Word wraps around it too; it is no paragraph of its own
/// after that text, and the page still flows.
#[test]
fn an_icon_the_text_wraps_around_floats_beside_its_paragraph() {
    let doc = craft_docx::read(&docx(&[note_around_a_sign(Some([72.0, 676.0, 106.0, 710.0]))], "Note")).unwrap();
    let paras = body_paragraphs(&doc);
    assert!(paras.iter().all(|p| !p.objects.iter().any(|o| matches!(o, craft_wordmodel::InlineObject::Shape { .. }))), "the page flows");
    let note = paras.iter().find(|p| p.plain_text().starts_with("Keep a copy")).expect("the note");
    let float = note.objects.iter().find_map(float_of).expect("the sign floats in the note");
    assert_eq!(float.wrap, craft_wordmodel::para::Wrap::Square, "{float:?}");
    assert_eq!(float.v_rel, craft_wordmodel::para::Anchor::Paragraph, "{float:?}");
    assert!(float.y.abs() <= 1.0, "level with the note's first line: {float:?}");
    let alone = paras.iter().filter(|p| p.plain_text().trim().is_empty() && !p.objects.is_empty()).count();
    assert_eq!(alone, 0, "no paragraph holds the sign alone");
}

/// A small group of artwork with its word on it, that lines of text wrap around, is an icon to
/// picture; one with no text beside it, one with text running over it and one as large as a
/// figure are not.
#[test]
fn a_drawn_icon_is_small_and_has_text_beside_it() {
    let mut page = note_around_a_sign(None);
    page.blocks.push(Block { size: 9.0, ..block("TIP", 78.0, 688.0, 100.0, 697.0) });
    let regions = [[72.0, 676.0, 106.0, 710.0], [400.0, 676.0, 434.0, 710.0], [72.0, 600.0, 160.0, 710.0], [72.0, 640.0, 106.0, 674.0]];
    // An icon beside the note; nothing beside one; one as large as a figure; lines over one.
    assert_eq!(drawn_icons(&page, &regions), [true, false, false, false]);
}

/// Small pictures in a table's rows (a flow chart's checkbox before an answer and a stop sign
/// after it) go in the cells beside them, before or after the text as the PDF sets them: as
/// pictures of their own paragraphs between tables they made each question a few lines taller.
#[test]
fn icons_in_a_table_row_go_in_the_cells_beside_them() {
    let icon = |rect: [f64; 4]| Image { ext: "png", bytes: b"\x89PNG\r\n\x1a\n".as_slice().into(), rect, size: [8.0, 8.0], rotation: 0.0 };
    let mut page = table_page();
    // A checkbox just left of "kWh", and a sign just right of "37414.00".
    page.images = vec![icon([220.0, 592.0, 228.0, 600.0]), icon([496.0, 592.0, 504.0, 600.0])];
    let zip = docx(&[page], "Chart");
    let doc = craft_docx::read(&zip).unwrap();
    let alone = body_paragraphs(&doc).iter().filter(|p| !p.objects.is_empty()).count();
    assert_eq!(alone, 0, "no paragraph of the body holds a picture");
    let tables = docx_tables(&zip);
    let cells: Vec<&craft_wordmodel::Paragraph> = tables
        .iter()
        .flat_map(|t| &t.rows)
        .flat_map(|r| &r.cells)
        .filter_map(|c| match c.blocks.first().map(|b| &**b) {
            Some(craft_wordmodel::Block::Para(p)) => Some(p),
            _ => None,
        })
        .collect();
    let with = |text: &str| cells.iter().find(|p| p.plain_text().contains(text)).copied();
    let kwh = with("kWh").expect("the kWh cell");
    assert_eq!(kwh.objects.len(), 1, "{:?}", kwh.plain_text());
    assert!(kwh.text.starts_with('\u{fffc}'), "the checkbox before the text: {:?}", kwh.text);
    let reading = with("37414.00").expect("the reading cell");
    assert_eq!(reading.objects.len(), 1, "{:?}", reading.plain_text());
    assert!(reading.text.ends_with('\u{fffc}'), "the sign after the text: {:?}", reading.text);
}

/// A worksheet's step numbers stand a few points right of an empty margin cell, and its amounts a
/// few points off the next column: such a sliver is no column of its own, which Word would widen
/// to a column and push the table wider than its text. It joins the column after it, and each
/// row keeps its text.
#[test]
fn a_column_a_few_points_wide_joins_the_next() {
    let text = |t: &str, x0: f64, x1: f64, top: f64| Cell { rect: [x0, top - 9.0, x1, top], text: t.into(), size: 9.0, span: 1, ..Cell::default() };
    let pad = Cell { span: 1, ..Cell::default() };
    // Columns at 46 (empty), 51 (step numbers), 72 (the text) and 470 (the amount's number).
    let rows = vec![
        vec![pad.clone(), text("1.", 51.0, 58.0, 700.0), text("Enter the amount from line 11", 72.0, 300.0, 700.0), text("1.", 470.0, 478.0, 700.0)],
        vec![pad.clone(), text("2.", 51.0, 58.0, 688.0), text("Multiply line 1 by 50%", 72.0, 260.0, 688.0), text("2.", 470.0, 478.0, 688.0)],
    ];
    let t = Table { rect: [46.0, 679.0, 478.0, 700.0], cols: vec![46.0, 51.0, 72.0, 470.0], rows, ruled: None };
    let w = crate::as_word::shaded_table(&t, &[], &[], (612.0, 792.0), None);
    assert_eq!(w.grid.len(), 3, "{:?}", w.grid);
    let texts: Vec<String> = w
        .rows
        .iter()
        .flat_map(|r| &r.cells)
        .filter_map(|c| match c.blocks.first().map(|b| &**b) {
            Some(craft_wordmodel::Block::Para(p)) => Some(p.text.clone()),
            _ => None,
        })
        .filter(|t| !t.is_empty())
        .collect();
    assert_eq!(texts, ["1.", "Enter the amount from line 11", "1.", "2.", "Multiply line 1 by 50%", "2."]);
}

/// A table whose columns widen in Word past their width on the page (each one-line cell kept on
/// one line) is never wider than the text column it is set in: it narrows to it.
#[test]
fn a_table_is_no_wider_than_its_text_column() {
    let text = |t: &str, x0: f64, x1: f64| Cell {
        rect: [x0, 691.0, x1, 700.0],
        text: t.into(),
        size: 9.0,
        span: 1,
        font: "Helvetica".into(),
        ..Cell::default()
    };
    // Three one-line cells whose text runs past the next column's edge on the page.
    let long = "a line of text that is wider than its column on the page";
    let rows = vec![vec![text(long, 72.0, 320.0), text(long, 250.0, 500.0), text(long, 400.0, 540.0)]];
    let t = Table { rect: [72.0, 691.0, 540.0, 700.0], cols: vec![72.0, 250.0, 400.0], rows, ruled: None };
    let w = crate::as_word::shaded_table(&t, &[], &[], (612.0, 792.0), Some((72.0, 540.0)));
    let total: f32 = w.grid.iter().sum();
    let wide = crate::as_word::shaded_table(&t, &[], &[], (612.0, 792.0), None).grid.iter().sum::<f32>();
    assert!(wide > 468.0, "set without a column, the table is wider than it: {wide} pt");
    let indent = w.props.indent.unwrap_or(0.0);
    assert!(indent >= 0.0 && indent + total <= 468.05, "{indent} + {total} pt in a 468 pt column: {:?}", w.grid);
}

/// An index page: a title over the first column, a rule under it across the page, and three
/// columns of short entries, each an entry and its page reference a little after it; the tags
/// set the whole index as one table.
fn index_page() -> Page {
    let at = |t: &str, x0: f64, x1: f64, y: f64| Block { size: 8.0, ..block(t, x0, y, x1, y + 8.0) };
    let mut blocks = vec![Block { size: 12.0, ..block("Index to Instructions", 42.0, 730.0, 160.0, 742.0) }];
    for (c, left) in [42.0, 224.0, 406.0].into_iter().enumerate() {
        for k in 0..20u32 {
            let y = 700.0 - 9.5 * f64::from(k);
            // Entries of different lengths; every fifth a sub-entry set a little in.
            let (indent, width) = (if k % 5 == 4 { 8.0 } else { 0.0 }, 40.0 + f64::from((k * 7 + c as u32 * 3) % 50));
            let tag = Some(CellTag { table: 1, row: k, cell: c as u32, header: false, ..CellTag::default() });
            let entry = format!("Entry {c} {k}");
            blocks.push(Block { cell: tag, ..at(&entry, left + indent, left + indent + width, y) });
            let x = left + indent + width + 6.0;
            blocks.push(Block { cell: tag, color: [0.0, 0.3, 0.8], ..at(&format!("{}", 10 + k), x, x + 8.0, y) });
        }
    }
    Page { width: 612.0, height: 792.0, blocks, rules: vec![[42.0, 724.0, 570.0, 724.0]], ..Page::default() }
}

/// An index's entries flow in three Word columns under its title, each entry and its reference
/// one paragraph, and no table, though they don't fill their columns as running text does.
#[test]
fn an_index_in_three_columns_flows_in_three_columns() {
    let p = index_page();
    let split = crate::columns::columns(&p);
    assert!(split.as_ref().is_some_and(|s| s.columns.len() == 3 && s.top.blocks.len() == 1), "{:?}", split.map(|s| s.gutters));
    let xml = part(&docx(&[p], "Index"), "word/document.xml");
    assert!(xml.contains("w:num=\"3\""), "three columns");
    assert!(!xml.contains("<w:tbl>"), "no table");
    assert!(xml.contains(">Entry 1 7 </w:t>") || xml.contains(">Entry 1 7</w:t>"), "{xml}");
    let para = xml.split("</w:p>").find(|p| p.contains(">Entry 1 7")).unwrap_or_default();
    assert!(para.contains(">17</w:t>"), "the entry and its reference are one paragraph: {para}");
}

/// A form of two columns, conditions on the left and a short answer on the right of each ("If
/// you… / Then use…"), has too few lines to be an index: it is not columns.
#[test]
fn a_form_of_short_answers_beside_conditions_is_not_columns() {
    // An introduction across the page above the form.
    let intro = "For 2025, you will use Form 1040 or 1040-SR, and one or more schedules.";
    let mut blocks = vec![Block { size: 9.0, ..block(intro, 72.0, 730.0, 540.0, 742.0) }];
    for k in 0..7 {
        let y = 700.0 - 40.0 * f64::from(k);
        blocks.push(Block {
            size: 9.0,
            ..block("Have additional income, such as business income, or\nunemployment compensation.", 72.0, y - 20.0, 360.0, y)
        });
        blocks.push(Block { size: 12.0, bold: true, ..block(&format!("Schedule {k}, Part I"), 380.0, y - 14.0, 470.0, y - 2.0) });
    }
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    assert!(crate::columns::columns(&p).is_none());
}

/// A table of contents at `size`: each title of `titles`, a leader of `dot`s (spaced or close)
/// from the title to the number, and the page number flush right at 540 pt, as three blocks on one
/// line, the lines `pitch` times the size apart.
fn contents_page(titles: &[&str], size: f64, pitch: f64, dot: char, spaced: bool) -> Page {
    let mut blocks = Vec::new();
    for (k, title) in titles.iter().enumerate() {
        let top = 720.0 - k as f64 * pitch * size;
        let row = |t: &str, x0: f64, x1: f64| Block { size, ..block(t, x0, top - 1.3 * size, x1, top) };
        let end = 72.0 + 0.45 * size * title.chars().count() as f64;
        let count = ((520.0 - end) / (0.25 * size)).max(0.0) as usize;
        let leader: String = if spaced { vec![dot.to_string(); count / 2].join(" ") } else { std::iter::repeat_n(dot, count).collect() };
        blocks.push(row(title, 72.0, end));
        blocks.push(row(&format!(" {leader}"), end, 528.0));
        blocks.push(row(&format!("{}", 11 + 7 * k), 528.5, 540.0));
    }
    Page { width: 612.0, height: 792.0, blocks, ..Page::default() }
}

const CONTENTS: [&str; 5] = ["Preamble", "Part One: Fundamental Principles", "Chapter I: Rights", "Chapter II: Duties of the State", "Annex"];

/// A table of contents' entries each end where their number does: a line whose leader leads to its
/// number is no wrap, though it reaches the column's edge, at any size, pitch and leader.
#[test]
fn an_entry_whose_leader_leads_to_its_number_ends_its_line() {
    for (size, pitch, dot, spaced) in
        [(10.0, 1.05, '.', false), (9.0, 1.2, '.', true), (12.0, 1.1, '\u{00B7}', false), (11.0, 1.3, '\u{2026}', false)]
    {
        let texts = word_texts(contents_page(&CONTENTS, size, pitch, dot, spaced).blocks);
        for title in CONTENTS {
            let holding: Vec<&String> = texts.iter().filter(|t| t.contains(title)).collect();
            assert_eq!(holding.len(), 1, "{size} {dot:?}: {texts:?}");
            let others = CONTENTS.iter().filter(|o| **o != title && holding[0].contains(**o)).count();
            assert_eq!(others, 0, "one entry a paragraph, {size} {dot:?}: {texts:?}");
        }
    }
}

/// Dots in a row are a leader only past an ellipsis (three dots, four after a period), close or
/// spaced, and only of one dot; a leader takes the spaces around it.
#[test]
fn a_leader_is_a_row_of_one_dot_longer_than_an_ellipsis() {
    let spans = |t: &str| crate::flow::leaders(t).into_iter().map(|l| (l.dot, t.get(l.span).unwrap_or_default().to_string())).collect::<Vec<_>>();
    assert_eq!(spans("Title ........ 12"), [('.', " ........ ".to_string())]);
    assert_eq!(spans("Title . . . . . . 12"), [('.', " . . . . . . ".to_string())]);
    assert_eq!(spans("A\u{00B7}\u{00B7}\u{00B7}\u{00B7}\u{00B7}B"), [('\u{00B7}', "\u{00B7}\u{00B7}\u{00B7}\u{00B7}\u{00B7}".to_string())]);
    assert_eq!(spans("é……………… 7"), [('\u{2026}', "……………… ".to_string())]);
    for prose in ["Wait... and see.", "Wait . . . . and see", "a.b.c.d.e", ".·.·.·.·.·", "", "....", "12.3.4.5.6"] {
        assert!(spans(prose).is_empty(), "{prose:?}: {:?}", spans(prose));
    }
    assert_eq!(spans("A ..... B ..... C").len(), 2);
    // A hostile run of dots is one leader, read in one pass.
    let long = ".".repeat(200_000);
    assert_eq!(crate::flow::leaders(&long).len(), 1);
    assert_eq!(crate::flow::leaders(&format!("{long}x{long}")).len(), 2);
}

/// The body paragraphs Word reads back from the docx of `pages`.
fn read_paragraphs(pages: &[Page]) -> Vec<craft_wordmodel::Paragraph> {
    let doc = craft_docx::read(&docx(pages, "Contents")).unwrap();
    doc.body.iter().filter_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p.clone()) } else { None }).collect()
}

/// A leader becomes a tab, and its stop a right-aligned one with the leader's dot where the
/// number ends: Word draws the dots across the room its own fonts leave. An ellipsis stays text.
#[test]
fn a_leader_is_a_right_tab_stop_that_draws_its_dots() {
    use craft_wordmodel::props::{TabAlign, TabLeader};
    for (size, dot, leader) in [(10.0, '.', TabLeader::Dot), (8.0, '.', TabLeader::Dot), (12.0, '\u{00B7}', TabLeader::MiddleDot)] {
        let mut page = contents_page(&CONTENTS, size, 1.2, dot, false);
        page.blocks.push(Block { size, ..block("Wait . . . and see", 72.0, 300.0, 200.0, 300.0 + 1.3 * size) });
        let paras = read_paragraphs(&[page]);
        for (k, title) in CONTENTS.iter().enumerate() {
            let p = paras.iter().find(|p| p.plain_text().contains(title)).unwrap();
            assert_eq!(p.plain_text().trim_end(), format!("{title}\t{}", 11 + 7 * k), "{size}");
            let tabs = p.props.tabs.clone().unwrap_or_default();
            // The number ends at 540 pt, 468 pt into the column that starts at 72 pt.
            assert!(
                tabs.iter().any(|t| t.align == TabAlign::Right && t.leader == leader && (f64::from(t.pos) - 468.0).abs() < 1.0),
                "{size}: {tabs:?}"
            );
        }
        let prose = paras.iter().find(|p| p.plain_text().contains("Wait")).unwrap();
        assert!(prose.plain_text().contains(". . .") && prose.props.tabs.is_none(), "{:?}", prose.plain_text());
    }
}

/// A page of one-line paragraphs (a table of contents) keeps the pitch the PDF sets them at,
/// though none of them has a second line to measure it by.
#[test]
fn one_line_entries_keep_their_pitch() {
    for (size, pitch) in [(10.0, 1.05), (9.0, 1.4), (12.0, 1.2)] {
        let paras = read_paragraphs(&[contents_page(&CONTENTS, size, pitch, '.', false)]);
        for title in CONTENTS.iter().skip(1) {
            let p = paras.iter().find(|p| p.plain_text().contains(title)).unwrap();
            let Some(craft_wordmodel::props::LineSpacing::Exactly(pt)) = p.props.line_spacing else { panic!("{size}: {:?}", p.props.line_spacing) };
            assert!((f64::from(pt) - pitch * size).abs() < 0.1, "{size} {pitch}: {pt}");
        }
    }
}

/// An entry too long for its line turns over onto an indented line that holds its leader and
/// number: the two lines are one entry.
#[test]
fn an_entry_turns_over_onto_its_indented_line() {
    for size in [9.0, 10.0, 12.0] {
        let first = "Section V: Of the Superior Court of Labour, the Regional Courts of Labour and the";
        let mut page =
            contents_page(&["Section IV: Of the Federal Courts", "Juries of Labour", "Section VI: Of the Electoral Courts"], size, 1.1, '.', false);
        // The second entry's first line, full across the column, and its turnover indented under it.
        let pitch = 1.1 * size;
        for b in page.blocks.iter_mut().skip(3) {
            b.rect[1] -= pitch;
            b.rect[3] -= pitch;
        }
        if let Some(b) = page.blocks.get_mut(3) {
            b.rect[0] += 0.5 * size;
        }
        let top = 720.0 - pitch;
        page.blocks.push(Block { size, ..block(first, 72.0, top - 1.3 * size, 538.0, top) });
        let texts = word_texts(page.blocks);
        assert!(texts.iter().any(|t| t.starts_with(first) && t.contains("Juries of Labour")), "{size}: {texts:?}");
        assert!(!texts.iter().any(|t| t.contains("Federal") && t.contains("Superior")), "{size}: {texts:?}");
    }
}

/// A cell that sets a bold label in a sans face before a sentence in the body face ("No." then
/// "Go to Step 2.") keeps both faces in Word: each run of the cell is its own run there, so the
/// sentence is neither bold nor as wide as the label's face would set it.
#[test]
fn a_cell_keeps_the_faces_of_its_runs() {
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    for (size, label, rest) in [(10.0, "No.", "Go to Step 2."), (8.0, "Yes.", "Continue"), (12.0, "Note:", "See the instructions.")] {
        let row = |k: u32, x0: f64, text: &str, font: &str, bold: bool| {
            let y = 700.0 - 2.0 * size * f64::from(k);
            let w = 0.5 * size * text.chars().count() as f64;
            Block {
                cell: tag(k, k * 10 + u32::from(x0 > 200.0)),
                size,
                bold,
                font: font.into(),
                space_around: [true; 2],
                ..block(text, x0, y, x0 + w, y + size)
            }
        };
        let mut blocks = Vec::new();
        for k in 0..3 {
            blocks.push(row(k, 72.0, &format!("Question {k}"), "Times-Roman", false));
            let at = 240.0;
            let lead = row(k, at, label, "Helvetica-Bold", true);
            let after = lead.rect[2] + 0.3 * size;
            blocks.push(lead);
            blocks.push(row(k, after, rest, "Times-Roman", false));
        }
        let (found, _) = tables(&blocks, &[]);
        let cell = found.first().and_then(|t| t.rows.first()).and_then(|r| r.get(1)).cloned().unwrap_or_default();
        assert!(cell.runs.len() > 1 && cell.runs.iter().map(|r| r.text.as_str()).collect::<String>() == cell.text, "{size}: {cell:?}");
        let page = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
        let xml = part(&docx(&[page], "Chart"), "word/document.xml");
        let table = xml.split_once("<w:tbl>").and_then(|(_, t)| t.split_once("</w:tbl>")).map_or("", |(t, _)| t);
        // Each run's text, whether it is bold, and its font.
        let runs: Vec<(String, bool, String)> = table
            .split("<w:r>")
            .skip(1)
            .filter_map(|r| {
                let text = r.split_once("<w:t xml:space=\"preserve\">")?.1.split_once("</w:t>")?.0;
                let font = r.split_once("w:ascii=\"").and_then(|(_, f)| f.split_once('"')).map_or("", |(f, _)| f);
                Some((text.to_string(), r.contains("<w:b/>"), font.to_string()))
            })
            .collect();
        let find = |t: &str| runs.iter().find(|r| r.0.trim() == t).cloned();
        let (lead, after) = (find(label), find(rest));
        assert!(lead.as_ref().is_some_and(|r| r.1), "{size}: {runs:?}");
        assert!(after.as_ref().is_some_and(|r| !r.1), "{size}: {runs:?}");
        assert_ne!(lead.map(|r| r.2), after.map(|r| r.2), "{size}: {runs:?}");
    }
}

/// A flow chart in two columns at `size`: in each column, questions that wrap across it, each
/// followed by its answers, short pieces side by side ("Yes." and "Continue", a narrow answer
/// that wraps at half the column), and the right column's rows `offset` points below the left's.
fn flow_chart_page(size: f64, offset: f64) -> Page {
    let pitch = 1.2 * size;
    let wrapped = |t: &str, x0: f64, x1: f64, top: f64, rows: u32| {
        let row_boxes: Vec<[f64; 4]> = (0..rows).map(|r| [x0, top - pitch * f64::from(r + 1), x1, top - pitch * f64::from(r + 1) + size]).collect();
        Block {
            size,
            row_boxes,
            ..block(t, x0, top - pitch * f64::from(rows), x1, top - pitch * f64::from(rows) + size + pitch * f64::from(rows - 1))
        }
    };
    let short = |t: &str, x0: f64, top: f64| {
        let w = 0.5 * size * t.chars().count() as f64;
        Block { size, ..block(t, x0, top - pitch, x0 + w, top - pitch + size) }
    };
    let mut blocks = Vec::new();
    for (c, [x0, x1]) in [[72.0, 297.0], [315.0, 540.0]].into_iter().enumerate() {
        let mut top = 720.0 - if c == 1 { offset } else { 0.0 };
        while top > 120.0 {
            let question = "Was the child under age seventeen at the end of the year, and did the child live with you?";
            blocks.push(short("1.", x0, top));
            blocks.push(wrapped(question, x0 + 1.5 * size, x1, top, 3));
            top -= 3.0 * pitch + 0.5 * size;
            let mid = (x0 + x1) / 2.0;
            for (t, x) in [("Yes.", x0 + 2.0 * size), ("Continue", x0 + 5.0 * size), ("No.", mid), ("STOP", mid + 3.0 * size)] {
                blocks.push(short(t, x, top));
            }
            blocks.push(short("Go to the next step.", x0 + 2.0 * size, top - pitch));
            let answer = "You can't claim the credit for this child. Check the box in the section that discusses the special rule on page one.";
            blocks.push(wrapped(answer, mid, x1 - 0.1 * (x1 - x0), top - pitch, 5));
            top -= 6.0 * pitch + size;
        }
    }
    Page { width: 612.0, height: 792.0, blocks, ..Page::default() }
}

/// A flow chart in two columns, whose answers are short pieces beside the questions that wrap
/// across each column, is two columns. The same pieces with every row on a baseline of the other
/// column are a table's rows, and the page is not columns.
#[test]
fn a_flow_chart_in_two_columns_is_two_columns() {
    for size in [8.0, 10.0, 12.0] {
        let columns = |p: &Page| crate::columns::columns(p).map(|s| s.columns.len());
        assert_eq!(columns(&flow_chart_page(size, 0.5 * size)), Some(2), "{size}");
        assert_eq!(columns(&flow_chart_page(size, 0.0)), None, "{size}");
    }
}

/// A tagged table whose row carries on from the foot of the left column to the head of the right
/// one flows through the columns: the page is two columns. A row whose cells stand side by side
/// across the gutter, on one line, is a table across it, and the page is not columns.
#[test]
fn a_tagged_row_is_across_the_gutter_only_beside_itself() {
    let tag = |row: u32, cell: u32| Some(CellTag { table: 3, row, cell, ..CellTag::default() });
    for row in [0usize, 4, 9] {
        let mut p = two_column_page();
        // Blocks 1 + 2k and 2 + 2k are the left and the right paragraph k, on one line.
        let (last_left, first_right) = (1 + 2 * 13, 2);
        for (i, t) in [(last_left, tag(1, 1)), (first_right, tag(1, 1)), (1 + 2 * row, tag(2, 1))] {
            p.blocks[i].cell = t;
        }
        assert!(crate::columns::columns(&p).is_some_and(|s| s.columns.len() == 2), "{row}: one row carried over");
        p.blocks[2 + 2 * row].cell = tag(2, 2);
        assert!(crate::columns::columns(&p).is_none(), "{row}: a row across the gutter");
    }
}

/// A page reference set close up to the leader before it ("What's New.....6") ends its line as
/// one set after a space does; a leader alone, a year in a sentence or a word does not.
#[test]
fn a_reference_set_close_to_its_leader_ends_its_line() {
    for dot in ['.', '\u{2026}', '\u{00B7}'] {
        let leader: String = std::iter::repeat_n(dot, 12).collect();
        for reference in ["6", "12", "28-30"] {
            assert!(crate::flow::ends_in_reference(&format!("What's New{leader}{reference}")), "{dot:?} {reference}");
            assert!(crate::flow::ends_in_reference(&format!("Refund {leader} {reference}")), "{dot:?} {reference}");
        }
        assert!(!crate::flow::ends_in_reference(&format!("Contents{leader}")), "{dot:?}");
        assert!(!crate::flow::ends_in_reference(&format!("Page{leader}Index")), "{dot:?}");
    }
    assert!(!crate::flow::ends_in_reference("The law took effect in 2025."));
}

/// A table of contents in two columns at `size`: over each column its head, "Contents" and
/// "Page" set bold on one line; under it entries whose leaders run close up to their page
/// numbers, some turning over onto a line indented under a sub-entry's, the left column's lines
/// 1.1 sizes apart and the right column's entries spaced out to 1.6. The tags set it as one table,
/// the heads one row across both columns, each line a row of its own.
fn contents_in_two_columns(size: f64) -> Page {
    let mut blocks = Vec::new();
    let tag = |row: u32, cell: u32| Some(CellTag { table: 9, row, cell, ..CellTag::default() });
    let mut row = 0;
    for (c, [x0, x1], spaced, entries) in [(0, [72.0, 297.0], 1.1, 14), (1, [315.0, 540.0], 1.6, 13)] {
        let head = |t: &str, a: f64, b: f64, cell: u32| Block {
            size: 1.25 * size,
            bold: true,
            cell: tag(0, cell),
            ..block(t, a, 720.0 - 1.25 * size, b, 720.0)
        };
        blocks.push(head("Contents", x0, x0 + 5.0 * size, 2 * c));
        blocks.push(head("Page", x1 - 2.5 * size, x1, 2 * c + 1));
        let mut top = 720.0 - 2.5 * size;
        let mut line = |t: &str, indent: f64, top: f64| {
            row += 1;
            blocks.push(Block { size, cell: tag(row, 0), ..block(t, x0 + indent * size, top - size, x1, top) });
        };
        for k in 0..entries {
            let leader: String = std::iter::repeat_n('.', 40).collect();
            let indent = if k % 3 == 1 { 1.8 } else { 0.0 };
            if k % 5 == 2 && (c == 0 || k < 8) {
                // An entry too long for its line turns over onto a line further in.
                line(&format!("Instructions for the Schedules of Part {k} and"), indent, top);
                top -= 1.1 * size;
                line(&format!("Related Forms{leader}{}", 3 * k + 1), indent + 3.0, top);
            } else {
                line(&format!("Entry {c}-{k}{leader}{}", 3 * k + 1), indent, top);
            }
            top -= spaced * size;
        }
    }
    Page { width: 612.0, height: 792.0, blocks, ..Page::default() }
}

/// A table of contents in two columns is a list of entries in columns, at any size, though the
/// tags set its heads as one row across the gutter and leaders fill its lines: its column
/// heads are no entries side by side, an entry's turnover line is part of it, a number set close
/// up to its leader is a reference, and a column spaced out to its height sets its lines as the
/// other does.
#[test]
fn a_table_of_contents_in_two_columns_is_entries_in_columns() {
    for size in [9.0, 10.0, 12.0] {
        let split = crate::columns::columns(&contents_in_two_columns(size));
        assert!(split.as_ref().is_some_and(|s| s.columns.len() == 2), "{size}: {:?}", split.map(|s| s.gutters));
    }
}

/// A table of contents in two columns that ends halfway down its page ends its first column where
/// the PDF does, with a column break before the second column, whose head and entries Word would
/// otherwise pull up under the first column's last entry. Running text in columns has none.
#[test]
fn a_short_column_of_entries_ends_with_a_column_break() {
    for size in [9.0, 10.0, 12.0] {
        let xml = part(&docx(&[contents_in_two_columns(size)], "Contents"), "word/document.xml");
        assert_eq!(xml.matches("w:type=\"column\"").count(), 1, "{size}: {xml}");
        let at = |s: &str| xml.find(s).unwrap_or(usize::MAX);
        let column_break = at("w:type=\"column\"");
        assert!(at("Entry 0-13") < column_break && column_break < at("Entry 1-0"), "{size}: {xml}");
    }
}

/// A page's title set over its first column only, between rules drawn across all three columns
/// above their text, is the band above them: the rules underline the title and part no columns.
#[test]
fn a_title_over_its_rules_is_the_band_above_the_columns() {
    for (size, rules) in [(16.0, vec![706.0]), (18.0, vec![741.0, 738.5, 706.0]), (22.0, vec![704.0])] {
        let mut p = three_column_page();
        p.blocks.retain(|b| b.rect[3] < 710.0);
        p.blocks.push(Block { size, bold: true, ..block("Refund Information", 42.0, 708.0, 196.0, 708.0 + 1.3 * size) });
        p.rules = rules.iter().map(|y| [42.0, *y, 570.0, *y]).collect();
        assert!(three_columns_under(p, "Refund Information"), "{size} {rules:?}");
    }
}

/// A page in three columns whose text ends two lines into the third is three columns: columns
/// fill in order, and the last holds what is left.
#[test]
fn a_short_last_column_is_a_column() {
    for kept in [1u32, 2, 4] {
        let mut p = three_column_page();
        p.blocks.retain(|b| {
            !b.text.starts_with("Column 2 line") || b.text.split(' ').nth(3).and_then(|k| k.parse::<u32>().ok()).is_some_and(|k| k < kept)
        });
        assert_eq!(crate::columns::columns(&p).map(|s| s.columns.len()), Some(3), "{kept}");
    }
}

/// A bullet that a symbol font sets larger than the text after it, in a cell of several runs, is
/// set at the text's size in Word, where its size would make each of its lines taller than the
/// PDF's.
#[test]
fn a_mark_in_a_cell_takes_the_size_of_its_text() {
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    for (size, scale, mark) in [(10.0, 1.5, "\u{2022}"), (9.0, 1.3, "\u{25A1}"), (12.0, 1.4, "\u{25CF}")] {
        let mut blocks = Vec::new();
        for k in 0..3u32 {
            let top = 700.0 - 6.0 * size * f64::from(k);
            blocks.push(Block { cell: tag(k, 10 * k), size, ..block(&format!("{}.", k + 1), 72.0, top - size, 80.0, top) });
            let cell = tag(k, 10 * k + 1);
            for (j, text) in ["first condition of the question", "second condition of the question"].iter().enumerate() {
                let y = top - 1.2 * size * j as f64;
                blocks.push(Block { cell, size: scale * size, space_around: [false, true], ..block(mark, 100.0, y - scale * size, 106.0, y) });
                blocks.push(Block { cell, size, ..block(text, 110.0, y - size, 300.0, y) });
            }
        }
        let page = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
        let xml = part(&docx(&[page], "Chart"), "word/document.xml");
        let half_points = |s: f64| format!("<w:sz w:val=\"{}\"/>", (2.0 * s).round());
        let mark_runs: Vec<&str> = xml.split("<w:r>").skip(1).filter(|r| r.split("</w:r>").next().is_some_and(|r| r.contains(mark))).collect();
        assert!(!mark_runs.is_empty(), "{size}: {xml}");
        assert!(mark_runs.iter().all(|r| r.contains(&half_points(size))), "{size}: {mark_runs:?}");
    }
}

/// One-line entries grouped with space between the groups keep the leading of the lines set one
/// after another, and the extra as space before, however many of the steps carry space, at any
/// size and pitch.
#[test]
fn spaced_one_line_entries_keep_their_leading() {
    for (size, pitch, extra) in [(10.0, 1.05, 0.8), (9.0, 1.4, 1.5), (12.0, 1.2, 0.6), (7.0, 1.1, 2.0)] {
        let mut page = contents_page(&CONTENTS, size, pitch, '.', false);
        // The entries after the second each stand `extra` em further down: three of the four
        // steps carry space, one is the leading alone.
        for (k, b) in page.blocks.iter_mut().enumerate() {
            let shift = (k / 3).saturating_sub(1) as f64 * extra * size;
            b.rect[1] -= shift;
            b.rect[3] -= shift;
        }
        let paras = read_paragraphs(&[page]);
        for (k, title) in CONTENTS.iter().enumerate().skip(1) {
            let p = paras.iter().find(|p| p.plain_text().contains(title)).unwrap();
            let Some(craft_wordmodel::props::LineSpacing::Exactly(pt)) = p.props.line_spacing else { panic!("{size}: {:?}", p.props.line_spacing) };
            assert!((f64::from(pt) - pitch * size).abs() < 0.1, "{size} {pitch} {extra}: {pt}");
            let before = f64::from(p.props.space_before.unwrap_or(0.0));
            let want = if k >= 2 { extra * size } else { 0.0 };
            assert!((before - want).abs() < 0.2, "{size} {pitch} {extra} {title}: {before}");
        }
    }
}

/// A leader whose dots stand several spaces apart, as forms space theirs, is a leader too.
#[test]
fn a_leader_may_space_its_dots_widely() {
    for gap in [2, 4, 7] {
        let spaced = ["."; 12].join(&" ".repeat(gap));
        let line = format!("Divide line 2 by the number on line 3 {spaced} 4.");
        let found = crate::flow::leaders(&line);
        assert_eq!(found.len(), 1, "{gap}: {found:?}");
        assert_eq!(line.get(found[0].span.clone()).map(str::trim), Some(spaced.as_str()), "{gap}");
    }
    // An ellipsis stays one, however widely it is spaced.
    assert!(crate::flow::leaders("Wait .    .    .    . and see").is_empty());
}

/// A leader repeats its dot at a constant pitch: dots spaced alike, give or take the one space a
/// gap's rounding to whole spaces makes, are a leader; dots strewn at uneven gaps are not.
#[test]
fn a_leader_spaces_its_dots_at_a_constant_pitch() {
    let even = ["."; 8].join("    ");
    let found = crate::flow::leaders(&format!("Total {even} 12"));
    assert_eq!(found.len(), 1, "{found:?}");
    let jittered = ".    .     .    .    .     .    .";
    assert_eq!(crate::flow::leaders(&format!("Total {jittered} 12")).len(), 1);
    for uneven in [". .   .  .", ".  .     . .      .   .", ". . . .      . .  .   ."] {
        let found = crate::flow::leaders(&format!("Total {uneven} 12"));
        assert!(found.is_empty(), "{uneven:?}: {found:?}");
    }
}

/// The text of each body paragraph Word reads back for a page of `blocks`, tabs as `\t`.
fn plain_texts(blocks: Vec<Block>) -> Vec<String> {
    read_paragraphs(&[Page { width: 612.0, height: 792.0, blocks, ..Page::default() }]).iter().map(|p| p.plain_text()).collect()
}

/// One line of a worksheet at `size` pt whose top is at `top`, as a form sets it: its number
/// label, its text a tab after it over `rows` rows that hang at the text's start, a leader of dots
/// `spaces` apart from just after the text's end towards the right, its box holding the spaces
/// after its last dot, and the line number, which starts inside those spaces. Positions scale with
/// the size.
fn worksheet_line(label: &str, text: &str, rows: usize, number: &str, size: f64, top: f64, spaces: usize) -> Vec<Block> {
    let em = |x: f64| x * size;
    let (label_x, text_x, char_w) = (em(6.4), em(8.0), 0.5 * size);
    let pitch = 1.3 * size;
    let row = |k: usize, x1: f64| [text_x, top - em(1.15) - pitch * k as f64, x1, top - pitch * k as f64];
    let last = row(rows.saturating_sub(1), text_x + em(15.0));
    // The leader starts on its dots' grid, less than one pitch after the text's end.
    let dot_pitch = char_w * (spaces + 1) as f64;
    let lead_x = last[2] + 0.9 * dot_pitch;
    let dots = ((em(45.0) - lead_x) / dot_pitch).floor().max(5.0) as usize;
    let leader = vec!["."; dots].join(&" ".repeat(spaces));
    let ink_end = lead_x + leader.chars().count() as f64 * char_w;
    let number_x = ink_end + 0.5 * char_w;
    let mut out = vec![Block { size, ..block(label, label_x, top - em(1.15), label_x + em(0.75), top) }];
    let text_rows: Vec<[f64; 4]> =
        if rows > 1 { (0..rows).map(|k| if k + 1 == rows { last } else { row(k, em(42.0)) }).collect() } else { Vec::new() };
    let right = if rows > 1 { em(42.0) } else { last[2] };
    out.push(Block { size, row_boxes: text_rows, ..block(text, text_x, last[1], right, top) });
    out.push(Block { size, ..block(&format!("{leader}     "), lead_x, last[1], ink_end + 5.0 * char_w, last[3]) });
    out.push(Block { size, ..block(number, number_x, last[1], number_x + em(0.75), last[3]) });
    out
}

/// A leader set as a block of its own leads from the text it starts just after, on the dots' grid,
/// to the line number it ends at: the three are one paragraph, the leader a tab to a stop that
/// draws its dots, at any size and over one row or several. A leader set further from the text
/// than its dots' pitch is no leader of that text.
#[test]
fn a_leader_joins_its_text_and_its_number() {
    // The lines' texts, leaders and numbers, without their labels.
    let unlabelled = |size: f64, shift: f64| worksheet(size, 1, shift).into_iter().filter(|b| b.rect[0] > 7.0 * size).collect::<Vec<_>>();
    for size in [8.3, 10.0, 12.0] {
        let texts = plain_texts(unlabelled(size, 0.0));
        for (label, text, _) in WORKSHEET {
            assert!(texts.iter().any(|t| t.contains(text) && t.trim_end().ends_with(&format!("\t{label}"))), "{size}: {texts:?}");
        }
        // The same leaders three pitches after the texts lead from none of them: no text's
        // paragraph has a stop that draws dots (they share its line, so it may tab to them).
        let blocks = unlabelled(size, 3.0 * size);
        let paras = read_paragraphs(&[Page { width: 612.0, height: 792.0, blocks, ..Page::default() }]);
        let led = |p: &craft_wordmodel::Paragraph| p.props.tabs.iter().flatten().any(|t| t.leader != craft_wordmodel::props::TabLeader::None);
        let texts: Vec<String> = paras.iter().map(|p| p.plain_text()).collect();
        assert!(!paras.iter().any(|p| WORKSHEET.iter().any(|(_, text, _)| p.plain_text().contains(text)) && led(p)), "{size}: {texts:?}");
    }
}

/// A worksheet's lines (label, text, rows): items of one row and of two.
const WORKSHEET: [(&str, &str, usize); 5] = [
    ("4.", "Divide line 2 by the number on line 3", 1),
    ("5.", "Multiply line 4 by the number of months for which payments were made", 2),
    ("6.", "Enter the amount, if any, recovered tax free in years after 1986", 2),
    ("7.", "Subtract line 6 from line 2", 1),
    ("10.", "Add lines 6 and 8", 1),
];

/// [`WORKSHEET`] at `size` pt ([`worksheet_line`]), its leaders' dots `spaces` apart and its
/// leaders and line numbers moved `shift` points right; "10." set flush right under "7.".
fn worksheet(size: f64, spaces: usize, shift: f64) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut top = 700.0;
    for (label, text, rows) in WORKSHEET {
        let mut line = worksheet_line(label, text, rows, label, size, top, spaces);
        // A label of two digits starts a digit further left, so the labels end together.
        if label.len() > 2
            && let Some(b) = line.first_mut()
        {
            b.rect[0] -= 0.5 * size;
        }
        for b in line.iter_mut().skip(2) {
            b.rect[0] += shift;
            b.rect[2] += shift;
        }
        blocks.extend(line);
        top -= 1.3 * size * rows as f64 + 0.4 * size;
    }
    blocks
}

/// A worksheet's lines: each number label a tab before its text, which hangs there over its
/// further rows, and items of one row at the same tab stops, "10." set flush right under "7.".
/// Each label leads its line's text as a list item, at any size.
#[test]
fn a_label_leads_its_hanging_text() {
    for size in [8.3, 10.0, 12.0] {
        let blocks = worksheet(size, 4, 0.0);
        let texts = word_texts(blocks.clone());
        for (label, ..) in WORKSHEET {
            assert!(!texts.iter().any(|t| t.trim() == label), "{size}: {label} is a paragraph of its own: {texts:?}");
        }
        let items = word_list_items(blocks);
        for (_, text, _) in WORKSHEET {
            assert!(items.iter().any(|t| t.contains(text)), "{size}: {text} is no list item: {items:?}");
        }
    }
}

/// Text the page sets on one line in two blocks, a heading from the left and a note flush right
/// ("… Table - Continued" and "(Caution. This is not a tax table.)"), is one paragraph in Word,
/// the note a right tab stop away, the stop where the note ends; a block that is not flush right
/// follows a left stop where it starts. Two paragraphs would stack the note a line lower.
#[test]
fn text_that_shares_a_line_stays_on_one_line() {
    use craft_wordmodel::props::TabAlign;
    let text = |t: &str, y: f64| Block { size: 10.0, ..block(t, 72.0, y, 540.0, y + 10.0) };
    let short = |t: &str, x0: f64, x1: f64, y: f64| Block { size: 9.0, ..block(t, x0, y, x1, y + 9.0) };
    for (second, x0, x1, align, stop) in
        [("(Caution. This is not a tax table.)", 400.0, 540.0, TabAlign::Right, 468.0), ("Date of birth", 300.0, 360.0, TabAlign::Left, 228.0)]
    {
        let blocks = vec![
            text("Readings taken at the meters this month are listed below with their units.", 720.0),
            short("Earned Income Table - Continued", 72.0, 230.0, 700.0),
            short(second, x0, x1, 700.0),
            text("The totals of each meter follow the readings, a line for each of them.", 680.0),
        ];
        let paras = read_paragraphs(&[Page { width: 612.0, height: 792.0, blocks, ..Page::default() }]);
        let texts: Vec<String> = paras.iter().map(|p| p.plain_text()).collect();
        let line = paras.iter().find(|p| p.plain_text().starts_with("Earned")).unwrap();
        assert_eq!(line.plain_text(), format!("Earned Income Table - Continued\t{second}"), "{texts:?}");
        assert_eq!(texts.len(), 3, "{texts:?}");
        let tabs = line.props.tabs.clone().unwrap_or_default();
        assert!(matches!(tabs.as_slice(), [t] if t.align == align && (f64::from(t.pos) - stop).abs() <= 1.0), "{second}: {tabs:?}");
        assert!(matches!(line.props.align, None | Some(craft_wordmodel::props::Align::Left)), "{:?}", line.props.align);
    }
}

/// Columns under a band (a paper's title and authors above its abstract and introduction) start
/// as far below the band as the PDF sets them. Word starts the columns' section right under the
/// band and drops the space before a paragraph at the top of a column after the first, so the
/// space the columns' first paragraphs share is after the band's last paragraph. Without it the
/// columns ride up into the room the PDF leaves.
#[test]
fn columns_under_a_band_keep_the_space_above_them() {
    let mut page = two_column_page();
    // The columns start 60 pt lower: the title ends at 720, the columns' first rows' tops at 644.
    for b in page.blocks.iter_mut().skip(1) {
        let [x0, y0, x1, y1] = [b.rect[0], b.rect[1] - 60.0, b.rect[2], b.rect[3] - 60.0];
        b.rect = [x0, y0, x1, y1];
        b.row_boxes = vec![[x0, y1 - 12.0, x1, y1], [x0, y0, x0 + 100.0, y0 + 12.0]];
    }
    assert!(crate::columns::columns(&page).is_some_and(|s| s.columns.len() == 2 && s.top.blocks.len() == 1));
    let doc = craft_docx::read(&docx(&[page], "Band")).unwrap();
    let paras = body_paragraphs(&doc);
    let at = |name: &str| paras.iter().position(|p| p.plain_text().starts_with(&format!("{name} paragraph 0 "))).unwrap();
    let before = |k: usize| f64::from(paras[k].props.space_before.unwrap_or_default());
    let (left, right) = (at("Left"), at("Right"));
    let (title, band_end) = (&paras[left - 2], &paras[left - 1]);
    assert!(title.plain_text().starts_with("A Study") && band_end.section.is_some(), "{:?}", title.plain_text());
    // 76 pt from the title's foot to the first rows' tops, less their line's room above the box
    // and the break's own line.
    let after = f64::from(title.props.space_after.unwrap_or_default());
    assert!((60.0..=80.0).contains(&after), "space after the band {after} pt");
    assert!(before(left) <= 1.0 && before(right) <= 1.0, "{} {}", before(left), before(right));
}

/// A run-in head ("Categories and Subject Descriptors") set an em before the text it opens, whose
/// next line starts where the head does, is one paragraph with that text: Word reads the head
/// first and the text after it on its line, not the head stacked above the text. A text whose
/// next line hangs at its own start, after a label, is a paragraph of its own.
#[test]
fn a_run_in_head_opens_the_paragraph_on_its_line() {
    for (wrap_x, joined) in [(54.0, true), (196.6, false)] {
        let head = Block { size: 9.0, bold: true, ..block("Categories and Subject Descriptors", 54.0, 700.0, 187.6, 709.0) };
        let text = Block {
            size: 9.0,
            row_boxes: vec![[196.6, 700.0, 293.0, 709.0], [wrap_x, 690.0, 280.0, 699.0]],
            ..block("D.3.4 [Programming Languages]: Processors, incremental compilers, code generation.", wrap_x.min(196.6), 690.0, 293.0, 709.0)
        };
        let texts = plain_texts(vec![head, text]);
        let opens = texts.iter().any(|t| t.starts_with("Categories and Subject Descriptors D.3.4"));
        assert_eq!(opens, joined, "{wrap_x}: {texts:?}");
        assert_eq!(texts.len(), if joined { 1 } else { 2 }, "{wrap_x}: {texts:?}");
    }
}

/// A note set beside several rows of figures, its lines running down past the next rows' middles,
/// covers those rows where they leave its column empty: Word then sets its lines beside them, not
/// all in its first row, which would make that row as tall as the note and every row under it
/// lower. A row that sets text in the note's column ends it, and a cell of one line covers none.
#[test]
fn a_note_beside_rows_of_figures_spans_them() {
    let cell =
        |t: &str, x0: f64, top: f64, bottom: f64| Cell { text: t.into(), size: 6.5, span: 1, rect: [x0, bottom, x0 + 40.0, top], ..Cell::default() };
    let blank = || Cell { size: 11.0, span: 1, ..Cell::default() };
    let rows = |third: Cell| {
        vec![
            vec![
                cell("93,000", 72.0, 700.0, 692.5),
                cell("15,380", 150.0, 700.0, 692.5),
                cell("$100,000 or over use the worksheet", 300.0, 700.0, 671.0),
            ],
            vec![cell("93,050", 72.0, 690.0, 682.5), cell("15,391", 150.0, 690.0, 682.5), blank()],
            vec![cell("93,100", 72.0, 680.0, 672.5), cell("15,402", 150.0, 680.0, 672.5), third],
            vec![cell("93,150", 72.0, 670.0, 662.5), cell("15,413", 150.0, 670.0, 662.5), blank()],
        ]
    };
    let table = |rows| Table { rect: [72.0, 662.5, 340.0, 700.0], cols: vec![72.0, 150.0, 300.0], rows, ruled: None };
    let mut t = table(rows(blank()));
    crate::layout::span_tall_cells(&mut t);
    assert_eq!(t.rows[0][2].rows_below, 2);
    assert!(t.rows[1][2].merged && t.rows[2][2].merged && !t.rows[3][2].merged);
    assert!(t.rows.iter().all(|r| r.len() == 3));
    // Text of its own in the note's column, two rows down, ends the note there.
    let mut t = table(rows(cell("x", 300.0, 680.0, 672.5)));
    crate::layout::span_tall_cells(&mut t);
    assert_eq!(t.rows[0][2].rows_below, 1);
    assert!(t.rows[1][2].merged && !t.rows[2][2].merged);
    // Figures set solid, each line's box over the next one's top, span nothing.
    let mut t = table(rows(blank()));
    for row in &mut t.rows {
        row[2] = blank();
    }
    t.rows[0][1] = cell("15,380", 150.0, 700.0, 687.0);
    crate::layout::span_tall_cells(&mut t);
    assert!(t.rows.iter().flatten().all(|c| c.rows_below == 0 && !c.merged));
}

/// In the Word export, the note beside rows of figures starts a vertical merge that the rows it
/// runs beside continue.
#[test]
fn a_word_note_beside_rows_of_figures_merges_down() {
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    let fig = |t: &str, row: u32, cell: u32, x0: f64, top: f64| Block { size: 6.5, cell: tag(row, cell), ..block(t, x0, top - 7.5, x0 + 30.0, top) };
    let mut blocks = Vec::new();
    for (k, top) in [700.0, 690.0, 680.0, 670.0].into_iter().enumerate() {
        let row = 10 + k as u32;
        blocks.push(fig(&format!("93,{k}00"), row, 100 + 3 * row, 72.0, top));
        blocks.push(fig(&format!("15,{k}80"), row, 101 + 3 * row, 150.0, top));
    }
    blocks.push(Block { size: 6.5, cell: tag(10, 132), ..block("$100,000 or over use the worksheet", 300.0, 671.0, 360.0, 700.0) });
    let page = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let xml = part(&docx(&[page], "Note"), "word/document.xml");
    assert_eq!(xml.matches("<w:vMerge w:val=\"restart\"/>").count(), 1, "{xml}");
    assert_eq!(xml.matches("<w:vMerge/>").count(), 2, "{xml}");
}

/// A paragraph of one line, on a page whose paragraphs give no pitch, is as tall as its glyphs'
/// box (16 pt text, 18.3 pt from ascent to descent), not Word's default spacing, which sets the
/// line about 22.6 pt tall and everything under it lower.
#[test]
fn a_one_line_paragraph_is_as_tall_as_its_glyphs() {
    use craft_wordmodel::props::LineSpacing;
    let blocks = vec![
        Block { size: 14.0, ..block("Example table", 72.0, 679.7, 166.3, 696.1) },
        Block { size: 16.0, ..block("This is an example of a data table.", 72.0, 661.3, 295.7, 679.6) },
    ];
    let p = Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let doc = craft_docx::read(&docx(&[p], "Line")).unwrap();
    let caption = doc
        .body
        .iter()
        .find_map(|b| match &**b {
            craft_wordmodel::Block::Para(p) if p.plain_text().starts_with("This is") => Some(p.clone()),
            _ => None,
        })
        .unwrap();
    assert!(
        matches!(caption.props.line_spacing, Some(LineSpacing::Exactly(pt)) if (f64::from(pt) - 18.3).abs() <= 0.05),
        "{:?}",
        caption.props.line_spacing
    );
}

/// A table first on its page starts as far below the top of the text column as the PDF sets it,
/// as a first paragraph does: a 1 pt paragraph spaced from the top holds the room (a table has no
/// space before of its own). Without it Word sets the table, and the page under it, at the top.
#[test]
fn a_table_first_on_its_page_starts_where_the_pdf_has_it() {
    let size = 10.0;
    let tag = |row: u32, cell: u32| Some(CellTag { table: 1, row, cell, header: false, ..CellTag::default() });
    let cell = |t: &str, row: u32, c: u32, x0: f64, top: f64| Block {
        size,
        font: "ABCDEF+TimesNewRomanPSMT".into(),
        cell: tag(row, c),
        ..block(t, x0, top - size, x0 + 60.0, top)
    };
    let first =
        Block { size, font: "ABCDEF+TimesNewRomanPSMT".into(), ..block("The first page starts at the top margin.", 72.0, 710.0, 400.0, 720.0) };
    let table = vec![
        cell("Meter", 10, 100, 72.0, 680.0),
        cell("Reading", 10, 101, 300.0, 680.0),
        cell("A1", 11, 102, 72.0, 664.0),
        cell("12", 11, 103, 300.0, 664.0),
    ];
    let page = |blocks| Page { width: 612.0, height: 792.0, blocks, ..Page::default() };
    let xml = part(&docx(&[page(vec![first]), page(table)], "Top"), "word/document.xml");
    assert!(xml.contains("w:top=\"1440\""), "a 72 pt top margin: {xml}");
    let before_table = xml.split("<w:tbl>").next().unwrap_or_default();
    let spacer = before_table.rsplit("<w:p>").next().unwrap_or_default();
    // The table's text tops out at 680: 40 pt under the margin, less the spacer's own line.
    assert!(spacer.contains("w:before=\"780\"") && spacer.contains("w:line=\"20\" w:lineRule=\"exact\""), "{spacer}");
}

/// A centred line of names and superscript marks, each a part of its own, that the PDF ends with
/// room left for the next line's first name was broken on purpose: Word keeps the break (a line
/// break in the joined paragraph) instead of pulling the name back up. A line that runs to the
/// measure's edge, or before a first word too long for its room, wraps as before.
#[test]
fn a_line_broken_with_room_left_keeps_its_break() {
    let piece = |t: &str, x0: f64, x1: f64, bottom: f64, size: f64| Block { size, ..block(t, x0, bottom, x1, bottom + size * 0.9) };
    let page = |end: f64, next: &str| {
        let blocks = vec![
            piece("Mohammad R. Haghighat", 93.5, 207.7, 629.6, 11.0),
            piece("$", 207.7, 211.9, 634.3, 8.0),
            piece(", Blake Kaplan , Graydon Hoare , Boris Zbarsky , Jason Orendorff ,", 212.4, end, 629.6, 11.0),
            piece(next, 68.3, 541.3, 616.6, 11.0),
        ];
        Page { width: 612.0, height: 792.0, blocks, ..Page::default() }
    };
    const NEXT: &str = "Jesse Ruderman , Edwin Smith , Rick Reitmaier , Michael Bebenita , Mason Chang , Michael Franz";
    let xml = part(&docx(&[page(516.6, NEXT)], "Authors"), "word/document.xml");
    let joined = xml.split("<w:p>").find(|p| p.contains("Orendorff")).unwrap_or_default();
    assert!(joined.contains("Jesse") && joined.contains("<w:br/>"), "{joined}");
    // The same line ending in a space keeps its break too.
    let mut spaced = page(516.6, NEXT);
    spaced.blocks[2].text.push(' ');
    let xml = part(&docx(&[spaced], "Authors"), "word/document.xml");
    let joined = xml.split("<w:p>").find(|p| p.contains("Orendorff")).unwrap_or_default();
    assert!(joined.contains("Jesse") && joined.contains("<w:br/>"), "{joined}");
    // A line indented from the left that runs to the measure's right edge ran on, however short
    // the next word.
    let short = "Jo Ruderman , Edwin Smith , Rick Reitmaier , Michael Bebenita , Mason Chang , Michael Franz";
    let xml = part(&docx(&[page(541.0, short)], "Authors"), "word/document.xml");
    let joined = xml.split("<w:p>").find(|p| p.contains("Orendorff")).unwrap_or_default();
    assert!(joined.contains("Jo Ruderman") && !joined.contains("<w:br/>"), "{joined}");
    // A first word too long for the room left: the line wrapped.
    let long = "Jessamine-Ruderman , Edwin Smith , Rick Reitmaier , Michael Bebenita , Mason Chang , Michael Franz";
    let xml = part(&docx(&[page(516.6, long)], "Authors"), "word/document.xml");
    let joined = xml.split("<w:p>").find(|p| p.contains("Orendorff")).unwrap_or_default();
    assert!(joined.contains("Jessamine") && !joined.contains("<w:br/>"), "{joined}");
}
