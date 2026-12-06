//! Original synthetic PDFs for #9144 row labels: same-baseline placement must not depend on
//! content-stream order or the value's font size. No external document or font file is used.
use std::sync::Arc;

use lopdf::{Document, Object, Stream, dictionary};

use crate::{PageRenderer, RenderConfig};

fn extract(runs: &[(&str, f32, f32, f32)]) -> String {
    let mut document = Document::with_version("1.7");
    let font = document.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let operators: String = runs.iter().map(|(text, x, y, size)| format!("BT /F1 {size} Tf 1 0 0 1 {x} {y} Tm ({text}) Tj ET\n")).collect();
    let content = document.add_object(Stream::new(dictionary! {}, operators.into_bytes()));
    let pages = document.new_object_id();
    let page = document.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 400.into(), 400.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } }, "Contents" => content
    });
    document.objects.insert(pages, dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1 }.into());
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    document.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    let mut renderer = PageRenderer::new(Arc::new(bytes), RenderConfig::default());
    assert_eq!(renderer.page_count(), 1);
    let text = renderer.filtered_text(0, Default::default()).unwrap().plain_text();
    let mut actual: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    let mut expected: Vec<char> = runs.iter().flat_map(|(text, _, _, _)| text.chars()).filter(|c| !c.is_whitespace()).collect();
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected, "all synthetic source characters survive");
    text
}

fn label_runs(value_first: bool, value_size: f32, value_y: f32) -> Vec<(&'static str, f32, f32, f32)> {
    let label = ("1", 40.0, 300.0, 10.0);
    let value = ("Sentence value.", 100.0, value_y, value_size);
    let continuation = ("Quoted continuation.", 40.0, 288.0, 10.0);
    if value_first { vec![value, label, continuation] } else { vec![label, value, continuation] }
}

#[test]
fn same_baseline_row_keeps_its_label_across_draw_order_and_value_size() {
    let mut failures = Vec::new();
    for value_first in [false, true] {
        for value_size in [8.0, 10.0, 14.0, 18.0] {
            let text = extract(&label_runs(value_first, value_size, 300.0));
            let lines: Vec<&str> = text.lines().collect();
            let row = lines.iter().position(|line| line.split_whitespace().next() == Some("1") && line.contains("Sentence value."));
            let continuation = lines.iter().position(|line| line.contains("Quoted continuation."));
            let kept = row.zip(continuation).is_some_and(|(row, continuation)| row < continuation);
            eprintln!("LABEL_ROW value_first={value_first} value_size={value_size} kept={kept} text={text:?}");
            if !kept {
                failures.push(format!("value_first={value_first}, value_size={value_size}"));
            }
        }
    }
    assert!(failures.is_empty(), "same-baseline row separated: {}", failures.join("; "));
}

#[test]
fn nearby_text_on_a_different_baseline_is_not_the_labels_value() {
    for value_first in [false, true] {
        let text = extract(&label_runs(value_first, 14.0, 294.0));
        assert!(
            !text.lines().any(|line| line.split_whitespace().next() == Some("1") && line.contains("Sentence value.")),
            "distinct baselines stay distinct: {text}"
        );
    }
}

#[test]
fn prose_columns_keep_their_lines_together_when_right_column_is_drawn_first() {
    let left = [("Left column paragraph one.", 40.0, 300.0, 10.0), ("Left column paragraph two.", 40.0, 288.0, 10.0)];
    let right = [("Right column paragraph one.", 240.0, 300.0, 10.0), ("Right column paragraph two.", 240.0, 288.0, 10.0)];
    for right_first in [false, true] {
        let runs: Vec<_> = if right_first { right.into_iter().chain(left).collect() } else { left.into_iter().chain(right).collect() };
        let text = extract(&runs);
        let lines: Vec<&str> = text.lines().collect();
        let positions: Vec<usize> = [left[0].0, left[1].0, right[0].0, right[1].0]
            .iter()
            .map(|name| lines.iter().position(|line| line == name).expect("each prose line survives separately"))
            .collect();
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "columns stay intact, right_first={right_first}: {text}");
    }
}
