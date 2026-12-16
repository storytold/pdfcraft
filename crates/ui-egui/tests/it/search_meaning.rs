//! The Search tab's sidebar over two open documents: it lists and filters them by name, and searches by meaning, with a stand-in
//! model: the best passage is found in the document not shown, the answer cites that file, and
//! clicking the result brings that document forward with the passage as the current match.

use std::sync::Arc;

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};
use pdfcraft_ui_egui::PdfCraftApp;

/// A one-page PDF with `lines` of Helvetica text, a paragraph each.
fn fixture(lines: &[&str]) -> Vec<u8> {
    let content: String = lines.iter().enumerate().map(|(i, l)| format!("BT /F1 12 Tf 20 {} Td ({l}) Tj ET\n", 700 - i as i32 * 40)).collect();
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800] >>".into(),
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
    ];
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

/// A stand-in model: one dimension per topic word, so "pets" questions land on the pets passage.
fn embedder() -> pdfcraft_ui_egui::meaning::Embedder {
    const TOPICS: [&[&str]; 3] = [&["cat", "dog", "pet", "animal"], &["boiler", "heating", "repair"], &["rent", "pay", "month"]];
    Arc::new(|texts, _| {
        Ok(texts
            .iter()
            .map(|t| {
                let t = t.to_lowercase();
                TOPICS.iter().map(|words| words.iter().filter(|w| t.contains(*w)).count() as f32 + 0.01).collect()
            })
            .collect())
    })
}

#[test]
fn finds_the_passage_in_another_open_document_and_goes_there() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "lease.pdf", None, fixture(&["Rent is paid each month.", "The landlord repairs the boiler."])).expect("opens");
        app.open_bytes(&ctx, "house-rules.pdf", None, fixture(&["Quiet hours start at ten.", "No dogs or cats without consent."])).expect("opens");
        app.meaning_source = Some(embedder());
        app.explain_source = Some(Arc::new(|_, passages| Ok(format!("Only with consent ({}).", passages[0].0))));
        app
    });
    h.run_steps(6);
    h.state_mut().active = Some(0);
    h.state_mut().choose_right_panel(Some(pdfcraft_ui_egui::RightPanel::Search));
    h.run_steps(4);

    h.get_by_role_and_label(Role::Tab, "Search files").click();
    h.run_steps(4);
    assert_eq!(h.state().left, pdfcraft_ui_egui::LeftPanel::Search, "the Search tab shows the Search sidebar");
    assert!(h.query_by_role_and_label(Role::TextInput, "Search").is_none(), "the word Search panel makes way: one search in sight");
    let files =
        |h: &Harness<'static, PdfCraftApp>| h.query_all_by_role(Role::ListItem).filter_map(|n| n.accesskit_node().label()).collect::<Vec<_>>();
    assert!(files(&h).iter().any(|l| l.contains("lease.pdf")) && files(&h).iter().any(|l| l.contains("house-rules.pdf")), "{:?}", files(&h));

    // Typing filters the open files by name; Enter searches inside all of them.
    h.get_by_role_and_label(Role::TextInput, "Search files").click();
    h.run_steps(1);
    h.get_by_role_and_label(Role::TextInput, "Search files").type_text("house");
    h.run_steps(3);
    assert!(!files(&h).iter().any(|l| l.contains("lease.pdf")), "the list keeps the files whose name matches: {:?}", files(&h));
    let field = h.get_by_role_and_label(Role::TextInput, "Search files");
    field.click();
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.get_by_role_and_label(Role::TextInput, "Search files").type_text("may I keep a pet");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    assert!(crate::support::step_until(&mut h, |h| h.query_by_label_contains("Only with consent").is_some()), "an answer appears");

    let answer = h.get_by_label_contains("Only with consent").accesskit_node().label().unwrap_or_default();
    assert!(answer.contains("house-rules.pdf"), "the answer cites the file when several were searched: {answer}");
    let row = h
        .query_all_by_role(Role::ListItem)
        .find(|n| n.accesskit_node().label().is_some_and(|l| l.contains("cats")))
        .expect("the pets passage is a result");
    row.click();
    h.run_steps(4);

    let s = h.state();
    let active = s.active.expect("a tab is active");
    assert_eq!(
        s.session.get(s.views[active].id).map(|d| d.display_name()).as_deref(),
        Some("house-rules.pdf"),
        "clicking a result in the other document brings it forward"
    );
    let find = s.views[active].find.as_ref().expect("the passage is highlighted");
    let current = find.matches.current_match().expect("the passage is the current match");
    assert_eq!(current.page, 0);
    assert!(find.in_panel && find.by_meaning && find.bar_rect.is_none(), "clicking a meaning result must not pop up the floating find bar");

    // Opening Advanced Search must not leak stale meaning passages under an empty query.
    h.state_mut().choose_right_panel(Some(pdfcraft_ui_egui::RightPanel::Search));
    h.run_steps(4);
    let s = h.state();
    let find = s.views[active].find.as_ref().expect("find state stays");
    assert!(!find.by_meaning && find.matches.is_empty(), "Advanced Search starts clean instead of showing meaning passages");
}

