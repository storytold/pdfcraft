//! Spell checking comment text through the tool table (#5025).

use pdfcraft_automation::{Automation, Content, ToolError};
use pdfcraft_engine::Session;
use serde_json::{Value, json};

fn call(a: &mut Automation, name: &str, args: Value) -> Result<Value, ToolError> {
    a.call(name, &args).map(|mut c| match c.remove(0) {
        Content::Json(value) => value,
        other => panic!("expected JSON: {other:?}"),
    })
}

fn open_with_comments(dir: &std::path::Path) -> (Automation, u64) {
    let session = Session::new();
    let bytes = session.create_blank(300.0, 400.0, 2).unwrap();
    std::fs::write(dir.join("a.pdf"), &*bytes).unwrap();
    let mut a = Automation::new().with_root(dir).unwrap().with_clock(|| 1_700_000_000);
    let doc = call(&mut a, "doc_open", json!({"path": "a.pdf"})).unwrap()["doc"].as_u64().unwrap();
    for (page, text) in [(1, "Please chek this"), (2, "the cat sat, Zorblax")] {
        call(&mut a, "comment_add", json!({"doc": doc, "page": page, "type": "note", "at": [20, 20], "contents": text, "author": "Ada"})).unwrap();
    }
    (a, doc)
}

#[test]
fn comments_are_checked_against_a_word_list_and_the_users_words() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(dir.join("words.txt"), "# list\nplease\ncheck\nthis\nthe\ncat\nsat\n").unwrap();
    let (mut a, doc) = open_with_comments(dir);
    let undo_before = call(&mut a, "doc_info", json!({"doc": doc})).unwrap()["undo"].clone();

    let r = call(&mut a, "spell_check_comments", json!({"doc": doc, "dictionary": "words.txt"})).unwrap();
    assert_eq!((r["checked"].as_u64(), r["count"].as_u64()), (Some(2), Some(2)));
    assert_eq!(r["complete"], true);
    let first = &r["misspellings"][0];
    assert_eq!(
        (first["page"].as_u64(), first["word"].as_str(), first["start"].as_u64(), first["end"].as_u64()),
        (Some(1), Some("chek"), Some(7), Some(11))
    );
    assert_eq!(first["suggestions"], json!(["check"]));
    assert_eq!(r["misspellings"][1]["word"], "Zorblax");

    let r = call(&mut a, "spell_check_comments", json!({"doc": doc, "dictionary": "words.txt", "words": ["Zorblax"], "page": 2})).unwrap();
    assert_eq!(r["count"], 0);
    assert_eq!(r["complete"], true);
    assert_eq!(call(&mut a, "doc_info", json!({"doc": doc})).unwrap()["undo"], undo_before);
}

#[test]
fn review_states_are_not_checked_as_comments() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(dir.join("words.txt"), "please\ncheck\nthis\nthe\ncat\nsat\n").unwrap();
    let (mut a, doc) = open_with_comments(dir);
    call(&mut a, "comment_reply", json!({"doc": doc, "page": 1, "index": 1, "text": "Zorblax", "author": "Ada"})).unwrap();
    call(&mut a, "comment_set_status", json!({"doc": doc, "page": 1, "index": 1, "status": "accepted", "author": "Ada"})).unwrap();
    let r = call(&mut a, "spell_check_comments", json!({"doc": doc, "dictionary": "words.txt", "page": 1})).unwrap();
    let words: Vec<&str> = r["misspellings"].as_array().unwrap().iter().filter_map(|m| m["word"].as_str()).collect();
    assert_eq!(words, ["chek", "Zorblax"], "the comment and its reply, not the status reply: {r}");
}

