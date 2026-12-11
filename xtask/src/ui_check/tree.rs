//! Checks on a `ui.inspect` tree: find a widget, and find widgets that overlap each other or are
//! cut off by the window.
//!
//! What it can't see: text cut short inside its own widget. AccessKit carries a widget's full
//! label, not what was drawn, so truncated text in a box that fits is not reported.

use serde_json::Value;

/// One widget from `ui.inspect`, with its parent found from the depths.
#[derive(Clone, Debug)]
pub struct Widget {
    pub role: String,
    pub label: String,
    pub enabled: bool,
    pub interactive: bool,
    pub rect: Option<[f32; 4]>,
    pub parent: Option<usize>,
}

/// The widgets of an inspect reply, in tree order.
pub fn widgets(inspect: &Value) -> Vec<Widget> {
    let mut out: Vec<Widget> = Vec::new();
    // The nearest widget at each depth so far: a widget's parent is the last one a level up.
    let mut at_depth: Vec<usize> = Vec::new();
    for w in inspect["widgets"].as_array().into_iter().flatten() {
        let depth = w["depth"].as_u64().and_then(|d| usize::try_from(d).ok()).unwrap_or(0).min(512);
        let parent = depth.checked_sub(1).and_then(|d| at_depth.get(d).copied());
        let rect = w["rect"].as_array().and_then(|r| {
            let v: Vec<f32> = r.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect();
            (v.len() == 4 && v.iter().all(|x| x.is_finite())).then(|| [v[0], v[1], v[2], v[3]])
        });
        out.push(Widget {
            role: w["role"].as_str().unwrap_or_default().to_owned(),
            // Static text carries its words as the value (AccessKit `Label`), with no label.
            label: w["label"]
                .as_str()
                .filter(|l| !l.is_empty())
                .or_else(|| w["value"].as_str().filter(|_| w["role"] == "Label"))
                .unwrap_or_default()
                .to_owned(),
            enabled: w["enabled"].as_bool().unwrap_or(true),
            interactive: w["clickable"].as_bool().unwrap_or(false) || w["focusable"].as_bool().unwrap_or(false),
            rect,
            parent,
        });
        at_depth.truncate(depth);
        at_depth.push(out.len() - 1);
    }
    out
}

fn area(r: [f32; 4]) -> f32 {
    (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0)
}

fn intersection(a: [f32; 4], b: [f32; 4]) -> f32 {
    area([a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])])
}

fn is_ancestor(ws: &[Widget], maybe: usize, of: usize) -> bool {
    let mut at = ws.get(of).and_then(|w| w.parent);
    let mut hops = 0;
    while let Some(p) = at {
        if p == maybe {
            return true;
        }
        hops += 1;
        if hops > 512 {
            return false;
        }
        at = ws.get(p).and_then(|w| w.parent);
    }
    false
}

fn has_interactive_ancestor(ws: &[Widget], i: usize) -> bool {
    let mut at = ws.get(i).and_then(|w| w.parent);
    let mut hops = 0;
    while let Some(p) = at {
        if ws.get(p).is_some_and(|w| w.interactive) {
            return true;
        }
        hops += 1;
        if hops > 512 {
            return false;
        }
        at = ws.get(p).and_then(|w| w.parent);
    }
    false
}

/// What the layout check found at one window size.
#[derive(Debug, Default, serde::Serialize)]
pub struct LayoutFindings {
    pub checked: usize,
    /// Widgets entirely outside the window: scrolled away or hidden, not counted as problems.
    pub off_screen: usize,
    pub clipped: Vec<String>,
    pub overlaps: Vec<String>,
}

impl LayoutFindings {
    pub fn ok(&self) -> bool {
        self.clipped.is_empty() && self.overlaps.is_empty()
    }
}

fn describe(w: &Widget) -> String {
    let r = w.rect.unwrap_or_default();
    format!("{} {:?} [{:.0},{:.0},{:.0},{:.0}]", w.role, w.label, r[0], r[1], r[2], r[3])
}

