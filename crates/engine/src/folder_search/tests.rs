use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use pdfcraft_render::Retiring;
use pdfcraft_testkit::Pdf;

use super::{
    Event, FileMatches, MAX_DEPTH, MAX_ENTRIES, MAX_FILE_BYTES, MAX_LEFT_RUNNING, MAX_QUERY_CHARS, Options, Skip, Skipped, Stop, Summary, search,
};

fn raw_pdf(contents: &[String]) -> Vec<u8> {
    let kids: Vec<String> = (0..contents.len()).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj(format!("<< /Type /Pages /Kids [{}] /Count {} /MediaBox [0 0 400 300] >>", kids.join(" "), contents.len()))
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    for (i, content) in contents.iter().enumerate() {
        pdf = pdf
            .obj(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * i))
            .stream("", content);
    }
    pdf.build()
}

fn pdf(pages: &[&str]) -> Vec<u8> {
    raw_pdf(&pages.iter().map(|text| format!("BT /F1 12 Tf 20 150 Td ({text}) Tj ET")).collect::<Vec<_>>())
}

/// An XFA form the inspector classes static (#3180): no AcroForm fields, but a configuration that
/// forbids dynamic rendering, so the PDF page — carrying `text` — is the form, not a placeholder.
fn static_xfa_pdf(text: &str) -> Vec<u8> {
    let config = r#"<config xmlns="http://www.xfa.org/schema/xci/3.0/"><acrobat><acrobat7><dynamicRender>forbidden</dynamicRender></acrobat7></acrobat></config>"#;
    Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [] /XFA [(config) 6 0 R (template) 7 0 R] >> >>")
        .obj("<< /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 400 300] >>")
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 3 0 R >> >> >>")
        .stream("", format!("BT /F1 12 Tf 20 150 Td ({text}) Tj ET"))
        .stream("", config)
        .stream("", "<template/>")
        .build()
}

/// An encrypted search fixture, using the same permissions and algorithm as the engine tests.
fn protected(user: &str, owner: &str, permissions: i32) -> Arc<Vec<u8>> {
    let mut doc = pdfcraft_cos::Document::open(Arc::new(pdf(&["Page 1", "Page 2"]))).unwrap();
    doc.set_encryption_legacy(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: user,
        owner_password: owner,
        permissions,
        encrypt_metadata: true,
        seed: [7; 32],
    })
    .unwrap();
    Arc::new(pdfcraft_cos::write_full(&doc, &Default::default()).unwrap())
}

/// Long enough for a first page on a busy machine, and far short of `slow_pdf`'s second.
const PAGE_LIMIT: Duration = Duration::from_millis(300);

/// A second page that takes about 1.4 s to read, far longer than `PAGE_LIMIT`.
fn slow_pdf(before: &str) -> Vec<u8> {
    let mut content = format!("BT /F1 12 Tf 20 150 Td ({before}) Tj\n");
    content.push_str(&"(x) Tj\n".repeat(4_000_000));
    content.push_str("ET");
    raw_pdf(&[format!("BT /F1 12 Tf 20 150 Td ({before}) Tj ET"), content])
}

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("pdfcraft-folder-search-{}-{n}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug)]
struct Run {
    summary: Summary,
    files: Vec<FileMatches>,
    skipped: Vec<Skipped>,
    reading: Vec<PathBuf>,
}

fn run(options: &Options) -> Run {
    let cancel = AtomicBool::new(false);
    let mut out = Run { summary: Summary::default(), files: Vec::new(), skipped: Vec::new(), reading: Vec::new() };
    out.summary = search(options, &cancel, |event| match event {
        Event::Found(_) => {}
        Event::Reading { path, .. } => out.reading.push(path),
        Event::Matches(file) => out.files.push(file),
        Event::Skipped(skipped) => out.skipped.push(skipped),
    })
    .unwrap();
    out
}

fn reasons<'a>(run: &'a Run, path: &Path) -> Vec<&'a Skip> {
    run.skipped.iter().filter(|s| s.path == path).map(|s| &s.reason).collect()
}

fn none_left() -> Mutex<Vec<Retiring>> {
    Mutex::new(Vec::new())
}

fn kept(left: &Mutex<Vec<Retiring>>) -> usize {
    left.lock().unwrap().len()
}

/// A thread that runs until the returned sender is dropped.
fn hold_a_thread(left: &Mutex<Vec<Retiring>>) -> mpsc::Sender<()> {
    let (release, wait) = mpsc::channel::<()>();
    let thread = std::thread::spawn(move || {
        let _ = wait.recv();
    });
    super::let_go(left, thread.into());
    release
}