#[test]
fn search_files_opens_from_read_mode_and_organize_pages() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "lease.pdf", None, fixture(&["Rent is paid each month."])).expect("opens");
        app.meaning_source = Some(embedder());
        app
    });
    h.run_steps(4);

    // From Read mode, Search files leaves Read mode and shows the Search sidebar.
    let ctx = h.ctx.clone();
    h.state_mut().execute(&ctx, "view.read_mode");
    h.run_steps(3);
    assert_eq!(h.state().mode, pdfcraft_ui_egui::Mode::Read);
    h.get_by_role_and_label(Role::Tab, "Search files").click();
    h.run_steps(4);
    assert_ne!(h.state().mode, pdfcraft_ui_egui::Mode::Read, "opening Search files leaves Read mode");
    assert_eq!(h.state().left, pdfcraft_ui_egui::LeftPanel::Search);
    assert!(h.query_by_role_and_label(Role::TextInput, "Search files").is_some(), "Search files input is visible");

    // From Organize pages, Search files exits Organize pages so the Search sidebar renders instead of Organize.
    let active = h.state().active.expect("active tab");
    h.state_mut().views[active].open_organize();
    h.state_mut().left = pdfcraft_ui_egui::LeftPanel::Tool("organize");
    h.run_steps(3);
    assert!(h.state().views[active].organize);
    h.get_by_role_and_label(Role::Tab, "Search files").click();
    h.run_steps(4);
    assert!(!h.state().views[active].organize, "opening Search files exits Organize pages");
    assert_eq!(h.state().left, pdfcraft_ui_egui::LeftPanel::Search);
    assert!(h.query_by_role_and_label(Role::TextInput, "Search files").is_some(), "Search files input replaces Organize panel");
}

#[test]
fn closing_searched_documents_clears_stale_results_and_answer() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "house-rules.pdf", None, fixture(&["No dogs or cats without consent."])).expect("opens");
        app.meaning_source = Some(embedder());
        app.explain_source = Some(Arc::new(|_, passages| Ok(format!("Only with consent ({}).", passages[0].0))));
        app
    });
    h.run_steps(4);
    h.get_by_role_and_label(Role::Tab, "Search files").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::TextInput, "Search files").click();
    h.run_steps(1);
    h.get_by_role_and_label(Role::TextInput, "Search files").type_text("may I keep a pet");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    assert!(crate::support::step_until(&mut h, |h| h.query_by_label_contains("Only with consent").is_some()));

    // Closing the only searched document clears its stale answer and shows the empty state.
    let ctx = h.ctx.clone();
    h.state_mut().execute(&ctx, "file.close");
    h.run_steps(4);
    assert!(h.query_by_label_contains("Only with consent").is_none(), "stale answer is cleared when its document closes");
    assert!(h.query_by_label_contains("No PDFs are open.").is_some(), "empty state returns when all documents close");
}

