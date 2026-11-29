use super::*;
use std::collections::BTreeSet;

#[test]
fn command_index_matches_the_advertised_host_contract() {
    let mut app = PdfCraftApp::for_unit_tests();
    let ctx = egui::Context::default();
    assert!(PdfHost { app: &mut app, ctx: ctx.clone() }.tools().is_empty(), "Home has no PDF edit target");
    app.open_bytes(&ctx, "form.pdf", None, include_bytes!("../../tests/data/form.pdf").to_vec()).unwrap();
    let host = PdfHost { app: &mut app, ctx };
    let tools = host.tools();
    let names: BTreeSet<_> = tools.iter().map(Tool::name).collect();
    assert_eq!(tools.len(), names.len(), "duplicate Wingman tool");
    let index = include_str!("../../../../docs/wingman-commands.md");
    let documented: BTreeSet<_> = index.lines().filter_map(|line| line.strip_prefix("| `")?.split_once("` |").map(|(name, _)| name)).collect();
    assert_eq!(names, documented, "update the command index with the editor contract");
    for tool in &tools {
        let access = if tool.writes() { "Edit" } else { "Read" };
        let entry = format!("| `{}` | {access}", tool.name());
        assert!(
            index.lines().any(|line| line.strip_prefix(&entry).is_some_and(|tail| tail.starts_with(" |") || tail.starts_with(" · "))),
            "wrong access for {}",
            tool.name()
        );
    }
    for (name, writes) in [("pdf_attachment", false), ("page_mergeAttachment", true)] {
        assert_eq!(tools.iter().find(|tool| tool.name() == name).map(Tool::writes), Some(writes), "{name} access");
    }
}

#[test]
fn home_ribbon_opens_the_pane_and_close_returns_focus() {
    use egui::accesskit::Role;
    use egui_kittest::{Harness, kittest::Queryable};
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 760.0)).build_eframe(|cc| {
        PdfCraftApp::install_runtime(&cc.egui_ctx);
        let mut app = PdfCraftApp::for_unit_tests();
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.show_wingman = true;
        app
    });
    h.run_steps(4);
    h.get_by_role_and_label(Role::CheckBox, "Wingman").click();
    h.run_steps(2);
    assert!(h.state().wingman_open);
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "form.pdf", None, include_bytes!("../../tests/data/form.pdf").to_vec()).unwrap();
    h.run_steps(3);
    let message = h.get_by_label("Wingman message");
    assert!(h.state().views[0].viewport_rect().right() <= message.rect().left());
    message.click();
    h.run_steps(2);
    assert!(h.state().wingman.composer_focused(&ctx));
    h.get_by_label("Close Wingman").click();
    h.run_steps(2);
    assert!(!h.state().wingman_open);
    assert!(h.state().wingman_launcher.is_some_and(|id| h.ctx.memory(|m| m.has_focus(id))));
}

#[test]
fn page_search_uses_native_word_boundaries_and_byte_offsets() {
    let mut app = PdfCraftApp::for_unit_tests();
    let ctx = egui::Context::default();
    let bytes = app.session.create_from_text("Search", "Cat scatter cat").unwrap();
    app.open_bytes(&ctx, "search.pdf", None, bytes.to_vec()).unwrap();
    let mut host = PdfHost { app: &mut app, ctx };
    let result = host.call("page_findText", &json!({"page":1,"query":"cat","wholeWords":true})).unwrap();
    let hits = result["matches"].as_array().unwrap();
    assert_eq!(hits.len(), 2);
    assert!(hits[0]["byteEnd"].as_u64().unwrap() < hits[1]["byteStart"].as_u64().unwrap());
    let exact = host.call("page_findText", &json!({"page":1,"query":"cat","wholeWords":true,"caseSensitive":true})).unwrap();
    assert_eq!(exact["matches"].as_array().unwrap().len(), 1);
    assert!(host.call("page_findText", &json!({"page":1,"query":" "})).is_err());
}
