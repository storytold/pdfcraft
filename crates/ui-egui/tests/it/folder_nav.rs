//! Headless UI tests for File ▸ Open next / previous PDF in folder (#4267): a clean tab is
//! replaced by its neighbor in natural order, a tab with unsaved work stays and the neighbor opens
//! in a new tab, the ends and an unsaved document say so, and the shortcuts and rail buttons step
//! through the folder.

use std::path::PathBuf;
use std::sync::Arc;

use craft::host::ManualJobs;
use egui::os::OperatingSystem;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;

use crate::support::AppHarness as _;

/// An `n`-page PDF with a proper xref table.
fn fixture(n: usize) -> Vec<u8> {
    let mut objs: Vec<String> = vec!["<< /Type /Catalog /Pages 2 0 R >>".into()];
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 200 300] >>", kids.join(" ")));
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    for i in 0..n {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * i));
        let body = format!("BT /F1 24 Tf 20 150 Td (Page {}) Tj ET", i + 1);
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
    }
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
    out
}

/// PDFs written to a fresh temp folder, removed when the test ends.
struct TempPdfs(PathBuf);

impl TempPdfs {
    fn new(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("pdfcraft-folder-nav-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, name: &str, pages: usize) -> String {
        let path = self.0.join(name);
        std::fs::write(&path, fixture(pages)).unwrap();
        path.to_string_lossy().into_owned()
    }
}

impl Drop for TempPdfs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn shown_paths(app: &PdfCraftApp) -> Vec<String> {
    app.views.iter().map(|v| app.session.get(v.id).and_then(|d| d.path.clone()).unwrap_or_default()).collect()
}

fn shown_pages(app: &PdfCraftApp) -> Vec<usize> {
    app.views.iter().map(|v| app.session.get(v.id).map_or(0, |d| d.info.pages.len())).collect()
}

/// Runs the host's queued jobs and the frames that apply their results; a job that starts another
/// (a folder scan that opens its neighbor) is run by the next round.
fn run_jobs(h: &mut Harness<'static, PdfCraftApp>, jobs: &ManualJobs) {
    for _ in 0..5 {
        jobs.run_all();
        h.run_steps(2);
    }
}

/// The app on a manual-job host with `path` opened and in front.
fn open_harness(path: &str) -> (Harness<'static, PdfCraftApp>, Arc<ManualJobs>) {
    let (app, jobs) = crate::control::app_with_manual_jobs();
    let path = path.to_string();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app;
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            assert!(matches!(app.open_path(&path), pdfcraft_ui_egui::OpenOutcome::Pending));
            app
        }
    });
    h.ctx.set_os(OperatingSystem::Windows);
    h.run_steps(2);
    run_jobs(&mut h, &jobs);
    assert_eq!(h.state().views.len(), 1, "the starting PDF opened");
    (h, jobs)
}

#[test]
fn next_and_previous_replace_a_clean_tab_in_natural_order() {
    let files = TempPdfs::new("clean-tab");
    let a = files.file("a.pdf", 1);
    let scan2 = files.file("scan2.pdf", 2);
    let scan10 = files.file("scan10.pdf", 4);
    std::fs::write(files.0.join("notes.txt"), "not a PDF").unwrap();
    let (mut h, jobs) = open_harness(&a);
    assert_eq!(shown_paths(h.state()), vec![a.clone()]);
    assert_eq!(shown_pages(h.state()), vec![1]);

    assert!(h.execute("file.open_next_in_folder"));
    run_jobs(&mut h, &jobs);
    assert_eq!(shown_paths(h.state()), vec![scan2.clone()], "the clean tab is replaced by the next PDF");
    assert_eq!(h.state().active, Some(0));
    assert_eq!(shown_pages(h.state()), vec![2]);

    assert!(h.execute("file.open_next_in_folder"));
    run_jobs(&mut h, &jobs);
    assert_eq!(shown_paths(h.state()), vec![scan10.clone()], "scan10 comes after scan2, and the tab is replaced again");
    assert_eq!(shown_pages(h.state()), vec![4]);

    assert!(h.execute("file.open_next_in_folder"));
    run_jobs(&mut h, &jobs);
    assert_eq!(crate::support::shown_notice(&h).as_deref(), Some("This is the last PDF in its folder"));
    assert_eq!(shown_paths(h.state()), vec![scan10.clone()], "the last PDF stays open");

    assert!(h.execute("file.open_previous_in_folder"));
    run_jobs(&mut h, &jobs);
    assert_eq!(shown_paths(h.state()), vec![scan2.clone()]);

    assert!(h.execute("file.open_previous_in_folder"));
    run_jobs(&mut h, &jobs);
    assert_eq!(shown_paths(h.state()), vec![a.clone()]);

    assert!(h.execute("file.open_previous_in_folder"));
    run_jobs(&mut h, &jobs);
    assert_eq!(crate::support::shown_notice(&h).as_deref(), Some("This is the first PDF in its folder"));
    assert_eq!(shown_paths(h.state()), vec![a], "the first PDF stays open");
}