#[test]
fn a_missing_empty_or_binary_dictionary_is_refused_in_words() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(dir.join("empty.txt"), "# nothing\n").unwrap();
    std::fs::write(dir.join("binary.bin"), [0xff, 0xfe, 0x00]).unwrap();
    let (mut a, doc) = open_with_comments(dir);
    for file in ["nope.txt", "empty.txt", "binary.bin"] {
        let e = call(&mut a, "spell_check_comments", json!({"doc": doc, "dictionary": file})).unwrap_err();
        assert!(matches!(e, ToolError::Failed(_)), "{file}: {e}");
    }
}

#[test]
fn an_out_of_range_page_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(dir.join("words.txt"), "please\ncheck\nthis\n").unwrap();
    let (mut a, doc) = open_with_comments(dir);
    for page in [0, 3, -1] {
        let e = call(&mut a, "spell_check_comments", json!({"doc": doc, "dictionary": "words.txt", "page": page})).unwrap_err();
        assert!(matches!(e, ToolError::InvalidArgs(_)), "page {page}: {e}");
    }
    // The page is refused before the word list is looked for.
    let e = call(&mut a, "spell_check_comments", json!({"doc": doc, "dictionary": "nope.txt", "page": 3})).unwrap_err();
    assert!(matches!(e, ToolError::InvalidArgs(_)), "{e}");
}

// Contributor-original PDF: a Square with text and a Circle grouped with it that keeps its own
// misspelled contents. Spell check must use the primary's text only, as comment_list does.
const GROUP_FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [5 0 R 6 0 R] >> endobj
5 0 obj << /Type /Annot /Subtype /Square /Rect [20 20 100 80] /NM (sq-primary) /T (Alice) /Contents (Please chek this) /C [1 0 0] >> endobj
6 0 obj << /Type /Annot /Subtype /Circle /Rect [180 120 260 180] /NM (circ-sub) /T (Bob) /Contents (Subordnate typo) /C [0 0 1] /IRT 5 0 R /RT /Group /M (D:20260101000000) /CreationDate (D:20260101000000) /Subj (Oval) >> endobj
trailer << /Root 1 0 R >>
%%EOF";

#[test]
fn grouped_subordinates_are_not_checked_as_their_own_comments() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(dir.join("group.pdf"), GROUP_FIXTURE).unwrap();
    std::fs::write(dir.join("words.txt"), "please\ncheck\nthis\n").unwrap();
    let mut a = Automation::new().with_root(dir).unwrap().with_clock(|| 1_700_000_000);
    let doc = call(&mut a, "doc_open", json!({"path": "group.pdf"})).unwrap()["doc"].as_u64().unwrap();
    let list = call(&mut a, "comment_list", json!({"doc": doc})).unwrap();
    assert_eq!(list["count"], 1, "one listed comment, the primary: {list}");

    let r = call(&mut a, "spell_check_comments", json!({"doc": doc, "dictionary": "words.txt"})).unwrap();
    assert_eq!(r["checked"], 1, "{r}");
    assert_eq!(r["count"], 1, "{r}");
    assert_eq!(r["misspellings"][0]["word"], "chek");
    assert_eq!(r["misspellings"][0]["id"], "sq-primary");
    assert!(r["misspellings"].as_array().unwrap().iter().all(|m| m["word"] != "Subordnate" && m["word"] != "typo"), "{r}");
}