/// Overlap and clipping among the widgets a person reads or uses: those with an accessible name
/// and an area. Unnamed nodes (egui's window-resize edges, a scroll area's content, layout
/// containers) and `TextRun`s (the runs inside a `Label`) are left out. `window` is
/// `[width, height]` in the inspect tree's units.
///
/// While a dialog is open (a node with role `Dialog`), only the widgets inside one are checked:
/// the tree has no stacking order, and what a modal dialog covers isn't on show.
///
/// - **Clipped:** partly outside the window (0.5 tolerance).
/// - **Overlap:** two such widgets, neither inside the other in the tree, whose rectangles share
///   more than 2 square units and more than 10 % of the smaller one. Two nodes with the same
///   rectangle and label are one widget told twice and are skipped.
pub fn layout(ws: &[Widget], window: [f32; 2], allow_overlap: &[String], allow_clipped: &[String]) -> LayoutFindings {
    const TOL: f32 = 0.5;
    let mut found = LayoutFindings::default();
    let mut candidates: Vec<usize> = Vec::new();
    let dialogs: Vec<usize> = ws.iter().enumerate().filter(|(_, w)| w.role == "Dialog").map(|(i, _)| i).collect();
    for (i, w) in ws.iter().enumerate() {
        if !dialogs.is_empty() && !dialogs.iter().any(|d| is_ancestor(ws, *d, i)) {
            continue;
        }
        let Some(r) = w.rect else { continue };
        if area(r) <= 0.0 || w.label.trim().is_empty() || w.role == "TextRun" {
            continue;
        }
        // Text inside a button or field is part of it, checked as that widget.
        if has_interactive_ancestor(ws, i) {
            continue;
        }
        if r[2] <= 0.0 || r[3] <= 0.0 || r[0] >= window[0] || r[1] >= window[1] {
            found.off_screen += 1;
            continue;
        }
        found.checked += 1;
        if (r[0] < -TOL || r[1] < -TOL || r[2] > window[0] + TOL || r[3] > window[1] + TOL) && !allow_clipped.contains(&w.label) {
            found.clipped.push(describe(w));
        }
        candidates.push(i);
    }
    for (n, &a) in candidates.iter().enumerate() {
        for &b in &candidates[n + 1..] {
            let (wa, wb) = (&ws[a], &ws[b]);
            let (Some(ra), Some(rb)) = (wa.rect, wb.rect) else { continue };
            if (ra == rb && wa.label == wb.label) || is_ancestor(ws, a, b) || is_ancestor(ws, b, a) {
                continue;
            }
            if allow_overlap.contains(&wa.label) || allow_overlap.contains(&wb.label) {
                continue;
            }
            let shared = intersection(ra, rb);
            if shared > 2.0 && shared > 0.1 * area(ra).min(area(rb)) {
                found.overlaps.push(format!("{} overlaps {}", describe(wa), describe(wb)));
            }
        }
    }
    found
}