#[test]
fn matches_come_by_file_and_page_with_the_text_around_them() {
    let folder = Folder::new();
    let a = folder.write("a.pdf", &pdf(&["nothing here", "the quick brown fox"]));
    let b = folder.write("sub/b.pdf", &pdf(&["a quick look"]));
    folder.write("c.pdf", &pdf(&["no match"]));
    let found = run(&Options::new(&folder.0, "quick"));
    assert_eq!(found.summary.found, 3);
    assert_eq!(found.summary.searched, 3);
    assert_eq!(found.summary.files_with_matches, 2);
    assert_eq!(found.summary.matches, 2);
    assert_eq!(found.summary.stopped, None);
    assert_eq!(found.files[0].path, a);
    assert_eq!(found.files[0].matches[0].page, 1, "the second page, counted from 0");
    assert_eq!(found.files[0].matches[0].before, "the");
    assert_eq!(found.files[0].matches[0].text, "quick");
    assert_eq!(found.files[0].matches[0].after, "brown fox");
    assert_eq!(found.files[1].path, b);
}

#[test]
fn repeated_matches_keep_distinct_glyph_offsets() {
    let folder = Folder::new();
    folder.write("a.pdf", &pdf(&["needle needle"]));
    let found = run(&Options::new(&folder.0, "needle"));
    let matches = &found.files[0].matches;
    assert_eq!(matches.len(), 2);
    assert_eq!(matches[0].page, matches[1].page);
    assert!(matches[1].start > matches[0].start);
    assert_eq!(matches[0].text, matches[1].text);
}

#[test]
fn a_query_is_trimmed_and_its_options_apply() {
    let folder = Folder::new();
    folder.write("a.pdf", &pdf(&["Cat Cat category"]));
    assert_eq!(run(&Options::new(&folder.0, "  cat ")).summary.matches, 3, "any case, any part of a word");
    let mut case = Options::new(&folder.0, "cat");
    case.case_sensitive = true;
    assert_eq!(run(&case).summary.matches, 1);
    let mut words = Options::new(&folder.0, "cat");
    words.whole_words = true;
    assert_eq!(run(&words).summary.matches, 2);
}

#[test]
fn subfolders_can_be_left_out() {
    let folder = Folder::new();
    folder.write("a.pdf", &pdf(&["needle"]));
    folder.write("sub/b.pdf", &pdf(&["needle"]));
    let mut options = Options::new(&folder.0, "needle");
    assert_eq!(run(&options).summary.found, 2);
    options.subfolders = false;
    assert_eq!(run(&options).summary.found, 1);
}

#[test]
fn only_pdfs_are_read_whatever_the_case_of_their_extension() {
    let folder = Folder::new();
    let upper = folder.write("A.PDF", &pdf(&["needle"]));
    folder.write("notes.txt", b"needle");
    folder.write("pdf", &pdf(&["needle"]));
    let found = run(&Options::new(&folder.0, "needle"));
    assert_eq!(found.reading, [upper]);
    assert!(found.skipped.is_empty(), "other files are not worth a mention: {:?}", found.skipped);
}

#[cfg(unix)]
#[test]
fn links_are_named_and_never_followed() {
    let outside = Folder::new();
    let secret = outside.write("secret.pdf", &pdf(&["needle"]));
    let folder = Folder::new();
    folder.write("a.pdf", &pdf(&["needle"]));
    let to_file = folder.0.join("link.pdf");
    std::os::unix::fs::symlink(&secret, &to_file).unwrap();
    let to_folder = folder.0.join("outside");
    std::os::unix::fs::symlink(&outside.0, &to_folder).unwrap();
    let to_itself = folder.0.join("loop");
    std::os::unix::fs::symlink(&folder.0, &to_itself).unwrap();
    let found = run(&Options::new(&folder.0, "needle"));
    assert_eq!(found.summary.found, 1, "only the real file");
    assert_eq!(found.summary.matches, 1);
    for link in [&to_file, &to_folder, &to_itself] {
        assert_eq!(reasons(&found, link), [&Skip::LinkOrSpecialFile], "{}", link.display());
    }
}

#[cfg(unix)]
#[test]
fn a_folder_that_is_a_link_is_refused() {
    let folder = Folder::new();
    let link = folder.0.join("link");
    let real = folder.0.join("real");
    fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let error = search(&Options::new(&link, "x"), &AtomicBool::new(false), |_| {}).unwrap_err();
    assert!(error.contains("is a link"), "a link folder is named as a link, not just \"not a folder\": {error}");
}