#[test]
fn textless_pdf_skips_embedder_and_guides_to_ocr() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = calls.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "scan.pdf", None, fixture(&[])).expect("opens");
        app.meaning_source = Some(Arc::new(move |_, _| {
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err("embedder should not be called".into())
        }));
        app
    });
    h.run_steps(4);
    h.get_by_role_and_label(Role::Tab, "Search files").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::TextInput, "Search files").click();
    h.run_steps(1);
    h.get_by_role_and_label(Role::TextInput, "Search files").type_text("anything");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    assert!(crate::support::step_until(&mut h, |h| h.query_by_label_contains("No searchable text").is_some()), "shows OCR guidance");
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 0, "embedder is skipped when no pages have text");
}

#[test]
fn retry_and_cancel_buttons_work_for_meaning_search() {
    let attempt = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let attempt_in = attempt.clone();
    let fallback = embedder();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "house-rules.pdf", None, fixture(&["No dogs or cats without consent."])).expect("opens");
        app.meaning_source = Some(Arc::new(move |texts, query| {
            if attempt_in.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
                return Err("Can't reach Ollama on this computer. Start it, then search again.".into());
            }
            fallback(texts, query)
        }));
        app
    });
    h.run_steps(4);
    h.get_by_role_and_label(Role::Tab, "Search files").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::TextInput, "Search files").click();
    h.run_steps(1);
    h.get_by_role_and_label(Role::TextInput, "Search files").type_text("pet");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    assert!(crate::support::step_until(&mut h, |h| h.query_by_role_and_label(Role::Button, "Retry").is_some()), "Retry button appears on error");
    h.get_by_role_and_label(Role::Button, "Retry").click();
    assert!(
        crate::support::step_until(&mut h, |h| {
            h.query_all_by_role(Role::ListItem).any(|n| n.accesskit_node().label().is_some_and(|l| l.contains("cats")))
        }),
        "clicking Retry re-runs and shows matches"
    );

    // Cancel an in-flight search cleanly using the Cancel button.
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    let gate = std::sync::Mutex::new(Some(gate_rx));
    h.state_mut().meaning_source = Some(Arc::new(move |texts, _| {
        if let Some(rx) = gate.lock().unwrap().take() {
            let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
        }
        Ok(texts.iter().map(|_| vec![1.0]).collect())
    }));
    let field = h.get_by_role_and_label(Role::TextInput, "Search files");
    field.click();
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.get_by_role_and_label(Role::TextInput, "Search files").type_text("slow query");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    assert!(
        crate::support::step_until(&mut h, |h| h.query_by_role_and_label(Role::Button, "Cancel").is_some()),
        "Cancel button appears while searching"
    );
    h.get_by_role_and_label(Role::Button, "Cancel").click();
    let _ = gate_tx.send(());
    h.run_steps(4);
    assert!(h.query_by_role_and_label(Role::Button, "Cancel").is_none(), "Cancel stops the search");
}

/// The find bar's Search by meaning button asks the Search files sidebar the same words, across every open file.
#[test]
fn the_find_bar_searches_by_meaning() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "lease.pdf", None, fixture(&["Rent is paid each month.", "The landlord repairs the boiler."])).expect("opens");
        app.open_bytes(&ctx, "house-rules.pdf", None, fixture(&["Quiet hours start at ten.", "No dogs or cats without consent."])).expect("opens");
        app.meaning_source = Some(embedder());
        app.explain_source = Some(Arc::new(|_, passages| Ok(format!("Only with consent ({}).", passages[0].0))));
        app
    });
    h.run_steps(6);
    h.state_mut().active = Some(0);
    h.run_steps(4);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
    h.run_steps(4);
    assert!(h.query_by_label("Search by meaning").is_none(), "the button waits for words");
    h.state_mut().views[0].find.as_mut().expect("Find opens").query = "may I keep a pet".into();
    h.run_steps(4);
    h.get_by_label("Search by meaning").click();
    h.run_steps(3);
    assert!(crate::support::step_until(&mut h, |h| h.query_by_label_contains("Only with consent").is_some()), "an answer appears");
    assert_eq!(h.state().left, pdfcraft_ui_egui::LeftPanel::Search, "the answer shows in the Search files sidebar");
    let answer = h.get_by_label_contains("Only with consent").accesskit_node().label().unwrap_or_default();
    assert!(answer.contains("house-rules.pdf"), "the other open file was searched too: {answer}");
}
