use std::time::{Duration, SystemTime};

use super::view::combine_labels;
use super::*;
use crate::PdfCraftApp;

/// #10416: two open files with the same tab label stay distinct in the Combine menu. A parent
/// folder qualifier keeps them readable; without a usable path a numeric suffix does.
#[test]
fn the_combine_menu_tells_same_named_open_files_apart() {
    let open = vec![
        (0, "report.pdf".to_string(), Some("/docs/tax/report.pdf".to_string())),
        (1, "report.pdf".to_string(), Some("/docs/old/report.pdf".to_string())),
        (2, "notes.txt".to_string(), None),
    ];
    let labels: Vec<String> = combine_labels(&open).into_iter().map(|(_, display)| display).collect();
    assert_eq!(labels, ["report.pdf (tax)", "report.pdf (old)", "notes.txt"]);
    let open = vec![(0, "report.pdf".to_string(), None), (1, "report.pdf".to_string(), Some("/x/report.pdf".to_string()))];
    let labels: Vec<String> = combine_labels(&open).into_iter().map(|(_, display)| display).collect();
    assert_eq!(labels, ["report.pdf (1)", "report.pdf (x)"]);
}

/// A generated qualifier must not collide with an original label or another generated one, and two
/// files from same-named parent folders must still be told apart.
#[test]
fn the_combine_menu_keeps_every_label_unique_after_qualifying() {
    let open = vec![
        (0, "Report".to_string(), Some("/docs/tax/Report".to_string())),
        (1, "Report".to_string(), Some("/docs/old/Report".to_string())),
        (2, "Report (tax)".to_string(), None),
    ];
    let labels: Vec<String> = combine_labels(&open).into_iter().map(|(_, d)| d).collect();
    let mut unique = labels.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), labels.len(), "{labels:?}");
    assert_eq!(labels[2], "Report (tax)");

    let open = vec![
        (0, "report.pdf".to_string(), Some("/work/2025/tax/report.pdf".to_string())),
        (1, "report.pdf".to_string(), Some("/work/2026/tax/report.pdf".to_string())),
    ];
    let labels: Vec<String> = combine_labels(&open).into_iter().map(|(_, d)| d).collect();
    assert_ne!(labels[0], labels[1], "{labels:?}");
}

#[test]
fn utc_stamp_is_utc_minutes_and_clamps_pre_epoch() {
    let at = |s: u64| utc_stamp(SystemTime::UNIX_EPOCH + Duration::from_secs(s));
    assert_eq!(at(0), "1970-01-01 00:00 UTC");
    assert_eq!(at(1_791_446_357), "2026-10-08 07:59 UTC");
    // The 400-year leap rule.
    assert_eq!(at(951_782_400), "2000-02-29 00:00 UTC");
    // Minutes, not seconds.
    assert_eq!(at(59), at(0));
    assert_ne!(at(60), at(0));
    // Years past 9999 keep the plain zero-padded year (no `+`).
    assert_eq!(at(253_402_300_800), "10000-01-01 00:00 UTC");
    // A time before 1970 reads as the epoch, however far before.
    assert_eq!(utc_stamp(SystemTime::UNIX_EPOCH - Duration::from_secs(5)), at(0));
    if let Some(far) = SystemTime::UNIX_EPOCH.checked_sub(Duration::from_secs(u64::MAX / 2)) {
        assert_eq!(utc_stamp(far), at(0));
    }
    // Past chrono's range every time gives one stamp, whatever the distance, and never panics.
    // (Windows' SystemTime can't hold the largest, so each is checked where it exists.)
    let far: Vec<String> = [10_000_000_000_000u64, u64::MAX / 2]
        .into_iter()
        .filter_map(|s| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(s)))
        .map(utc_stamp)
        .collect();
    assert!(far.windows(2).all(|w| w[0] == w[1]), "{far:?}");
    assert!(far.iter().all(|s| s.ends_with(" UTC")), "{far:?}");
}