#[cfg(windows)]
#[test]
fn windows_junctions_are_skipped_without_following_their_targets() {
    let outside = Folder::new();
    outside.write("secret.pdf", &pdf(&["needle"]));
    let folder = Folder::new();
    folder.write("inside.pdf", &pdf(&["needle"]));
    let junction = folder.0.join("junction");

    // Creating a directory junction does not require developer mode on Windows.
    let status = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&junction).arg(&outside.0).status().unwrap();
    assert!(status.success(), "the Windows junction fixture could not be created");
    let found = run(&Options::new(&folder.0, "needle"));
    assert_eq!(found.summary.matches, 1, "a junction must not be traversed");
    assert_eq!(reasons(&found, &junction), [&Skip::LinkOrSpecialFile]);
    fs::remove_dir(&junction).unwrap();
}

#[test]
fn a_whole_search_deadline_expires_before_folder_listing() {
    let folder = Folder::new();
    folder.write("a.pdf", &pdf(&["needle"]));
    let mut options = Options::new(&folder.0, "needle");
    options.search_limit = Duration::ZERO;
    let found = run(&options);
    assert_eq!(found.summary.stopped, Some(Stop::TimeLimit));
    assert_eq!(found.summary.found, 0);
    assert!(found.reading.is_empty(), "the search does not start reading PDFs after expiry");
}

#[test]
fn the_directory_worker_respects_an_expired_deadline() {
    let folder = Folder::new();
    let left = none_left();
    let result = super::list_folder(&folder.0, true, &AtomicBool::new(false), Some(std::time::Instant::now()), &left).unwrap();
    assert!(matches!(result, Err(Stop::TimeLimit)));
    assert_eq!(kept(&left), 0, "a deadline before listing does not spawn a worker");
}

#[test]
fn a_blocked_initial_root_lookup_can_be_cancelled() {
    let folder = Folder::new();
    let left = none_left();
    let cancelled = Arc::new(AtomicBool::new(false));
    let request_cancel = cancelled.clone();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let controller = std::thread::spawn(move || {
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        request_cancel.store(true, Ordering::Relaxed);
    });

    // The injected provider blocks before it can return any metadata. Cancelling must release
    // the caller without waiting for the provider or a network filesystem.
    let result = super::list_folder_with(&folder.0, true, &cancelled, None, &left, move |path| {
        entered_tx.send(()).unwrap();
        let _ = release_rx.recv();
        path.symlink_metadata()
    })
    .unwrap();
    assert!(matches!(result, Err(Stop::Cancelled)));
    assert_eq!(super::running(&left), 1, "the blocked metadata worker remains accounted for");
    drop(release_tx);
    controller.join().unwrap();
}

#[test]
fn a_blocked_initial_root_lookup_obeys_the_search_deadline() {
    let folder = Folder::new();
    let left = none_left();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let deadline = std::time::Instant::now().checked_add(Duration::from_millis(500));

    let result = super::list_folder_with(&folder.0, true, &AtomicBool::new(false), deadline, &left, move |path| {
        entered_tx.send(()).unwrap();
        let _ = release_rx.recv();
        path.symlink_metadata()
    })
    .unwrap();
    assert!(matches!(result, Err(Stop::TimeLimit)));
    assert!(entered_rx.try_recv().is_ok(), "expiry must occur during the root metadata call");
    assert_eq!(super::running(&left), 1, "the root lookup remains tracked after its deadline");
    drop(release_tx);
}

#[test]
fn the_listing_stops_collecting_as_soon_as_it_is_cancelled() {
    let folder = Folder::new();
    for i in 0..50 {
        folder.write(&format!("{i}.pdf"), &pdf(&["x"]));
    }
    let mut walk = super::Walk::default();
    walk.folder(&folder.0, true, 0, &AtomicBool::new(true));
    assert_eq!(walk.seen, 0, "collection stops before the first entry once cancelled, not after the whole folder is listed");
    assert!(walk.pdfs.is_empty());
}

#[test]
fn a_dynamic_xfa_form_is_skipped_and_the_rest_is_still_searched() {
    // Its visible text is laid out from the XFA template only when opened; the raw pages hold
    // placeholder text the user never sees, so the form is skipped rather than returned.
    let folder = Folder::new();
    let xfa = folder.write("a-form.pdf", &pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::fields_template("")));
    folder.write("b.pdf", &pdf(&["needle"]));
    let found = run(&Options::new(&folder.0, "needle"));
    assert_eq!(reasons(&found, &xfa), [&Skip::DynamicXfa], "a dynamic XFA form is skipped, not read as placeholder text: {:?}", found.skipped);
    assert_eq!(found.summary.matches, 1, "a normal PDF in the same search still returns its match");
}

