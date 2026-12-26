//! `comment_list` narrows and orders what it lists: `author`, `type`, `status`, `color` and `text`
//! filters, `sort` by page, date or author, and `order`. A thread (a comment with its replies)
//! stays whole, as in the Comments panel.

use std::path::{Path, PathBuf};

use pdfcraft_automation::{Automation, Content, ToolError};
use serde_json::{Value, json};

fn workdir(test: &str) -> PathBuf {
    // Tests run in parallel and each clears its own folder.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("pdfcraft-comment-list-{test}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn auto(dir: &Path) -> Automation {
    Automation::new().with_root(dir).unwrap().with_clock(|| 1_700_000_000)
}

fn call(a: &mut Automation, args: Value) -> Result<Value, ToolError> {
    a.call("comment_list", &args).map(|mut c| match c.remove(0) {
        Content::Json(v) => v,
        other => panic!("expected JSON, got {other:?}"),
    })
}

fn list(a: &mut Automation, args: Value) -> Value {
    call(a, args.clone()).unwrap_or_else(|e| panic!("comment_list {args}: {e}"))
}

/// Four comments by two authors in the list's order (page, then top edge) a (Alice, note, red, 5 Mar), b (Bob, square, blue,
/// 1 Jan, Accepted by Carol), c (Alice, note, blue, 1 Feb, Rejected by Carol) and d (Bob, square, no
/// colour, no date). Bob replies to a.
const FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [5 0 R 6 0 R 9 0 R 10 0 R] >> endobj
4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [7 0 R 8 0 R 11 0 R] >> endobj
5 0 obj << /Type /Annot /Subtype /Text /Rect [20 140 40 160] /NM (a) /T (Alice) /Contents (Check the Totals) /C [0.8902 0.1333 0.1333] /M (D:20260305090000Z) >> endobj
6 0 obj << /Type /Annot /Subtype /Square /Rect [20 20 100 60] /NM (b) /T (Bob) /Contents (Margin too narrow) /C [0 0 1] /M (D:20260101090000Z) >> endobj
7 0 obj << /Type /Annot /Subtype /Text /Rect [20 140 40 160] /NM (c) /T (Alice) /Contents (Typo in title) /C [0 0 1] /M (D:20260201090000Z) >> endobj
8 0 obj << /Type /Annot /Subtype /Square /Rect [20 20 100 60] /NM (d) /T (Bob) /Contents (Redraw this) >> endobj
9 0 obj << /Type /Annot /Subtype /Text /Rect [60 20 80 40] /NM (a-reply) /T (Bob) /Contents (Good catch, ZEBRA stripes) /IRT 5 0 R /M (D:20260306090000Z) >> endobj
10 0 obj << /Type /Annot /Subtype /Text /Rect [60 60 80 80] /NM (b-state) /T (Carol) /IRT 6 0 R /StateModel /Review /State /Accepted >> endobj
11 0 obj << /Type /Annot /Subtype /Text /Rect [60 60 80 80] /NM (c-state) /T (Carol) /IRT 7 0 R /StateModel /Review /State /Rejected >> endobj
trailer << /Root 1 0 R >>
%%EOF";

fn open() -> (Automation, u64) {
    open_with("fixture", FIXTURE)
}

fn open_with(name: &str, pdf: &[u8]) -> (Automation, u64) {
    let dir = workdir(name);
    std::fs::write(dir.join("review.pdf"), pdf).unwrap();
    let mut a = auto(&dir);
    let doc = match a.call("doc_open", &json!({ "path": "review.pdf" })).unwrap().remove(0) {
        Content::Json(v) => v["doc"].as_u64().unwrap(),
        other => panic!("{other:?}"),
    };
    (a, doc)
}