/// The widgets labelled exactly `label` (and of `role`, when given).
pub fn find<'a>(ws: &'a [Widget], label: &str, role: Option<&str>) -> Vec<&'a Widget> {
    ws.iter().filter(|w| w.label == label && role.is_none_or(|r| w.role == r)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tree(nodes: &[(usize, &str, &str, bool, [f32; 4])]) -> Vec<Widget> {
        let widgets: Vec<Value> = nodes
            .iter()
            .enumerate()
            .map(|(i, (depth, role, label, click, r))| json!({ "id": i.to_string(), "depth": depth, "role": role, "label": label, "clickable": click, "rect": r }))
            .collect();
        widgets_of(&json!({ "widgets": widgets }))
    }

    fn widgets_of(v: &Value) -> Vec<Widget> {
        widgets(v)
    }

    #[test]
    fn parents_come_from_depths() {
        let ws = tree(&[
            (0, "Window", "", false, [0.0, 0.0, 100.0, 100.0]),
            (1, "Button", "A", true, [0.0, 0.0, 10.0, 10.0]),
            (2, "Label", "A", false, [1.0, 1.0, 9.0, 9.0]),
            (1, "Button", "B", true, [20.0, 0.0, 30.0, 10.0]),
        ]);
        assert_eq!(ws[1].parent, Some(0));
        assert_eq!(ws[2].parent, Some(1));
        assert_eq!(ws[3].parent, Some(0));
        assert!(is_ancestor(&ws, 0, 2));
    }

    #[test]
    fn overlap_and_clipping_are_found_and_nesting_is_not_overlap() {
        let ws = tree(&[
            (0, "Window", "", false, [0.0, 0.0, 200.0, 100.0]),
            (1, "Button", "Open", true, [10.0, 10.0, 60.0, 30.0]),
            (2, "Label", "Open", false, [12.0, 12.0, 58.0, 28.0]),
            (1, "Button", "Save", true, [50.0, 10.0, 100.0, 30.0]),
            (1, "Button", "Cut off", true, [180.0, 10.0, 230.0, 30.0]),
            (1, "Button", "Scrolled away", true, [10.0, 500.0, 60.0, 520.0]),
            (1, "Button", "Twice", true, [120.0, 50.0, 140.0, 60.0]),
            (1, "Button", "Twice", true, [120.0, 50.0, 140.0, 60.0]),
        ]);
        let f = layout(&ws, [200.0, 100.0], &[], &[]);
        assert_eq!(f.overlaps.len(), 1, "{:?}", f.overlaps);
        assert!(f.overlaps[0].contains("Open") && f.overlaps[0].contains("Save"));
        assert_eq!(f.clipped.len(), 1);
        assert!(f.clipped[0].contains("Cut off"));
        assert_eq!(f.off_screen, 1);
        assert!(!f.ok());
        let allowed = layout(&ws, [200.0, 100.0], &["Save".into()], &["Cut off".into()]);
        assert!(allowed.ok(), "{allowed:?}");
    }

    #[test]
    fn static_text_is_named_by_its_value_and_unnamed_nodes_are_left_out() {
        let v = json!({ "widgets": [
            { "depth": 0, "role": "Window", "rect": [0, 0, 200, 100] },
            { "depth": 1, "role": "Label", "value": "Theme file", "rect": [10, 10, 80, 20] },
            { "depth": 2, "role": "TextRun", "value": "Theme file", "rect": [10, 10, 80, 20] },
            { "depth": 1, "role": "Unknown", "clickable": true, "rect": [0, 0, 200, 5] },
            { "depth": 1, "role": "Unknown", "focusable": true, "rect": [0, 0, 190, 4000] }
        ] });
        let ws = widgets(&v);
        assert_eq!(find(&ws, "Theme file", Some("Label")).len(), 1);
        let f = layout(&ws, [200.0, 100.0], &[], &[]);
        assert!(f.ok(), "{f:?}");
        assert_eq!(f.checked, 1);
    }

    #[test]
    fn under_an_open_dialog_only_the_dialog_is_checked() {
        let v = json!({ "widgets": [
            { "depth": 0, "role": "Window", "rect": [0, 0, 200, 100] },
            { "depth": 1, "role": "Button", "label": "Behind", "clickable": true, "rect": [10, 10, 60, 30] },
            { "depth": 1, "role": "Dialog" },
            { "depth": 2, "role": "TextInput", "label": "Search", "focusable": true, "rect": [20, 10, 80, 30] },
            { "depth": 2, "role": "Label", "value": "Cut", "rect": [-20, 40, 30, 50] }
        ] });
        let f = layout(&widgets(&v), [200.0, 100.0], &[], &[]);
        assert!(f.overlaps.is_empty(), "{f:?}");
        assert_eq!(f.clipped.len(), 1);
        assert!(f.clipped[0].contains("Cut"));
    }

    #[test]
    fn a_touching_edge_is_not_an_overlap() {
        let ws = tree(&[
            (0, "Button", "A", true, [0.0, 0.0, 10.0, 10.0]),
            (0, "Button", "B", true, [10.0, 0.0, 20.0, 10.0]),
            (0, "Button", "C", true, [9.9, 0.0, 30.0, 10.0]),
        ]);
        let f = layout(&ws, [100.0, 100.0], &[], &[]);
        // C shares 0.1 x 10 with A (under 2), and its whole left part with B.
        assert_eq!(f.overlaps.len(), 1, "{:?}", f.overlaps);
        assert!(f.overlaps[0].contains("\"B\"") && f.overlaps[0].contains("\"C\""));
    }

    #[test]
    fn hostile_trees_do_not_panic() {
        let v = json!({ "widgets": [ { "depth": 99999999 }, { "depth": -1, "rect": [1, "x", 3, 4] }, { "rect": [f64::MAX, 0, 1, 1] }, 7, null ] });
        let ws = widgets(&v);
        let _ = layout(&ws, [10.0, 10.0], &[], &[]);
        assert!(find(&ws, "", None).len() <= ws.len());
    }
}