#[test]
fn a_config_static_xfa_form_without_fields_stays_searchable() {
    // No AcroForm fields, but the XFA configuration forbids dynamic rendering, so the inspector
    // classes it static and its visible pages are the form: folder search must still read it,
    // not skip it as dynamic XFA.
    let folder = Folder::new();
    folder.write("a-static.pdf", &static_xfa_pdf("needle"));
    let found = run(&Options::new(&folder.0, "needle"));
    assert!(found.skipped.is_empty(), "a config-static XFA form is not skipped: {:?}", found.skipped);
    assert_eq!(found.summary.matches, 1, "its visible text stays searchable");
}

#[test]
fn the_whole_file_time_limit_expires_while_waiting_for_a_slow_page() {
    // One page slow (about 4 s) but under the page watchdog; a nonzero whole-file budget runs out
    // while waiting for it, not between pages. The matches found so far are kept.
    let long = raw_pdf(&[format!("BT /F1 12 Tf 20 150 Td ({}) Tj ET", "x".repeat(16_000_000))]);
    let left = none_left();
    let mut options = Options::new("unused", "needle");
    options.page_limit = Duration::from_secs(60);
    options.file_limit = Duration::from_millis(50);
    let read = super::read_pages(Arc::new(long), 1, &options, 10, &AtomicBool::new(false), &left, None);
    assert_eq!(read.skip, Some(Skip::TooSlow));
}

#[test]
fn the_whole_search_deadline_expires_while_waiting_for_a_page() {
    // A small first page is found, then a deliberately slow second page outlasts the overall
    // deadline. The per-page and per-file limits are long enough not to cause this outcome.
    let bytes = Arc::new(slow_pdf("needle"));
    let left = none_left();
    let mut options = Options::new("unused", "needle");
    options.page_limit = Duration::from_secs(60);
    options.file_limit = Duration::from_secs(60);
    let search_deadline = std::time::Instant::now().checked_add(Duration::from_millis(700));
    let read = super::read_pages(bytes, 2, &options, 10, &AtomicBool::new(false), &left, search_deadline);
    assert_eq!(read.skip, Some(Skip::TooSlow), "the overall deadline must interrupt a slow page");
    assert!(!read.matches.is_empty(), "matches found before the deadline must be retained");
}

#[test]
fn a_damaged_file_is_named_and_the_rest_are_still_searched() {
    let folder = Folder::new();
    let bad = folder.write("a-bad.pdf", b"this is not a PDF");
    folder.write("b.pdf", &pdf(&["needle"]));
    let found = run(&Options::new(&folder.0, "needle"));
    assert!(matches!(reasons(&found, &bad)[..], [Skip::Damaged(_)]), "{:?}", found.skipped);
    assert_eq!(found.summary.matches, 1);
    assert_eq!(found.summary.searched, 1, "the damaged file does not count as searched");
    assert_eq!(found.summary.found, 2);
}

#[test]
fn encrypted_files_are_named_and_never_searched() {
    let folder = Folder::new();
    let needs_a_password = folder.write("a.pdf", &protected("user", "owner", -4));
    // Opens with no password, and copying its text is not allowed.
    let no_copying = folder.write("b.pdf", &protected("", "owner", -20));
    let found = run(&Options::new(&folder.0, "Page"));
    assert_eq!(reasons(&found, &needs_a_password), [&Skip::Secured]);
    assert_eq!(reasons(&found, &no_copying), [&Skip::Secured]);
    assert!(found.files.is_empty(), "no text of theirs comes back: {:?}", found.files);
    assert_eq!(found.summary.searched, 0);
}

#[test]
fn a_file_past_the_size_limit_is_named_and_not_read() {
    let folder = Folder::new();
    let big = folder.write("big.pdf", b"");
    fs::File::options().write(true).open(&big).unwrap().set_len(MAX_FILE_BYTES + 1).unwrap();
    let at_the_limit = folder.write("edge.pdf", b"");
    fs::File::options().write(true).open(&at_the_limit).unwrap().set_len(MAX_FILE_BYTES).unwrap();
    let found = run(&Options::new(&folder.0, "needle"));
    assert_eq!(reasons(&found, &big), [&Skip::TooLarge]);
    assert!(matches!(reasons(&found, &at_the_limit)[..], [Skip::Damaged(_)]), "read, since it is not past the limit: {:?}", found.skipped);
}

