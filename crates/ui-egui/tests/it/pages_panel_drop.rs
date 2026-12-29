//! Original synthetic PDFs exercise native Pages-panel drops through the real application.
#![cfg(not(target_arch = "wasm32"))]

use crate::support;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_render::{PageRenderer, RenderRequest, RequestKind};
use pdfcraft_ui_egui::PdfCraftApp;

fn scripted_app() -> PdfCraftApp {
    support::test_app(support::host_with_files(std::sync::Arc::new(craft::host::ScriptedFiles::default())))
}

fn harness(pages: usize, setup: impl FnOnce(&mut PdfCraftApp) + 'static) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        support::install_runtime(&cc.egui_ctx);
        let mut app = scripted_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "doc.pdf", None, fixture(pages)).unwrap();
        setup(&mut app);
        app
    });
    h.run_steps(4);
    h
}

/// This fixture owns one PDF in its own folder; cleanup never walks another file tree.
struct TempPdfs(std::path::PathBuf);

impl TempPdfs {
    fn new(test: &str) -> Self {
        let path = std::env::temp_dir().join(format!("pdfcraft-native-drop-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempPdfs {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("inserted.pdf"));
        let _ = std::fs::remove_dir(&self.0);
    }
}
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

fn texts_of(app: &PdfCraftApp, tab: usize) -> Vec<String> {
    let doc = app.session.get(app.views[tab].id).unwrap();
    let mut r = PageRenderer::new(doc.bytes.clone(), Default::default());
    (0..r.page_count())
        .map(|p| {
            let out = r.render(RenderRequest { page: p, kind: RequestKind::Text, scale: 1.0, ..Default::default() });
            out.text.map(|t| t.plain_text().trim().to_string()).unwrap_or_default()
        })
        .collect()
}

fn panel_thumb_rect(h: &Harness<'static, PdfCraftApp>, label: &str) -> egui::Rect {
    h.get_all_by_label(label).map(|n| n.rect()).max_by(|a, b| a.left().total_cmp(&b.left())).unwrap()
}

fn picked(h: &Harness<'static, PdfCraftApp>) -> Vec<usize> {
    let mut pages = h.state().views[0].selected.items.clone();
    pages.sort_unstable();
    pages
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
struct NativePageDrop(std::path::PathBuf);

#[cfg(not(target_arch = "wasm32"))]
impl egui::DroppedFile for NativePageDrop {
    fn path(&self) -> &std::path::Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        Ok(Vec::new())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn native_page_drop(test: &str) -> (TempPdfs, egui::DroppedFileHandle) {
    let dir = TempPdfs::new(test);
    let path = dir.0.join("inserted.pdf");
    // Original synthetic PDF text distinguishes the inserted page from every existing page.
    let bytes = scripted_app().session.create_from_text("inserted", "Inserted from disk").unwrap();
    std::fs::write(&path, bytes.as_slice()).unwrap();
    (dir, std::sync::Arc::new(NativePageDrop(path)))
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_pages_panel_drop_waits_for_the_pointer_before_inserting() {
    for previous_pointer in [false, true] {
        let (_dir, file) = native_page_drop(if previous_pointer { "pages-drop-stale-pointer" } else { "pages-drop-no-pointer" });
        let mut h = harness(3, |app| app.set_option(&egui::Context::default(), "panel", "pages").unwrap());
        let thumb = panel_thumb_rect(&h, "Page 2");
        if previous_pointer {
            h.hover_at(egui::pos2(thumb.left() - 300.0, thumb.center().y));
            h.run_steps(2);
        }
        // File managers need not send PointerMoved while dragging over the native window.
        h.input_mut().events.push(egui::Event::PointerGone);
        h.step();
        assert!(h.ctx.input(|input| input.pointer.hover_pos().is_none()), "the native-drop fixture has no current pointer");
        support::input::drop_files(&mut h, [file]);
        h.run_steps(3);
        assert_eq!(h.state().views.len(), 1, "a drop with no target position must not open another document");
        assert_eq!(texts_of(h.state(), 0), ["Page 1", "Page 2", "Page 3"], "the drop is deferred, not appended");
        assert!(craft::ui::runtime::drag::active::<craft::ui::runtime::drag::OsFiles>(&h.ctx).is_some(), "the unpositioned drop remains pending");
        h.hover_at(thumb.center() - egui::vec2(0.0, thumb.height() * 0.25));
        support::wait_until(&mut h, "native PDF inserted at the Pages-panel gap", |app| {
            app.views.len() == 1 && app.session.get(app.views[0].id).unwrap().info.pages.len() == 4
        });
        assert_eq!(texts_of(h.state(), 0), ["Page 1", "Inserted from disk", "Page 2", "Page 3"]);
        assert_eq!(picked(&h), [1]);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_pages_panel_drop_with_a_known_pointer_inserts_instead_of_opening() {
    let (_dir, file) = native_page_drop("pages-drop-known-pointer");
    let mut h = harness(3, |app| app.set_option(&egui::Context::default(), "panel", "pages").unwrap());
    // The gap between Page 1 and Page 2, reached from the lower half of Page 1. The grid auto-scrolls while files are
    // held in the half of the panel nearest an edge it can still scroll toward (craft-libs `reorder::edge_step`: the
    // band is a row tall, here half the panel), and each held frame moves the rows. Page 1 sits in the top band with
    // the grid already at its start, so nothing scrolls under the pointer; the upper half of Page 2 is in the bottom
    // band, and the three held frames before the drop resolves moved Page 2 past the pointer.
    let thumb = panel_thumb_rect(&h, "Page 1");
    h.hover_at(thumb.center() + egui::vec2(0.0, thumb.height() * 0.25));
    h.run_steps(2);
    support::input::drop_files(&mut h, [file]);
    support::wait_until(&mut h, "positioned native PDF inserted", |app| {
        app.views.len() == 1 && app.session.get(app.views[0].id).unwrap().info.pages.len() == 4
    });
    assert_eq!(texts_of(h.state(), 0), ["Page 1", "Inserted from disk", "Page 2", "Page 3"]);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_pages_panel_drop_outside_or_over_a_restricted_document_still_opens() {
    for restricted in [false, true] {
        let (_dir, file) = native_page_drop(if restricted { "pages-drop-restricted" } else { "pages-drop-outside" });
        let mut h = harness(3, move |app| {
            if restricted {
                app.apply_edit(
                    &egui::Context::default(),
                    pdfcraft_engine::Edit::Protect(pdfcraft_engine::Protection {
                        permissions_password: Some("owner".into()),
                        changes: pdfcraft_engine::Changes::None,
                        ..Default::default()
                    }),
                );
                let bytes = app.session.save_bytes(app.views[0].id).unwrap();
                app.open_bytes(&egui::Context::default(), "restricted.pdf", None, bytes.as_ref().clone()).unwrap();
            }
            app.set_option(&egui::Context::default(), "panel", "pages").unwrap();
        });
        let original = h.state().active.unwrap();
        let count = h.state().views.len();
        if restricted {
            assert!(
                !h.state().session.get(h.state().views[original].id).unwrap().allows_assembly(),
                "the Pages panel cannot insert into this document"
            );
        }
        let before = h.state().session.get(h.state().views[original].id).unwrap().bytes.clone();
        let thumb = panel_thumb_rect(&h, "Page 2");
        let target = if restricted { thumb.center() } else { egui::pos2(thumb.left() - 300.0, thumb.center().y) };
        h.hover_at(target);
        h.run_steps(2);
        support::input::drop_files(&mut h, [file]);
        support::wait_until(&mut h, "native PDF opened rather than inserted", |app| app.views.len() == count + 1 && app.password_prompt.is_none());
        assert_eq!(texts_of(h.state(), original), ["Page 1", "Page 2", "Page 3"]);
        assert_eq!(h.state().session.get(h.state().views[original].id).unwrap().bytes.as_slice(), before.as_slice());
        assert_eq!(texts_of(h.state(), count), ["Inserted from disk"]);
    }
}