/// A one-page PDF that opens with "pw".
fn locked() -> Vec<u8> {
    let objs =
        ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>", "<< /Type /Page /Parent 2 0 R >>"];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    let mut doc = pdfcraft_cos::Document::open(Arc::new(out)).unwrap();
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "pw",
        owner_password: "owner",
        permissions: -1,
        encrypt_metadata: true,
        seed: [4; 32],
    })
    .unwrap();
    pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()
}

#[test]
fn duplicate_warnings_reuse_results_and_track_removal_and_parts() {
    let bytes = locked();
    let mut app = PdfCraftApp::for_unit_tests();
    app.stage_combine(vec![("same.pdf".into(), bytes.clone())]);
    let mut part = app.combine_draft[0].clone();
    part.id = 99;
    app.combine_draft.push(part);
    let first = app.combine_tab.duplicate_warnings(&app.combine_draft);
    assert_eq!(&*first, &[false, false], "parts of one source are not duplicate additions");
    let again = app.combine_tab.duplicate_warnings(&app.combine_draft);
    assert!(Arc::ptr_eq(&first, &again), "unchanged frames reuse the result without scanning files");
    app.stage_combine(vec![("same.pdf".into(), bytes)]);
    assert_eq!(&*app.combine_tab.duplicate_warnings(&app.combine_draft), &[true, true, true]);
    let duplicate = app.combine_draft.last().unwrap().id;
    app.combine_apply(RowAction::RemoveFile(duplicate));
    assert_eq!(&*app.combine_tab.duplicate_warnings(&app.combine_draft), &[false, false]);
    let ctx = egui::Context::default();
    app.combine_history_step(&ctx, true);
    assert_eq!(&*app.combine_tab.duplicate_warnings(&app.combine_draft), &[true, true, true]);
    app.close_combine_tab(&ctx);
    assert!(app.combine_tab.duplicate_warnings(&app.combine_draft).is_empty());
}

/// #1303: an image or text file is converted anew, with its own date, each time it is added,
/// so it is the file as added that is compared, not the PDF made from it.
#[test]
fn the_same_image_or_text_file_added_twice_is_a_duplicate() {
    static NOW: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1_700_000_000);
    let img = craft_image_codecs::Image::from_u8(12, 4, craft_image_codecs::ChannelLayout::Rgba, [20, 30, 40, 255].repeat(48)).unwrap();
    let png = craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap();
    let warnings = |first: (&str, &[u8]), second: (&str, &[u8])| {
        let mut app = PdfCraftApp::for_unit_tests();
        app.session = std::mem::take(&mut app.session).with_clock(|| NOW.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        for (name, bytes) in [first, second] {
            app.stage_combine(vec![(name.into(), bytes.to_vec())]);
        }
        assert_ne!(app.combine_draft[0].bytes, app.combine_draft[1].bytes, "each addition is converted with its own date");
        app.combine_tab.duplicate_warnings(&app.combine_draft).to_vec()
    };
    assert_eq!(warnings(("notes.txt", b"Hello"), ("notes.txt", b"Hello")), [true, true], "the same text file");
    assert_eq!(warnings(("photo.png", &png), ("photo.png", &png)), [true, true], "the same image");
    assert_eq!(warnings(("notes.txt", b"Hello"), ("notes.txt", b"World")), [false, false], "different text, same name and size");
}

#[test]
fn every_read_of_a_file_is_new_even_after_undo() {
    // Regression: the read counter lived in the undo history, so unlock → undo → unlock (with
    // another password) could repeat a value and keep a thumbnail of the other read.
    let mut app = PdfCraftApp::for_unit_tests();
    app.stage_combine(vec![("secret.pdf".into(), locked())]);
    let added = app.combine_draft[0].auth;
    assert!(app.combine_unlock_rows(&[0], "pw"));
    let first = app.combine_draft[0].auth;
    app.combine_history_step(&egui::Context::default(), true);
    assert_eq!(app.combine_draft[0].auth, added, "undo brings back the file as it was read");
    assert!(app.combine_unlock_rows(&[0], "owner"));
    let second = app.combine_draft[0].auth;
    assert!(second != first && second != added, "added {added}, unlocked {first}, unlocked again {second}");
}