#[test]
fn the_search_stops_at_the_match_limit_on_the_exact_count() {
    let folder = Folder::new();
    folder.write("a.pdf", &pdf(&["needle needle", "needle"]));
    let late = folder.write("b.pdf", &pdf(&["needle"]));
    let mut options = Options::new(&folder.0, "needle");
    options.limit = 2;
    let found = run(&options);
    assert_eq!(found.summary.matches, 2);
    assert_eq!(found.files[0].matches.len(), 2);
    assert_eq!(found.summary.stopped, Some(Stop::MatchLimit));
    assert!(!found.reading.contains(&late), "and goes no further");
    assert_eq!(found.summary.searched, 0, "a page of a.pdf was left unread");
    options.limit = 3;
    let first_file = run(&options);
    assert_eq!(first_file.summary.searched, 1, "a.pdf was read to its end");
    assert_eq!(first_file.summary.stopped, Some(Stop::MatchLimit), "and b.pdf was not read");
    assert!(!first_file.reading.contains(&late));
    options.limit = 4;
    let all = run(&options);
    assert_eq!(all.summary.matches, 4);
    assert_eq!(all.summary.searched, 2);
    assert_eq!(all.summary.stopped, None, "exactly the limit, and nothing left out");
}

#[test]
fn the_limit_says_so_when_it_cuts_a_page_short() {
    let folder = Folder::new();
    folder.write("a.pdf", &pdf(&["needle needle"]));
    let mut options = Options::new(&folder.0, "needle");
    options.limit = 1;
    let found = run(&options);
    assert_eq!(found.summary.matches, 1);
    assert_eq!(found.summary.stopped, Some(Stop::MatchLimit), "the last page held one more");
    assert_eq!(found.summary.searched, 0);
}

#[test]
fn the_limit_ends_a_file_at_the_page_that_filled_it() {
    let folder = Folder::new();
    folder.write("a.pdf", &pdf(&["needle", "nothing else"]));
    let mut options = Options::new(&folder.0, "needle");
    options.limit = 1;
    let found = run(&options);
    assert_eq!(found.summary.matches, 1);
    assert_eq!(found.summary.stopped, Some(Stop::MatchLimit), "the second page was never read");
    assert_eq!(found.summary.searched, 0);
}

#[test]
fn a_file_the_limit_ended_says_so() {
    let options = Options::new("unused", "needle");
    let bytes = Arc::new(pdf(&["needle needle"]));
    let left = none_left();
    let read = super::read_pages(bytes, 1, &options, 1, &AtomicBool::new(false), &left, None);
    assert!(read.at_limit);
    assert_eq!(read.matches.len(), 1);
    assert_eq!(kept(&left), 1, "its worker may be on a page nobody will read");
}

#[test]
fn cancelling_while_a_file_opens_or_its_pages_are_read_ends_at_once() {
    let folder = Folder::new();
    let bytes = pdf(&["needle"]);
    let file = folder.write("a.pdf", &bytes);
    let cancelled = AtomicBool::new(true);
    let left = none_left();
    assert!(matches!(super::open(&file, Duration::from_secs(60), &cancelled, &left), super::Opened::Cancelled));
    assert_eq!(kept(&left), 1, "the thread that was opening it");
    let read = super::read_pages(Arc::new(bytes), 1, &Options::new("unused", "needle"), 10, &cancelled, &left, None);
    assert!(read.cancelled);
    assert!(read.matches.is_empty());
    assert_eq!(kept(&left), 2, "and the worker on its page");
}

#[test]
fn matches_in_later_pages_of_a_long_file_are_found() {
    let folder = Folder::new();
    let mut pages = vec!["filler"; 40];
    pages[39] = "needle";
    folder.write("a.pdf", &pdf(&pages));
    let found = run(&Options::new(&folder.0, "needle"));
    assert_eq!(found.files[0].matches[0].page, 39);
}

#[test]
fn cancelling_ends_the_search_at_the_next_step() {
    let folder = Folder::new();
    folder.write("a.pdf", &pdf(&["needle"]));
    folder.write("b.pdf", &pdf(&["needle"]));
    let cancel = AtomicBool::new(false);
    let mut read = 0;
    let summary = search(&Options::new(&folder.0, "needle"), &cancel, |event| {
        if matches!(event, Event::Reading { .. }) {
            read += 1;
            cancel.store(true, Ordering::Relaxed);
        }
    })
    .unwrap();
    assert_eq!(read, 1, "the second file is never started");
    assert_eq!(summary.stopped, Some(Stop::Cancelled));
    assert_eq!(summary.searched, 0, "the file it was reading isn't counted as read");
}