#[test]
fn only_returned_words_draw_on_the_suggestion_budget() {
    // A word list with a 20000-letter alphabet makes each two-letter word cost about 100000
    // candidate spellings; thirty of them overrun the call's budget, five do not.
    let letters: Vec<char> = (0..20_000).filter_map(|k| char::from_u32(0x4e00 + k)).collect();
    let list: String = letters.chunks(2).map(|pair| format!("{}\n", pair.iter().collect::<String>())).collect();
    let typos: Vec<String> = letters.chunks(2).take(30).map(|pair| format!("{0}{0}", pair[0])).collect();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(dir.join("words.txt"), list).unwrap();
    let (mut a, doc) = open_with_comments(dir);
    call(&mut a, "comment_add", json!({"doc": doc, "page": 1, "type": "note", "at": [60, 60], "contents": typos.join(" "), "author": "Ada"}))
        .unwrap();

    // The page's other comment is Latin text, which this word list can suggest nothing for.
    let typo_suggestions = |r: &Value| -> Vec<usize> {
        let found = r["misspellings"].as_array().unwrap();
        let typo = |m: &&Value| m["word"].as_str().is_some_and(|w| typos.iter().any(|t| t == w));
        found.iter().filter(typo).map(|m| m["suggestions"].as_array().map_or(0, Vec::len)).collect()
    };
    let all = call(&mut a, "spell_check_comments", json!({"doc": doc, "dictionary": "words.txt", "page": 1})).unwrap();
    assert_eq!(all["suggestions_complete"], false);
    let all_typos = typo_suggestions(&all);
    assert_eq!(all_typos.len(), typos.len());
    assert!(all_typos.contains(&0));

    let few = call(&mut a, "spell_check_comments", json!({"doc": doc, "dictionary": "words.txt", "page": 1, "limit": 5})).unwrap();
    assert_eq!(few["suggestions_complete"], true);
    assert_eq!(few["count"], all["count"]);
    let few_typos = typo_suggestions(&few);
    assert!(!few_typos.is_empty() && few_typos.len() < typos.len());
    assert!(!few_typos.contains(&0));
}

// Contributor-original PDF: a comment on page 1 with a reply stored on page 2, and a reply to a
// review state that answers no comment (the state has no `/IRT`), which comment_list shows nowhere.
const THREAD_FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [5 0 R 6 0 R 7 0 R] >> endobj
4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [8 0 R] >> endobj
5 0 obj << /Type /Annot /Subtype /Text /Rect [20 20 40 40] /NM (root) /T (Alice) /Contents (Please check this) >> endobj
6 0 obj << /Type /Annot /Subtype /Text /Rect [60 20 80 40] /NM (state) /T (Bob) /Contents (Accepted) /State (Accepted) /StateModel (Review) >> endobj
7 0 obj << /Type /Annot /Subtype /Text /Rect [100 20 120 40] /NM (stray) /T (Bob) /Contents (Strayy) /IRT 6 0 R >> endobj
8 0 obj << /Type /Annot /Subtype /Text /Rect [20 20 40 40] /NM (far) /T (Bob) /Contents (Farr reply) /IRT 5 0 R >> endobj
trailer << /Root 1 0 R >>
%%EOF";

#[test]
fn replies_are_checked_where_comment_list_shows_them() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(dir.join("threads.pdf"), THREAD_FIXTURE).unwrap();
    std::fs::write(dir.join("words.txt"), "please\ncheck\nthis\nreply\n").unwrap();
    let mut a = Automation::new().with_root(dir).unwrap().with_clock(|| 1_700_000_000);
    let doc = call(&mut a, "doc_open", json!({"path": "threads.pdf"})).unwrap()["doc"].as_u64().unwrap();
    let listed = call(&mut a, "comment_list", json!({"doc": doc})).unwrap();
    let ids: Vec<&str> = listed["comments"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|c| std::iter::once(c).chain(c["replies"].as_array().into_iter().flatten()))
        .filter_map(|c| c["id"].as_str())
        .collect();
    assert_eq!(ids, ["root", "far"], "{listed}");

    let mut words = |page: Option<u64>| -> Vec<String> {
        let mut args = json!({"doc": doc, "dictionary": "words.txt"});
        if let Some(page) = page {
            args["page"] = json!(page);
        }
        let r = call(&mut a, "spell_check_comments", args).unwrap();
        r["misspellings"].as_array().unwrap().iter().map(|m| format!("{}:{}", m["id"].as_str().unwrap(), m["word"].as_str().unwrap())).collect()
    };
    assert_eq!(words(None), ["far:Farr"]);
    assert_eq!(words(Some(1)), ["far:Farr"], "the reply goes with its comment's page");
    assert!(words(Some(2)).is_empty());
}