#[test]
fn dirty_tab_stays_open_and_the_neighbor_opens_in_a_new_tab() {
    let files = TempPdfs::new("dirty-tab");
    let a = files.file("a.pdf", 1);
    let scan2 = files.file("scan2.pdf", 2);
    let scan10 = files.file("scan10.pdf", 3);
    let (mut h, jobs) = open_harness(&a);
    assert!(h.execute("page.insert_blank"));
    h.run_steps(2);
    let first_id = h.state().views[0].id;
    assert!(h.state().session.get(first_id).unwrap().dirty);

    assert!(h.execute("file.open_next_in_folder"));
    run_jobs(&mut h, &jobs);
    assert_eq!(shown_paths(h.state()), vec![a.clone(), scan2.clone()], "the dirty tab stays and the neighbor opens beside it");
    assert_eq!(h.state().active, Some(1), "the neighbor comes to the front");
    assert_eq!(shown_pages(h.state()), vec![2, 2]);
    assert!(h.state().session.get(first_id).unwrap().dirty, "the dirty document keeps its edit");

    // The new tab is clean, so stepping on replaces it and leaves the dirty tab alone.
    assert!(h.execute("file.open_next_in_folder"));
    run_jobs(&mut h, &jobs);
    assert_eq!(shown_paths(h.state()), vec![a.clone(), scan10.clone()]);
    assert_eq!(h.state().active, Some(1));
    assert_eq!(shown_pages(h.state()), vec![2, 3]);

    assert!(h.execute("file.open_previous_in_folder"));
    run_jobs(&mut h, &jobs);
    assert_eq!(shown_paths(h.state()), vec![a, scan2]);
    assert_eq!(h.state().active, Some(1));
}

#[test]
fn windows_shortcuts_step_through_the_folder() {
    let files = TempPdfs::new("shortcuts");
    let a = files.file("a.pdf", 1);
    let scan2 = files.file("scan2.pdf", 2);
    let scan10 = files.file("scan10.pdf", 3);
    let (mut h, jobs) = open_harness(&a);
    let ctrl_shift = Modifiers::COMMAND | Modifiers::SHIFT;

    h.key_press_modifiers(ctrl_shift, Key::ArrowRight);
    run_jobs(&mut h, &jobs);
    assert_eq!(shown_paths(h.state()), vec![scan2.clone()], "Ctrl+Shift+→ opens the next PDF");

    h.key_press_modifiers(ctrl_shift, Key::ArrowRight);
    run_jobs(&mut h, &jobs);
    assert_eq!(shown_paths(h.state()), vec![scan10.clone()], "Ctrl+Shift+→ again opens the one after it");

    h.key_press_modifiers(ctrl_shift, Key::ArrowLeft);
    run_jobs(&mut h, &jobs);
    assert_eq!(shown_paths(h.state()), vec![scan2], "Ctrl+Shift+← opens the previous PDF");
}