#[test]
fn cancelling_between_two_files_starts_no_other() {
    let folder = Folder::new();
    folder.write("a.pdf", &pdf(&["needle"]));
    folder.write("b.pdf", &pdf(&["needle"]));
    let cancel = AtomicBool::new(false);
    let mut read = 0;
    let summary = search(&Options::new(&folder.0, "needle"), &cancel, |event| match event {
        Event::Reading { .. } => read += 1,
        Event::Matches(_) => cancel.store(true, Ordering::Relaxed),
        _ => {}
    })
    .unwrap();
    assert_eq!(read, 1);
    assert_eq!(summary.searched, 1, "the first was read to its end");
    assert_eq!(summary.stopped, Some(Stop::Cancelled));
}

#[test]
fn cancelling_before_the_first_file_reads_nothing() {
    let folder = Folder::new();
    folder.write("a.pdf", &pdf(&["needle"]));
    let mut read = 0;
    let summary =
        search(&Options::new(&folder.0, "needle"), &AtomicBool::new(true), |event| read += usize::from(matches!(event, Event::Reading { .. })))
            .unwrap();
    assert_eq!(read, 0);
    assert_eq!(summary.stopped, Some(Stop::Cancelled));
}

#[test]
fn cancelling_during_the_listing_says_so_with_no_pdf_found_yet() {
    let folder = Folder::new();
    folder.write("a.pdf", &pdf(&["needle"]));
    let summary = search(&Options::new(&folder.0, "needle"), &AtomicBool::new(true), |_| {}).unwrap();
    assert_eq!(summary.found, 0, "the listing stopped too");
    assert_eq!(summary.stopped, Some(Stop::Cancelled));
}

#[test]
fn what_it_was_asked_to_search_is_checked_first() {
    let folder = Folder::new();
    let file = folder.write("a.pdf", &pdf(&["needle"]));
    let refused = |options: Options| search(&options, &AtomicBool::new(false), |_| {}).unwrap_err();
    assert!(refused(Options::new(&folder.0, "   ")).contains("empty"));
    assert!(refused(Options::new(&folder.0, "x".repeat(MAX_QUERY_CHARS + 1))).contains("longer"));
    assert!(refused(Options::new(&file, "needle")).contains("not a folder"));
    assert!(!refused(Options::new(folder.0.join("gone"), "needle")).is_empty());
    assert_eq!(run(&Options::new(&folder.0, "x".repeat(MAX_QUERY_CHARS))).summary.matches, 0, "the longest query taken");
}

#[test]
fn a_page_that_runs_out_of_time_ends_its_file_and_keeps_what_was_found() {
    let folder = Folder::new();
    let slow = folder.write("a.pdf", &slow_pdf("needle"));
    let next = folder.write("b.pdf", &pdf(&["needle"]));
    let mut options = Options::new(&folder.0, "needle");
    options.page_limit = PAGE_LIMIT;
    let found = run(&options);
    assert_eq!(reasons(&found, &slow), [&Skip::TooSlow]);
    assert_eq!(found.files[0].path, slow, "its first page was read in time");
    assert!(found.reading.contains(&next), "one slow file doesn't end the search");
    assert_eq!(found.summary.stopped, None);
}

#[test]
fn a_file_that_opens_in_time_lets_no_thread_go() {
    let folder = Folder::new();
    let file = folder.write("a.pdf", &pdf(&["needle"]));
    let left = none_left();
    assert!(matches!(super::open(&file, Duration::from_secs(60), &AtomicBool::new(false), &left), super::Opened::File(_, 1)));
    assert_eq!(kept(&left), 0);
}

#[test]
fn a_file_or_a_page_out_of_time_leaves_its_thread_counted() {
    let folder = Folder::new();
    let file = folder.write("a.pdf", &pdf(&["needle"]));
    let left = none_left();
    assert!(matches!(super::open(&file, Duration::ZERO, &AtomicBool::new(false), &left), super::Opened::Skip(Skip::TooSlow)));
    assert_eq!(kept(&left), 1);
    let mut options = Options::new("unused", "needle");
    options.page_limit = PAGE_LIMIT;
    let read = super::read_pages(Arc::new(slow_pdf("needle")), 2, &options, 10, &AtomicBool::new(false), &left, None);
    assert_eq!(read.skip, Some(Skip::TooSlow));
    assert_eq!(kept(&left), 2);
}

#[test]
fn a_page_out_of_time_gets_one_limit_and_one_thread() {
    // One operator that reads for about 4 s, so what is running at the end is still running.
    let long = raw_pdf(&[format!("BT /F1 12 Tf 20 150 Td ({}) Tj ET", "x".repeat(16_000_000))]);
    let mut options = Options::new("unused", "needle");
    options.page_limit = PAGE_LIMIT;
    let left = none_left();
    let read = super::read_pages(Arc::new(long), 1, &options, 10, &AtomicBool::new(false), &left, None);
    assert_eq!(read.skip, Some(Skip::TooSlow));
    assert!(super::running(&left) <= 1, "a retry would run beside the stuck thread");
}