#[test]
fn moves_by_rank_never_lose_or_repeat_a_file() {
    let mut app = PdfCraftApp::for_unit_tests();
    app.stage_combine((0..6).map(|i| (format!("f{i}.pdf"), locked())).collect());
    let mut ids: Vec<u64> = app.combine_draft.iter().map(|f| f.id).collect();
    for (moving, gap) in [(vec![0usize, 2, 4], 6), (vec![5], 0), (vec![1, 3], 3)] {
        let set: BTreeSet<u64> = moving.iter().filter_map(|i| ids.get(*i).copied()).collect();
        app.combine_move_to_gap(set, gap);
        let mut now: Vec<u64> = app.combine_draft.iter().map(|f| f.id).collect();
        ids = now.clone();
        now.sort_unstable();
        assert_eq!(now, (0..6).collect::<Vec<u64>>(), "every file once");
    }
}

#[test]
fn bookmarks_are_named_without_the_extension_of_a_converted_file() {
    assert_eq!(title_of("report.pdf"), "report");
    assert_eq!(title_of("REPORT.PDF"), "REPORT");
    assert_eq!(title_of("scan.2024.JPG"), "scan.2024");
    assert_eq!(title_of("notes.txt"), "notes");
    assert_eq!(title_of("v1.2"), "v1.2", "not a known extension");
    assert_eq!(title_of(".png"), ".png", "nothing would be left");
}

#[test]
fn page_lists_become_the_shortest_range() {
    assert_eq!(range_of(&[0, 1, 2], 3), "", "every page in order: no range");
    assert_eq!(range_of(&[0, 1, 2], 5), "1-3");
    assert_eq!(range_of(&[2, 0, 3], 5), "3, 1, 4");
    assert_eq!(range_of(&[8, 7, 6, 0], 9), "9-7, 1");
    assert_eq!(range_of(&[0, 0, 1], 2), "1, 1-2");
    assert_eq!(range_of(&[4], 9), "5");
    assert_eq!(range_of(&[], 3), "");
    // Whatever comes out reads back as the same pages.
    for pages in [vec![0, 1, 2, 5, 4, 3, 3, 7], vec![9, 0, 9, 1], vec![2, 1, 0, 1, 2]] {
        let range = range_of(&pages, 10);
        let back = pdfcraft_engine::print::select_pages(10, Some(&range), &[], pdfcraft_engine::print::Subset::All, false).unwrap();
        assert_eq!(back, pages, "{range}");
    }
}

fn part(id: u64, group: u64, pages: &[usize]) -> Part {
    Part { id, group, pages: Some(pages.to_vec()) }
}