fn ids(v: &Value) -> Vec<&str> {
    v["comments"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect()
}

#[test]
fn no_filter_lists_every_comment_as_before() {
    let (mut a, doc) = open();
    let all = list(&mut a, json!({ "doc": doc }));
    assert_eq!(ids(&all), ["a", "b", "c", "d"], "{all}");
    assert_eq!(all["count"], 4);
    assert!(all.get("total").is_none(), "an unfiltered list keeps its shape: {all}");
    assert_eq!(all["comments"][0]["replies"].as_array().map(Vec::len), Some(1), "{all}");
    for explicit in [json!({ "sort": "page" }), json!({ "sort": "page", "order": "asc" })] {
        let mut args = explicit;
        args["doc"] = json!(doc);
        assert_eq!(list(&mut a, args), all);
    }
}

#[test]
fn author_keeps_the_threads_of_that_author_in_order() {
    let (mut a, doc) = open();
    let all = list(&mut a, json!({ "doc": doc }));
    for (author, expected) in [("Alice", vec!["a", "c"]), ("Bob", vec!["b", "d"]), ("alice", vec!["a", "c"])] {
        let got = list(&mut a, json!({ "doc": doc, "author": author }));
        assert_eq!(ids(&got), expected, "{author}");
        let subset: Vec<&Value> = all["comments"].as_array().unwrap().iter().filter(|c| expected.contains(&c["id"].as_str().unwrap())).collect();
        assert_eq!(got["comments"].as_array().unwrap().iter().collect::<Vec<_>>(), subset, "same fields as the unfiltered list");
        assert_eq!((&got["count"], &got["total"]), (&json!(2), &json!(4)));
    }
    let nobody = list(&mut a, json!({ "doc": doc, "author": "Zed" }));
    assert_eq!((ids(&nobody).len(), &nobody["count"], &nobody["total"]), (0, &json!(0), &json!(4)));
}

#[test]
fn a_reply_stays_with_its_thread_and_its_author_does_not_pick_the_thread() {
    let (mut a, doc) = open();
    // Bob's reply is under Alice's comment: author is the comment's own author, as in the panel.
    let bob = list(&mut a, json!({ "doc": doc, "author": "Bob" }));
    assert_eq!(ids(&bob), ["b", "d"], "{bob}");
    let alice = list(&mut a, json!({ "doc": doc, "author": "Alice" }));
    assert_eq!(alice["comments"][0]["replies"][0]["author"], "Bob", "the thread keeps its reply: {alice}");
}

#[test]
fn type_status_and_color_filters() {
    let (mut a, doc) = open();
    let by = |a: &mut Automation, k: &str, v: &str| ids(&list(a, json!({ "doc": doc, k: v }))).into_iter().map(String::from).collect::<Vec<_>>();
    assert_eq!(by(&mut a, "type", "Square"), ["b", "d"]);
    assert_eq!(by(&mut a, "type", "text"), ["a", "c"]);
    assert_eq!(by(&mut a, "status", "Accepted"), ["b"]);
    assert_eq!(by(&mut a, "status", "rejected"), ["c"]);
    assert_eq!(by(&mut a, "status", "None"), ["a", "d"], "no status set counts as None, as in the panel");
    assert_eq!(by(&mut a, "color", "#0000FF"), ["b", "c"]);
    assert_eq!(by(&mut a, "color", "red"), ["a"], "a name is the colour comment_add gives it");
    assert_eq!(by(&mut a, "color", "#e32222"), ["a"]);
}

#[test]
fn combined_filters_are_an_intersection() {
    let (mut a, doc) = open();
    let got = |a: &mut Automation, args: Value| {
        let mut args = args;
        args["doc"] = json!(doc);
        ids(&list(a, args)).into_iter().map(String::from).collect::<Vec<_>>()
    };
    assert_eq!(got(&mut a, json!({ "author": "Alice", "color": "#0000ff" })), ["c"]);
    assert_eq!(got(&mut a, json!({ "author": "Bob", "type": "Square", "status": "Accepted" })), ["b"]);
    assert!(got(&mut a, json!({ "author": "Alice", "type": "Square" })).is_empty());
    assert_eq!(got(&mut a, json!({ "author": "Alice", "page": 2 })), ["c"], "page still applies");
}

#[test]
fn text_is_a_case_insensitive_substring_of_the_comment_or_a_reply() {
    let (mut a, doc) = open();
    let got = |a: &mut Automation, text: &str| ids(&list(a, json!({ "doc": doc, "text": text }))).into_iter().map(String::from).collect::<Vec<_>>();
    assert_eq!(got(&mut a, "TOTALS"), ["a"]);
    assert_eq!(got(&mut a, "typo in"), ["c"]);
    assert_eq!(got(&mut a, "zebra"), ["a"], "the text of a reply finds its thread");
    assert!(got(&mut a, "no such words").is_empty());
    let whole = list(&mut a, json!({ "doc": doc, "text": "zebra" }));
    assert_eq!(whole["comments"][0]["replies"].as_array().map(Vec::len), Some(1), "{whole}");
}

#[test]
fn sort_by_date_is_monotonic_with_undated_last() {
    let (mut a, doc) = open();
    let asc = list(&mut a, json!({ "doc": doc, "sort": "date" }));
    assert_eq!(ids(&asc), ["b", "c", "a", "d"], "{asc}");
    let desc = list(&mut a, json!({ "doc": doc, "sort": "date", "order": "desc" }));
    assert_eq!(ids(&desc), ["a", "c", "b", "d"], "undated stay last: {desc}");
    let dates: Vec<&str> = asc["comments"].as_array().unwrap().iter().filter_map(|c| c["modified"].as_str()).collect();
    assert!(dates.windows(2).all(|w| w[0] <= w[1]), "{dates:?}");
}

#[test]
fn sort_by_author_is_stable() {
    let (mut a, doc) = open();
    assert_eq!(ids(&list(&mut a, json!({ "doc": doc, "sort": "author" }))), ["a", "c", "b", "d"], "document order within an author");
    assert_eq!(ids(&list(&mut a, json!({ "doc": doc, "sort": "author", "order": "desc" }))), ["b", "d", "a", "c"]);
    assert_eq!(ids(&list(&mut a, json!({ "doc": doc, "sort": "page", "order": "desc" }))), ["d", "c", "b", "a"]);
    assert_eq!(ids(&list(&mut a, json!({ "doc": doc, "author": "Bob", "sort": "date" }))), ["b", "d"], "filter, then sort");
}

#[test]
fn date_sort_uses_offsets_seconds_and_partial_dates() {
    let pdf = std::str::from_utf8(FIXTURE)
        .unwrap()
        .replace("D:20260305090000Z", "D:20260101020002+02'00'")
        .replace("D:20260101090000Z", "D:20260101000005Z")
        .replace("D:20260201090000Z", "D:20260101")
        .replace("/NM (d)", "/M (D:20260101000001Z) /NM (d)");
    let (mut a, doc) = open_with("date-instants", pdf.as_bytes());
    assert_eq!(ids(&list(&mut a, json!({ "doc": doc, "sort": "date" }))), ["c", "d", "a", "b"]);
}

#[test]
fn reported_extension_types_can_be_used_as_filters() {
    let pdf = std::str::from_utf8(FIXTURE).unwrap().replace("/Subtype /Square", "/Subtype /Projection");
    let (mut a, doc) = open_with("projection", pdf.as_bytes());
    let all = list(&mut a, json!({ "doc": doc }));
    let kind = all["comments"][1]["type"].as_str().unwrap();
    assert_eq!(kind, "Projection");
    assert_eq!(ids(&list(&mut a, json!({ "doc": doc, "type": kind.to_ascii_lowercase() }))), ["b", "d"]);
}

#[test]
fn text_finds_a_review_status_on_an_ordinary_reply() {
    let pdf = std::str::from_utf8(FIXTURE)
        .unwrap()
        .replace("/NM (b-state) /T (Carol) /IRT 6 0 R", "/NM (b-state) /T (Carol) /Contents (Reply-status token) /IRT 9 0 R");
    let (mut a, doc) = open_with("reply-status-text", pdf.as_bytes());
    let got = list(&mut a, json!({ "doc": doc, "text": "REPLY-STATUS TOKEN" }));
    assert_eq!(ids(&got), ["a"]);
    assert_eq!(got["comments"][0]["replies"].as_array().map(Vec::len), Some(1));
}

#[test]
fn descending_page_sort_keeps_equal_top_edges_in_document_order() {
    let pdf = std::str::from_utf8(FIXTURE).unwrap().replace("[20 20 100 60]", "[20 20 100 160]");
    let (mut a, doc) = open_with("equal-top-edges", pdf.as_bytes());
    assert_eq!(ids(&list(&mut a, json!({ "doc": doc, "sort": "page", "order": "desc" }))), ["c", "d", "a", "b"]);
}

fn many_reviewers(count: usize) -> String {
    use std::fmt::Write as _;

    let mut refs = String::new();
    let mut objects = String::new();
    for i in 12..12 + count {
        write!(refs, " {i} 0 R").unwrap();
        writeln!(
            objects,
            "{i} 0 obj << /Type /Annot /Subtype /Text /Rect [60 60 80 80] /T (Reviewer {i:06}) /IRT 6 0 R /StateModel /Review /State /Rejected >> endobj"
        )
        .unwrap();
    }
    let replacement = 12 + count;
    // The later state sorts before the state it replaces because its top edge is higher.
    writeln!(
        objects,
        "{replacement} 0 obj << /Type /Annot /Subtype /Text /Rect [60 60 80 100] /T (Carol) /IRT 10 0 R /StateModel /Review /State /Rejected >> endobj"
    )
    .unwrap();
    std::str::from_utf8(FIXTURE)
        .unwrap()
        .replace("10 0 R] >> endobj", &format!("10 0 R{refs} {replacement} 0 R] >> endobj"))
        .replace("trailer", &format!("{objects}trailer"))
}

#[test]
fn status_filter_uses_each_reviewers_latest_state() {
    let pdf = many_reviewers(64);
    let (mut a, doc) = open_with("many-reviewers", pdf.as_bytes());
    let accepted = list(&mut a, json!({ "doc": doc, "status": "Accepted" }));
    assert!(ids(&accepted).is_empty(), "Carol's Accepted was superseded: {accepted}");

    let rejected = list(&mut a, json!({ "doc": doc, "status": "Rejected" }));
    assert_eq!(ids(&rejected), ["b", "c"]);
    let statuses = rejected["comments"][0]["statuses"].as_array().unwrap();
    let carol = statuses.iter().filter(|s| s["author"] == "Carol").collect::<Vec<_>>();
    assert_eq!(carol, [&json!({ "author": "Carol", "status": "Rejected" })]);
}

/// In page order (top edge first) u has no author and no date, p is "bob" on 1 Feb, q is "Alice" on
/// 1 Jan, r is "Carl" with no date: the comment with nothing to sort by is first, not already last.
const GAPS_FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [4 0 R 5 0 R 6 0 R 7 0 R] >> endobj
4 0 obj << /Type /Annot /Subtype /Text /Rect [20 160 40 180] /NM (u) /Contents (nobody, never) >> endobj
5 0 obj << /Type /Annot /Subtype /Text /Rect [20 120 40 140] /NM (p) /T (bob) /Contents (second) /M (D:20260201090000Z) >> endobj
6 0 obj << /Type /Annot /Subtype /Text /Rect [20 80 40 100] /NM (q) /T (Alice) /Contents (first) /M (D:20260101090000Z) >> endobj
7 0 obj << /Type /Annot /Subtype /Text /Rect [20 40 40 60] /NM (r) /T (Carl) /Contents (undated) >> endobj
trailer << /Root 1 0 R >>
%%EOF";

#[test]
fn a_comment_with_no_date_or_author_is_last_whichever_way_the_sort_runs() {
    let (mut a, doc) = open_with("gaps", GAPS_FIXTURE);
    assert_eq!(ids(&list(&mut a, json!({ "doc": doc }))), ["u", "p", "q", "r"], "u is first in page order");
    let got = |a: &mut Automation, sort: &str, order: &str| {
        ids(&list(a, json!({ "doc": doc, "sort": sort, "order": order }))).into_iter().map(String::from).collect::<Vec<_>>()
    };
    assert_eq!(got(&mut a, "date", "asc"), ["q", "p", "u", "r"], "undated keep page order");
    assert_eq!(got(&mut a, "date", "desc"), ["p", "q", "u", "r"]);
    assert_eq!(got(&mut a, "author", "asc"), ["q", "p", "r", "u"], "ignoring case");
    assert_eq!(got(&mut a, "author", "desc"), ["r", "p", "q", "u"]);

    let pdf = std::str::from_utf8(GAPS_FIXTURE).unwrap().replace("/NM (u) /Contents", "/NM (u) /T (   ) /Contents");
    let (mut a, doc) = open_with("blank-author", pdf.as_bytes());
    for (order, expected) in [("asc", ["q", "p", "r", "u"]), ("desc", ["r", "p", "q", "u"])] {
        let got = list(&mut a, json!({ "doc": doc, "sort": "author", "order": order }));
        assert_eq!(ids(&got), expected, "{order}");
    }
}

#[test]
fn status_filter_ignores_unrecognised_state_names() {
    let pdf = std::str::from_utf8(FIXTURE).unwrap().replace("/State /Accepted", "/State /accepted");
    let (mut a, doc) = open_with("unrecognised-state", pdf.as_bytes());

    let none = list(&mut a, json!({ "doc": doc, "status": "None" }));
    assert_eq!(ids(&none), ["a", "b", "d"]);
    let accepted = list(&mut a, json!({ "doc": doc, "status": "Accepted" }));
    assert!(ids(&accepted).is_empty(), "{accepted}");
    let rejected = list(&mut a, json!({ "doc": doc, "status": "Rejected" }));
    assert_eq!(ids(&rejected), ["c"]);
}

#[test]
fn unknown_values_name_the_allowed_ones() {
    let (mut a, doc) = open();
    for (key, value, allowed) in [
        ("sort", "colour", "page, date, author"),
        ("order", "up", "asc, desc"),
        ("type", "Blob", "Square"),
        ("status", "Done", "Accepted"),
        ("color", "dusk", "#RRGGBB"),
    ] {
        match call(&mut a, json!({ "doc": doc, key: value })) {
            Err(ToolError::InvalidArgs(m)) => assert!(m.contains(allowed), "{key}: {m}"),
            other => panic!("{key}={value} must be refused, got {other:?}"),
        }
    }
    for key in ["sort", "order", "type", "status", "color", "author", "text"] {
        assert!(matches!(call(&mut a, json!({ "doc": doc, key: 7 })), Err(ToolError::InvalidArgs(_))), "{key} must be a string");
    }
}