#[cfg(unix)]
#[test]
fn a_read_that_blocks_ends_at_the_time_limit_and_at_stop() {
    // A pipe with nobody writing blocks its reader, as a dead share does. The walk would skip it.
    let folder = Folder::new();
    let pipe = folder.0.join("a.pdf");
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let left = none_left();
    // Exercise the underlying open watchdog directly, because the production reader now
    // refuses a special file even if it replaced a regular file after enumeration.
    assert!(matches!(super::open(&pipe, PAGE_LIMIT, &AtomicBool::new(false), &left), super::Opened::Skip(Skip::TooSlow)));
    assert!(matches!(super::open(&pipe, PAGE_LIMIT, &AtomicBool::new(true), &left), super::Opened::Cancelled));
    assert_eq!(super::running(&left), 2, "both are still in the read, and counted");
    drop(fs::File::options().write(true).open(&pipe).unwrap());
}

#[cfg(unix)]
#[test]
fn an_enumerated_file_replaced_by_a_link_is_refused_at_read_time() {
    let folder = Folder::new();
    let outside = Folder::new();
    let secret = outside.write("secret.pdf", &pdf(&["needle"]));
    let path = folder.write("a.pdf", &pdf(&["needle"]));
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&secret, &path).unwrap();
    let options = Options::new(&folder.0, "needle");
    let read = super::search_file(&path, &options, 10, &AtomicBool::new(false), &none_left(), None);
    assert_eq!(read.skip, Some(Skip::LinkOrSpecialFile));
    assert!(read.matches.is_empty());
    let nested = folder.0.join("nested");
    std::os::unix::fs::symlink(&outside.0, &nested).unwrap();
    let read = super::search_file(&nested.join("secret.pdf"), &options, 10, &AtomicBool::new(false), &none_left(), None);
    assert_eq!(read.skip, Some(Skip::LinkOrSpecialFile));
    assert!(read.matches.is_empty());
}