#[test]
fn a_page_moved_between_another_files_pages_splits_its_file_and_parts_rejoin() {
    let mut next = 100;
    let mut new_id = || {
        next += 1;
        next
    };
    // A: pages 1-3, B: pages 1-2.
    let list = [part(1, 1, &[0, 1, 2]), part(2, 2, &[0, 1])];
    // A's page 3 between B's pages: A splits around B's first page.
    let moved = moved_pages(&list, &BTreeSet::from([(1, 2)]), 4, &mut new_id).unwrap();
    assert_eq!(moved, [part(1, 1, &[0, 1]), part(2, 2, &[0]), part(101, 1, &[2]), part(102, 2, &[1])]);
    // Back where it was: the parts join again, under their first ids.
    let back = moved_pages(&moved, &BTreeSet::from([(101, 0)]), 2, &mut new_id).unwrap();
    assert_eq!(back, [part(1, 1, &[0, 1, 2]), part(2, 2, &[0, 1])]);
    // Within a file: only its order changes.
    let within = moved_pages(&list, &BTreeSet::from([(1, 0)]), 3, &mut new_id).unwrap();
    assert_eq!(within, [part(1, 1, &[1, 2, 0]), part(2, 2, &[0, 1])]);
    // Several pages carried together keep their order.
    let both = moved_pages(&list, &BTreeSet::from([(1, 0), (1, 2)]), 5, &mut new_id).unwrap();
    assert_eq!(both, [part(1, 1, &[1]), part(2, 2, &[0, 1]), part(103, 1, &[0, 2])]);
    // Dropped where it is, or nothing picked: no change.
    assert_eq!(moved_pages(&list, &BTreeSet::from([(1, 1)]), 1, &mut new_id), None);
    assert_eq!(moved_pages(&list, &BTreeSet::from([(9, 9)]), 0, &mut new_id), None);
    // A file that can't be split moves whole, and pages move around it.
    let locked = [part(1, 1, &[0, 1]), Part { id: 3, group: 3, pages: None }];
    let around = moved_pages(&locked, &BTreeSet::from([(1, 0)]), 3, &mut new_id).unwrap();
    assert_eq!(around, [part(1, 1, &[1]), Part { id: 3, group: 3, pages: None }, part(104, 1, &[0])]);
}

#[test]
fn removing_pages_drops_emptied_parts_and_joins_what_meets() {
    let mut next = 200;
    let mut new_id = || {
        next += 1;
        next
    };
    // A split around B: A[1], B[1], A[2].
    let list = [part(1, 1, &[0]), part(2, 2, &[0]), part(3, 1, &[1])];
    // B goes: A's two parts meet and join.
    assert_eq!(removed_pages(&list, &BTreeSet::from([(2, 0)]), &mut new_id), Some(vec![part(1, 1, &[0, 1])]));
    // One page of a part.
    let two = [part(1, 1, &[0, 1, 2])];
    assert_eq!(removed_pages(&two, &BTreeSet::from([(1, 1)]), &mut new_id), Some(vec![part(1, 1, &[0, 2])]));
    // Every page: nothing left. Repeated pages are told apart by their place.
    assert_eq!(removed_pages(&two, &BTreeSet::from([(1, 0), (1, 1), (1, 2)]), &mut new_id), Some(Vec::new()));
    let repeats = [part(1, 1, &[0, 0])];
    assert_eq!(removed_pages(&repeats, &BTreeSet::from([(1, 1)]), &mut new_id), Some(vec![part(1, 1, &[0])]));
    // A page that isn't there: nothing changes, and it says so.
    assert_eq!(removed_pages(&two, &BTreeSet::from([(1, 9)]), &mut new_id), None);
}

/// #2503 review: a PDF waiting for its password when Combine arrives opens behind the Combine
/// files tab once unlocked, like one still opening; a prompt that a chosen tool waits on keeps
/// its focus, since the tool runs on the document in front.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn a_password_answered_after_combine_opens_behind_the_combine_tab() {
    let mut app = PdfCraftApp::for_unit_tests();
    app.open_bytes(&egui::Context::default(), "locked.pdf", None, locked()).unwrap();
    assert!(app.password_prompt.is_some() && app.views.is_empty());
    app.combine_paths(&egui::Context::default(), &[]);
    assert!(app.combine_showing());
    app.submit_password(&egui::Context::default(), Some("pw".into()));
    assert!(app.password_prompt.is_none());
    // The unlocked document opens through the open queue, which the host's threads run.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while app.views.is_empty() && std::time::Instant::now() < deadline {
        app.poll_pending_opens(&egui::Context::default());
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(app.views.len(), 1, "the document is open");
    assert!(app.combine_showing(), "and the Combine files tab still shows");

    let mut app = PdfCraftApp::for_unit_tests();
    app.open_bytes(&egui::Context::default(), "locked.pdf", None, locked()).unwrap();
    app.password_prompt.as_mut().unwrap().then = Some("export.text");
    app.combine_paths(&egui::Context::default(), &[]);
    assert!(app.password_prompt.as_ref().unwrap().activate, "a tool's open keeps its focus");
}

