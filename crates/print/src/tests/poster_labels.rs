//! Poster tile labels: each tile's page, row and column, printed in the margin above it.

use super::*;
use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest, RequestKind};

fn poster(pages: Vec<usize>, labels: bool) -> Settings {
    settings(pages, Layout::Poster { scale: 400.0, overlap: 36.0, cut_marks: true, labels })
}

#[test]
fn poster_tiles_are_labelled_with_their_place_in_the_poster() {
    let sheets = layout(&[(200.0, 300.0), (200.0, 300.0)], &poster(vec![1], true)).unwrap();
    let texts: Vec<&str> = sheets
        .iter()
        .map(|s| {
            assert_eq!(s.texts.len(), 1);
            s.texts[0].text.as_str()
        })
        .collect();
    assert_eq!(
        texts,
        [
            "Page 2: row 1 of 2, column 1 of 2",
            "Page 2: row 1 of 2, column 2 of 2",
            "Page 2: row 2 of 2, column 1 of 2",
            "Page 2: row 2 of 2, column 2 of 2"
        ],
        "row by row from the top-left, as the tiles are laid out"
    );
    for s in &sheets {
        let t = &s.texts[0];
        assert!(t.at.1 > s.size.1 - MARGIN && t.at.1 + t.size < s.size.1, "in the top margin: {t:?}");
        assert!(t.at.0 > MARGIN && t.at.0 + 0.6 * t.size * (t.text.len() as f64) < s.size.0 - MARGIN, "between the cut marks: {t:?}");
    }
    assert!(layout(&[(200.0, 300.0)], &poster(vec![0], false)).unwrap().iter().all(|s| s.texts.is_empty()), "labels are off unless asked for");
}

#[test]
fn a_label_shrinks_to_fit_a_narrow_sheet() {
    let narrow = Settings { paper: (150.0, 200.0), ..poster(vec![0], true) };
    let sheets = layout(&[(200.0, 300.0)], &narrow).unwrap();
    let t = &sheets[0].texts[0];
    assert!(t.size < 7.0 && t.size > 0.0, "{t:?}");
    assert!(t.at.0 + 0.6 * t.size * t.text.len() as f64 <= sheets[0].size.0 - MARGIN - 4.0 + 0.01, "{t:?}");
    let sliver =
        Settings { paper: (100.0, 200.0), ..settings(vec![0], Layout::Poster { scale: 100.0, overlap: 0.0, cut_marks: true, labels: true }) };
    assert!(layout(&[(200.0, 300.0)], &sliver).unwrap().iter().all(|s| s.texts.is_empty()), "too narrow for a readable label");
}

#[test]
fn printed_labels_read_back_above_each_tile() {
    read_back_labels(&poster(vec![0], true));
}

#[test]
fn printed_labels_on_a_narrow_sheet_stay_between_the_cut_marks() {
    let narrow = settings(vec![0], Layout::Poster { scale: 100.0, overlap: 0.0, cut_marks: true, labels: true });
    read_back_labels(&Settings { paper: (150.0, 200.0), ..narrow });
}

/// Renders each printed sheet of `settings` (a poster of the one-page fixture), finds the label
/// its layout gives it and checks every glyph sits in the top margin, between the corners' cut
/// marks.
fn read_back_labels(settings: &Settings) {
    let sheets = layout(&[(200.0, 300.0)], settings).unwrap();
    assert!(sheets.len() > 1 && sheets.iter().all(|s| s.texts.len() == 1), "one label a tile");
    let printed = impose(&fixture(1), settings).unwrap();
    let mut renderer = PageRenderer::new(Arc::new(printed), RenderConfig::default());
    for (page, sheet) in sheets.iter().enumerate() {
        let r = renderer.render(RenderRequest { page, kind: RequestKind::Text, tile: None, scale: 1.0, tag: 0, preview: false });
        assert_eq!(r.error, None);
        let text = r.text.unwrap();
        let found = text.find(&sheet.texts[0].text);
        assert_eq!(found.len(), 1, "sheet {page}: {}", text.plain_text());
        let rects = text.glyph_rects(&found[0].clone().collect::<Vec<_>>());
        let right = (sheet.size.0 - MARGIN) as f32;
        for r in rects {
            // View space is y down: the top margin is y in 0..MARGIN.
            assert!(r[1] >= 0.0 && r[3] <= MARGIN as f32 && r[0] > MARGIN as f32 && r[2] < right, "sheet {page}: glyph at {r:?}");
        }
    }
}

#[test]
fn label_text_is_escaped_for_a_literal_string() {
    assert_eq!(crate::imposition::literal(r"a (b) \c é"), r"a \(b\) \\c \351");
    assert_eq!(crate::imposition::literal("€ – ß 日"), r"\200 \226 \337 ?");
}

const GERMAN: &str = "Seite {page}: Zeile {row} von {rows}, Spalte {column} von {columns} (Größe für Käse)";

#[test]
fn a_label_takes_its_wording_from_the_template() {
    assert_eq!(poster_tile_label("", 1, 0, 2, 3, 4), "Page 2: row 1 of 3, column 3 of 4", "no template: English");
    assert_eq!(
        poster_tile_label("  ", 0, 0, 0, 1, 1),
        POSTER_LABEL_ENGLISH.replace("{page}", "1").replace("{row}", "1").replace("{rows}", "1").replace("{column}", "1").replace("{columns}", "1")
    );
    assert_eq!(poster_tile_label("Страница {page}", 0, 0, 0, 1, 1), "Page 1: row 1 of 1, column 1 of 1", "a script the sheet can't draw: English");
    assert_eq!(poster_tile_label("Page {page} œ š ž", 0, 0, 0, 1, 1), "Page 1 œ š ž", "French and Czech letters are drawable");
    assert_eq!(poster_tile_label("{column}/{columns} {row}/{rows} p{page} {x}", 0, 1, 2, 5, 6), "3/6 2/5 p1 {x}", "any order, unknown braces kept");
    let sheets = layout(&[(200.0, 300.0)], &Settings { label_template: GERMAN.into(), ..poster(vec![0], true) }).unwrap();
    assert_eq!(sheets[1].texts[0].text, "Seite 1: Zeile 1 von 2, Spalte 2 von 2 (Größe für Käse)", "the preview's sheets carry the same text");
}

#[test]
fn accented_labels_print_and_read_back() {
    let settings = Settings { label_template: GERMAN.into(), ..poster(vec![0], true) };
    let sheets = layout(&[(200.0, 300.0)], &settings).unwrap();
    assert!(sheets.iter().all(|s| s.texts[0].text.contains("Größe für Käse")));
    read_back_labels(&settings);
}

#[test]
fn every_win_ansi_mark_has_its_code() {
    let marks = "€‚ƒ„…†‡ˆ‰Š‹ŒŽ‘’“”•–—˜™š›œžŸ";
    let codes = [
        0x80, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x8B, 0x8C, 0x8E, 0x91, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A,
        0x9B, 0x9C, 0x9E, 0x9F,
    ];
    assert_eq!(marks.chars().count(), codes.len());
    for (ch, code) in marks.chars().zip(codes) {
        assert_eq!(crate::imposition::literal(&ch.to_string()), format!("\\{code:03o}"), "{ch}");
    }
}