#[test]
fn a_search_is_refused_while_too_many_threads_run_and_not_after() {
    let folder = Folder::new();
    folder.write("a.pdf", &pdf(&["needle"]));
    let options = Options::new(&folder.0, "needle");
    let left = none_left();
    let search = |left: &Mutex<Vec<Retiring>>| super::search_inner(&options, &AtomicBool::new(false), &mut |_| {}, left);
    let mut held: Vec<_> = (1..MAX_LEFT_RUNNING).map(|_| hold_a_thread(&left)).collect();
    assert!(search(&left).is_ok(), "one short of the limit");
    held.push(hold_a_thread(&left));
    let error = search(&left).unwrap_err();
    assert!(error.contains("still being read"), "{error}");
    drop(held);
    for _ in 0..5_000 {
        if super::running(&left) == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(search(&left).is_ok(), "they exited");
    assert_eq!(kept(&left), 0, "and were forgotten");
}

#[test]
fn a_file_that_takes_too_long_to_open_is_named() {
    let folder = Folder::new();
    let file = folder.write("a.pdf", &pdf(&["needle"]));
    let mut options = Options::new(&folder.0, "needle");
    options.open_limit = Duration::ZERO;
    let found = run(&options);
    assert_eq!(reasons(&found, &file), [&Skip::TooSlow]);
}

#[test]
fn too_many_slow_files_end_the_search() {
    let folder = Folder::new();
    for name in ["a.pdf", "b.pdf", "c.pdf", "d.pdf"] {
        folder.write(name, &pdf(&["needle"]));
    }
    let mut options = Options::new(&folder.0, "needle");
    options.open_limit = Duration::ZERO;
    let found = run(&options);
    assert_eq!(found.reading.len(), super::MAX_SLOW_FILES);
    assert_eq!(found.summary.stopped, Some(Stop::TooManySlowFiles));
}

#[test]
fn a_page_that_can_not_be_read_is_counted_and_what_was_read_is_kept() {
    // One page more than the file has: the renderer's answer for it is an error.
    let options = Options::new("unused", "needle");
    let left = none_left();
    let read = super::read_pages(Arc::new(pdf(&["one", "two needle"])), 3, &options, 10, &AtomicBool::new(false), &left, None);
    assert_eq!(read.skip, Some(Skip::PagesUnread(1)));
    assert_eq!(read.matches.len(), 1);
    assert_eq!(read.matches[0].page, 1);
    assert_eq!(kept(&left), 0, "every page was answered, so its worker is idle");
}

#[test]
fn a_file_with_a_page_unread_does_not_count_as_searched() {
    let options = Options::new("unused", "needle");
    let read = super::read_pages(Arc::new(pdf(&["one"])), 2, &options, 10, &AtomicBool::new(false), &none_left(), None);
    assert_eq!(read.skip, Some(Skip::PagesUnread(1)));
    assert!(read.matches.is_empty());
}

#[test]
fn a_truncated_text_response_retains_hits_but_is_not_a_complete_file() {
    let options = Options::new("unused", "needle");
    // Asking for a fourth page produces the renderer's actual unread-page response.
    for (pages, unread) in [(3, 0), (4, 1)] {
        let mut pool = pdfcraft_render::RenderPool::new(Arc::new(pdf(&["needle", "", "needle"])), 1, Default::default()).without_replacements();
        let result = super::read_queued(&mut pool, pages, &options, 10, &AtomicBool::new(false), None, |pool| {
            let mut page = pool.try_recv()?;
            if page.request.page == 0 {
                let text = Arc::make_mut(page.text.as_mut().expect("successful text response"));
                text.truncated = true;
            }
            Some(page)
        });
        assert_eq!(result.matches.iter().map(|m| m.page).collect::<Vec<_>>(), [0, 2]);
        assert_eq!(result.skip, Some(Skip::PagesTruncated { truncated: 1, unread }), "partial text must not certify the whole file as searched");
    }
}
#[test]
fn a_successful_empty_page_is_complete_but_a_missing_text_response_is_not() {
    let options = Options::new("unused", "needle");
    let mut pool = pdfcraft_render::RenderPool::new(Arc::new(pdf(&[""])), 1, Default::default()).without_replacements();
    let complete = super::read_queued(&mut pool, 1, &options, 10, &AtomicBool::new(false), None, pdfcraft_render::RenderPool::try_recv);
    assert!(complete.matches.is_empty());
    assert_eq!(complete.skip, None, "a genuinely empty page was searched");

    let mut pool = pdfcraft_render::RenderPool::new(Arc::new(pdf(&[""])), 1, Default::default()).without_replacements();
    let missing = super::read_queued(&mut pool, 1, &options, 10, &AtomicBool::new(false), None, |pool| {
        let mut page = pool.try_recv()?;
        assert!(page.error.is_none());
        page.text = None;
        Some(page)
    });
    assert_eq!(missing.skip, Some(Skip::PagesUnread(1)), "an absent text response cannot certify a search");
}

#[test]
fn a_folder_that_can_not_be_listed_all_the_way_says_so() {
    let wide = Folder::new();
    for n in 0..=MAX_ENTRIES {
        fs::File::create(wide.0.join(format!("{n}.txt"))).unwrap();
    }
    assert!(run(&Options::new(&wide.0, "needle")).summary.folder_cut_short);

    let deep = Folder::new();
    let mut path = deep.0.clone();
    for _ in 0..=MAX_DEPTH {
        path.push("d");
    }
    fs::create_dir_all(&path).unwrap();
    assert!(run(&Options::new(&deep.0, "needle")).summary.folder_cut_short);
    let at_the_limit = Folder::new();
    let mut path = at_the_limit.0.clone();
    for _ in 0..MAX_DEPTH {
        path.push("d");
    }
    fs::create_dir_all(&path).unwrap();
    assert!(!run(&Options::new(&at_the_limit.0, "needle")).summary.folder_cut_short, "as deep as it goes, and no deeper");
}

#[cfg(unix)]
#[test]
fn a_subfolder_that_can_not_be_listed_is_named() {
    use std::os::unix::fs::PermissionsExt;
    let folder = Folder::new();
    folder.write("a.pdf", &pdf(&["needle"]));
    let locked = folder.0.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&locked).is_ok() {
        // Root reads everything.
        return;
    }
    let found = run(&Options::new(&folder.0, "needle"));
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(reasons(&found, &locked)[..], [Skip::Unreadable(_)]), "{:?}", found.skipped);
    assert_eq!(found.summary.matches, 1, "and the rest is still searched");
}

#[test]
fn an_excerpt_stays_short_however_long_the_page_runs() {
    let folder = Folder::new();
    let line = format!("{} needle {}", "word ".repeat(12).trim(), "word ".repeat(12).trim());
    folder.write("a.pdf", &raw_pdf(&[format!("BT /F1 6 Tf 10 150 Td ({line}) Tj ET")]));
    let found = run(&Options::new(&folder.0, "needle"));
    let found = &found.files[0].matches[0];
    assert_eq!(found.text, "needle");
    for part in [&found.before, &found.after] {
        assert!((30..=36).contains(&part.chars().count()), "36 glyphs, spaces among them: {part:?}");
    }
}