/// #2541 review: files the file manager hands over keep the order they came in, not the sort a
/// person picked in the list earlier.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn files_from_the_file_manager_keep_their_arrival_order_over_a_chosen_sort() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-combine-order-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let paths: Vec<String> = ["b.pdf", "a.pdf"]
        .iter()
        .map(|n| {
            let p = dir.join(n);
            std::fs::write(&p, locked()).unwrap();
            p.to_string_lossy().into_owned()
        })
        .collect();
    let mut app = PdfCraftApp::for_unit_tests();
    app.combine_tab.sort = Some((SortKey::Name, true));
    app.combine_paths(&egui::Context::default(), &paths);
    let names: Vec<&str> = app.combine_draft.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["b.pdf", "a.pdf"], "arrival order, not name order");
    assert_eq!(app.combine_tab.sort, None);
    // One undo takes the files out and brings the person's sort back.
    let ctx = egui::Context::default();
    app.combine_history_step(&ctx, true);
    assert!(app.combine_draft.is_empty(), "one undo step for the hand-off");
    assert_eq!(app.combine_tab.sort, Some((SortKey::Name, true)), "undo restores the chosen sort");
    std::fs::remove_dir_all(&dir).ok();
}

/// A file manager's hand-off reaches the window one file per batch; together they are one undo step,
/// in the order they arrived, and the person's sort comes back with it.
#[test]
fn files_handed_over_in_separate_batches_are_one_undo_step() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-combine-batches-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (intake, sender) = craft::platform::open::FileIntake::new(craft::host::Wake::none());
    let mut app = PdfCraftApp::for_unit_tests();
    app.intake = intake;
    app.combine_tab.sort = Some((SortKey::Name, true));
    for name in ["c.pdf", "b.pdf", "a.pdf"] {
        let path = dir.join(name);
        std::fs::write(&path, locked()).unwrap();
        sender.open_for(vec![path], "combine");
    }
    let ctx = egui::Context::default();
    app.open_intake(&ctx);
    let names: Vec<&str> = app.combine_draft.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["c.pdf", "b.pdf", "a.pdf"], "arrival order");
    app.combine_history_step(&ctx, true);
    assert!(app.combine_draft.is_empty(), "one undo takes the whole hand-off out");
    assert_eq!(app.combine_tab.sort, Some((SortKey::Name, true)));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn whole_files_at_a_page_gap_keep_ranges_and_unsplittable_entries() {
    use super::parts::moved_files;
    let list = vec![part(1, 1, &[0, 1, 2, 3, 4]), part(2, 2, &[2, 0]), Part { id: 3, group: 3, pages: None }];
    let mut next = 100;
    let mut new_id = || {
        let id = next;
        next += 1;
        id
    };
    let moved = moved_files(&list, &BTreeSet::from([2, 3]), 3, &mut new_id).unwrap();
    let summary = |parts: &[Part]| parts.iter().map(|p| (p.group, p.pages.clone())).collect::<Vec<_>>();
    assert_eq!(summary(&moved), [(1, Some(vec![0, 1, 2])), (2, Some(vec![2, 0])), (3, None), (1, Some(vec![3, 4]))]);
    assert_eq!(moved[2].id, 3, "the unsplittable source retains its identity");
    assert_eq!(moved_files(&list, &BTreeSet::from([2]), 5, &mut new_id), None, "dropping a whole file in its own position is not an edit");
    assert_eq!(moved_files(&list, &BTreeSet::from([99]), 0, &mut new_id), None, "missing drag sources change nothing");
}