#[test]
fn view_rail_buttons_step_through_the_folder() {
    let files = TempPdfs::new("rail");
    let a = files.file("a.pdf", 1);
    let scan2 = files.file("scan2.pdf", 2);
    let (mut h, jobs) = open_harness(&a);

    h.get_by_label("Open next PDF in folder").click();
    h.run_steps(2);
    run_jobs(&mut h, &jobs);
    assert_eq!(shown_paths(h.state()), vec![scan2], "the rail's next button opens the next PDF");

    h.get_by_label("Open previous PDF in folder").click();
    h.run_steps(2);
    run_jobs(&mut h, &jobs);
    assert_eq!(shown_paths(h.state()), vec![a], "the rail's previous button opens the previous PDF");
}

#[test]
fn stepping_from_a_split_view_replaces_that_view_only() {
    let files = TempPdfs::new("split-view");
    let a = files.file("a.pdf", 1);
    let scan2 = files.file("scan2.pdf", 2);
    let (mut h, jobs) = open_harness(&a);
    // Split the view: both panes show a.pdf (one document, two views), the twin is active.
    assert!(h.execute("view.split"));
    h.run_steps(2);
    assert_eq!(h.state().views.len(), 2);
    assert_eq!(h.state().views[0].id, h.state().views[1].id);
    assert_eq!(h.state().active, Some(1));
    let (first_key, first_id) = (h.state().views[0].view_key(), h.state().views[0].id);

    assert!(h.execute("file.open_next_in_folder"));
    run_jobs(&mut h, &jobs);
    assert_eq!(shown_paths(h.state()), vec![a.clone(), scan2.clone()], "the neighbor replaces the active twin");
    assert_eq!(h.state().views[0].view_key(), first_key, "the main view of a.pdf stays");
    assert_eq!(h.state().views[0].id, first_id);
}

#[test]
fn an_agents_step_keeps_the_guard_until_the_neighbor_opens() {
    use pdfcraft_ui_egui::agent_scope::{self, FileUse, Guard};
    let files = TempPdfs::new("agent-guard");
    let a = files.file("a.pdf", 1);
    let scan2 = files.file("scan2.pdf", 2);
    let (mut h, jobs) = open_harness(&a);
    // The agent may read the open document but not its neighbor. The step is asked under the
    // guard, and its scan finishes later with the guard no longer in force on the UI thread.
    let allowed = a.clone();
    let guard: Guard =
        Arc::new(
            move |path: &std::path::Path, use_: FileUse| {
                if use_ == FileUse::Read && path == std::path::Path::new(&allowed) { Ok(()) } else { Err("outside the agent folders".into()) }
            },
        );
    assert!(agent_scope::confine(Some(&guard), || h.execute("file.open_next_in_folder")));
    run_jobs(&mut h, &jobs);
    assert_eq!(crate::support::shown_notice(&h).as_deref(), Some("outside the agent folders"));
    assert_eq!(shown_paths(h.state()), vec![a.clone()], "the refused neighbor didn't open");
    assert_eq!(h.state().views.len(), 1);

    // With the folder readable, the same deferred open goes through.
    let guard: Guard =
        Arc::new(move |_: &std::path::Path, use_: FileUse| if use_ == FileUse::Read { Ok(()) } else { Err("outside the agent folders".into()) });
    assert!(agent_scope::confine(Some(&guard), || h.execute("file.open_next_in_folder")));
    run_jobs(&mut h, &jobs);
    assert_eq!(shown_paths(h.state()), vec![scan2], "the guard allows the neighbor");
}

#[test]
fn an_unsaved_document_is_told_it_has_no_folder() {
    let (app, jobs) = crate::control::app_with_manual_jobs();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app;
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            let ctx = egui::Context::default();
            app.open_bytes(&ctx, "unsaved.pdf", None, fixture(1)).unwrap();
            app
        }
    });
    h.ctx.set_os(OperatingSystem::Windows);
    h.run_steps(4);
    assert!(h.execute("file.open_next_in_folder"));
    run_jobs(&mut h, &jobs);
    assert_eq!(crate::support::shown_notice(&h).as_deref(), Some("This document isn't saved in a folder"));
    assert_eq!(shown_paths(h.state()), vec![String::new()], "the unsaved document stays open alone");
}
