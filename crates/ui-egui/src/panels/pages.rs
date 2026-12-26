use super::right::PanelResult;
use super::{Nav, PdfCraftApp};
use craft::behavior::GesturePhase;
use craft::keymap::CommandRef;
use craft::keymap::mnemonic::literal;
use craft::pages::ui::{PageThumbnails, ThumbnailEvent, moved_page};
use craft::ui::contract::{Props, Show, ShowContainer};
use craft::ui::display::Text;
use craft::ui::menu::{Menu, MenuItem, PanelRow};
use craft::ui::style::DataColor;

/// The Pages panel's tools menu rows: insert a blank page or pages from a file, rotate, extract and delete. Each
/// runs its command on the selected pages (the current page when none is), so it does what Pages ▸ … does.
pub(super) fn tools_menu(_app: &PdfCraftApp) -> Vec<PanelRow> {
    // The commands are enabled by the catalog's own gate (`doc.allows_assembly()`, no dialog).
    ["page.insert_blank", "page.insert", "page.rotate_ccw", "page.rotate", "page.extract", "page.delete"]
        .into_iter()
        .map(|id| PanelRow::Command(CommandRef::new(id)))
        .collect()
}

/// The page thumbnails. A click goes to the page; ⌘/Ctrl-click and ⇧-click pick several pages (the selection page
/// commands and Print act on) without moving the document. The context menu offers Extract, Cut, Copy and Paste on
/// the picked pages; dragging moves them to the gap they are dropped on.
pub(super) fn body(app: &mut PdfCraftApp, ui: &mut egui::Ui) -> PanelResult {
    let mut result = PanelResult::default();
    let Some((index, id)) = app.active_ids() else { return result };
    let modal = app.modal_open() || app.palette_open;
    let Some(doc) = app.session.get(id) else { return result };
    let editable = doc.allows_assembly() && doc.read_only_reason.is_none() && !modal;
    let count = doc.info.pages.len();
    let pass = ui.ctx().cumulative_pass_nr();
    let opening = pass.saturating_sub(app.pages_panel_pass) > 1;
    let Some(view) = app.views.get_mut(index) else { return result };

    if view.selected.items.len() > 1 {
        let count = view.selected.items.len().to_string();
        Text::new(crate::i18n::fmt(tl!("{n} pages selected"), &[("n", &count)])).show(ui);
    }

    let source = crate::canvas::pictures::DocPages::new(&app.session, id).rotated(view.view.rotation);
    let before = view.thumbnail_zoom();
    let mut zoom = f64::from(before);
    let grid_id = crate::canvas::organize::pages_panel_grid_id(view);
    // The up/down arrows step by the view's spread (2 pages in Two-up), like the main view: take the move before
    // the grid's one-item step and turn the page instead; the reveal below moves the grid's lead to the new page.
    let mut intents = craft::ui::runtime::keys::intents_of(ui.ctx(), Some(grid_id), false);
    if let Some((mv, _)) =
        intents.take_move_where(|mv, mods| matches!(mv, craft::behavior::NavMove::Up | craft::behavior::NavMove::Down) && !mods.extend)
    {
        view.step_page(mv == craft::behavior::NavMove::Down);
    }
    craft::ui::runtime::keys::settle(ui.ctx(), Some(grid_id), &intents);
    let current = view.current();
    let dragging = craft::ui::runtime::drag::active::<craft::ui::contract::ListDrag<usize>>(ui.ctx()).is_some_and(|drag| drag.list == grid_id);
    // A view rotation turns the cards, which moves the rows, so it brings the current page back into view like a zoom.
    let turned = view.panel_followed != Some(current) || view.panel_zoom_followed != before || view.panel_rotation_followed != view.view.rotation;
    let reveal = (!dragging && (opening || turned)).then_some(current);
    // An opening panel is measured before it is shown; that run scrolls nothing, so it records nothing.
    if !craft::ui::runtime::measure::active(ui.ctx()) {
        view.panel_followed = Some(current);
        view.panel_zoom_followed = before;
        view.panel_rotation_followed = view.view.rotation;
        view.pages_panel_pass = pass;
        app.pages_panel_pass = pass;
    }
    let output = PageThumbnails::new(tl!("Pages"), &source, &mut view.selected, current, DataColor::new(egui::Color32::WHITE))
        .id(grid_id)
        .picks_beside_current(true)
        .editable(editable)
        .reveal(reveal)
        .size(&mut zoom)
        .show(ui);
    let zoom = zoom as f32;
    if zoom != before {
        view.set_thumbnail_zoom(zoom);
    }

    view.pages_focus_id = Some(output.response.id);
    view.pages_panel = editable.then_some(output.response.rect);
    view.panel_gap = if editable { output.file_gap } else { None };

    let menu_id = output.response.id.with("page-menu");
    let mut target: Option<usize> = ui.data(|d| d.get_temp::<Option<usize>>(menu_id)).flatten();
    for event in output.events {
        match event {
            ThumbnailEvent::Go(page) => result.nav = Some(Nav::Page(page)),
            ThumbnailEvent::Reorder(edit) => {
                let ended = matches!(edit.phase(), Some(GesturePhase::Commit) | None);
                let Some(mv) = edit.value().filter(|_| ended && editable) else { continue };
                let mut pages = mv.keys.clone();
                pages.sort_unstable();
                pages.dedup();
                let Some(&first) = pages.first() else { continue };
                let contiguous = pages.windows(2).all(|w| w[1] == w[0] + 1);
                // A drop where the pages already are changes nothing.
                if mv.copy || (contiguous && mv.to == first) {
                    continue;
                }
                let to = mv.to;
                view.select_pages(&(to..to + pages.len()).collect::<Vec<_>>());
                view.view.current = moved_page(mv, current, count);
                result.edit = Some(pdfcraft_engine::Edit::MovePages { pages, to });
            }
            ThumbnailEvent::Delete(_) => {
                // The menu bar owns keys while its menu is open, even over the thumbnails.
                if editable && !craft::ui::menu::bar::is_open(ui.ctx()) {
                    delete_pages(view, count, doc.edit_generation());
                }
            }
            ThumbnailEvent::ContextMenu(request) => target = Some(request.key),
            ThumbnailEvent::FilesDropped { insert, files, .. } => {
                view.panel_gap = Some(insert);
                view.dropped_files = Some((insert, files));
            }
            _ => {}
        }
    }

    if let Some(page) = target {
        let menu = Menu::context(tl!("Pages"), &output.response).show(ui, |ui, _| {
            if MenuItem::new(tl!("Extract pages")).show(ui).ran {
                view.pending_action = Some(crate::canvas::ViewAction::Extract);
            }
            if MenuItem::new(tl!("Split document…")).show(ui).ran {
                if view.selected.items.is_empty() {
                    view.select_pages(&[page]);
                }
                view.pending_action = Some(crate::canvas::ViewAction::SplitBeforeSelected);
            }
            if MenuItem::new(tl!("Replace pages…")).enabled(editable).show(ui).ran {
                view.pending_action = Some(crate::canvas::ViewAction::ReplacePages);
            }
            if MenuItem::new(tl!("Cut")).enabled(editable).show(ui).ran {
                view.pending_action = Some(crate::canvas::ViewAction::CopyPages { cut: true });
            }
            if MenuItem::new(tl!("Copy")).show(ui).ran {
                view.pending_action = Some(crate::canvas::ViewAction::CopyPages { cut: false });
            }
            if MenuItem::new(tl!("Paste after")).enabled(editable).show(ui).ran {
                view.pending_action = Some(crate::canvas::ViewAction::PastePages);
            }
            if MenuItem::new(literal(tl!("Duplicate & insert before"))).enabled(editable).show(ui).ran {
                result.command = Some("page.duplicate_before");
            }
            if MenuItem::new(literal(tl!("Duplicate & insert after"))).enabled(editable).show(ui).ran {
                result.command = Some("page.duplicate");
            }
            // Never every page: a document keeps at least one.
            let some_left = view.target_pages().len() < count;
            if MenuItem::new(tl!("Delete pages")).enabled(editable && some_left).show(ui).ran {
                delete_pages(view, count, doc.edit_generation());
            }
        });
        if menu.output.closed.is_some() {
            target = None;
        }
    }
    // PLAN: the open menu's target is egui temp data; the panel's component memory would hold it (as `history.rs`
    // does) once pdf-chrome-w13 passes the body its `BodyCx`.
    ui.data_mut(|d| d.insert_temp(menu_id, target));
    result
}

/// Ask before deleting the selection (or the current page) of a document of `n` pages whose
/// edits are at `generation`, unless that would leave no page. The pages and the generation are
/// captured now; the current page and the selection change only when the confirmation deletes
/// them, and an edit that ran since drops the ask.
fn delete_pages(view: &mut crate::DocView, n: usize, generation: u64) {
    let mut pages = view.target_pages();
    pages.sort_unstable();
    pages.dedup();
    if pages.is_empty() || pages.len() >= n {
        return;
    }
    view.pending_action = Some(crate::canvas::ViewAction::ConfirmDeletePages { pages, generation });
}

#[cfg(test)]
mod tests {
    use crate::PdfCraftApp;
    use craft::platform::clipboard::{Clipboard, Flavor, MemoryClipboard};
    use craft::ui::notices::PostedNotice;

    #[test]
    fn copied_page_creates_new_pdf_from_clipboard() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        app.set_option(&ctx, "language", "en")?;
        app.clipboard = Clipboard::new(MemoryClipboard::default());
        let bytes = app.session.create_blank(300.0, 500.0, 2)?;
        app.open_bytes(&ctx, "source.pdf", None, (*bytes).clone())?;

        // Select Page 2 and copy it while the clipboard held prior text.
        let _ = app.clipboard.write_text("Prior clipboard text")?;
        app.views[0].select_pages(&[1]);
        assert!(app.execute(&ctx, "page.copy"));
        assert_eq!(app.page_clipboard.as_ref().map(|c| c.pages.clone()), Some(vec![1]));

        // Create PDF from clipboard opens a new document with the copied page, including when the
        // system clipboard holds the page-copy marker line ("1 page from source.pdf").
        let _ = app.clipboard.write_text("1 page from source.pdf")?;
        assert!(app.execute(&ctx, "create.clipboard"));
        assert_eq!(app.views.len(), 2);
        let created_id = app.views[1].id;
        let created = app.session.get(created_id).ok_or("missing created PDF")?;
        assert_eq!(created.name, "Clipboard.pdf");
        assert_eq!(created.info.pages.len(), 1);
        assert!((created.info.pages[0].width - 300.0).abs() < 0.5);
        assert!((created.info.pages[0].height - 500.0).abs() < 0.5);

        // An empty clipboard read (`None`) still creates the PDF from copied pages.
        let _ = app.clipboard.write(&[])?;
        assert!(app.execute(&ctx, "create.clipboard"));
        assert_eq!(app.views.len(), 3);
        let fallback_doc = app.session.get(app.views[2].id).ok_or("missing fallback PDF")?;
        assert!((fallback_doc.info.pages[0].width - 300.0).abs() < 0.5);

        // When newer content arrives on the clipboard after copying pages, Create ▸ Clipboard uses it.
        let _ = app.clipboard.write_text("Newer clipboard text")?;
        assert!(app.execute(&ctx, "create.clipboard"));
        assert_eq!(app.views.len(), 4);
        let text_doc = app.session.get(app.views[3].id).ok_or("missing text PDF")?;
        assert!((text_doc.info.pages[0].width - 612.0).abs() < 0.5, "newer text clipboard creates US Letter page");

        // So is the text held before the pages were copied, when it is copied again.
        let _ = app.clipboard.write_text("Prior clipboard text")?;
        assert!(app.execute(&ctx, "create.clipboard"));
        assert_eq!(app.views.len(), 5);
        let again_doc = app.session.get(app.views[4].id).ok_or("missing recopied text PDF")?;
        assert!((again_doc.info.pages[0].width - 612.0).abs() < 0.5, "text copied again is newer than the pages");

        // Authenticated snapshots preserve credentials and enforce assembly permissions.
        let _ = app.clipboard.write(&[])?;
        let src_id = app.views[0].id;
        app.session.apply(
            src_id,
            pdfcraft_engine::Edit::Protect(pdfcraft_engine::Protection {
                open_password: Some("user".into()),
                permissions_password: Some("owner".into()),
                ..Default::default()
            }),
        )?;
        let protected = app.session.save_bytes(src_id)?;
        assert!(app.session.extract_from_bytes("secret.pdf", &protected, None, &[0]).is_err());
        assert!(app.session.extract_from_bytes("secret.pdf", &protected, Some("user"), &[0]).is_err());
        assert!(app.session.extract_from_bytes("secret.pdf", &protected, Some("owner"), &[0]).is_ok());
        Ok(())
    }

    /// #10032: copied files may put nothing but a file list on the clipboard. Files copied after the pages are
    /// newer than the pages all the same, so Create ▸ Clipboard doesn't open the pages.
    #[test]
    fn files_copied_after_pages_are_newer_than_the_pages() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        app.set_option(&ctx, "language", "en")?;
        app.clipboard = Clipboard::new(MemoryClipboard::default());
        let bytes = app.session.create_blank(300.0, 500.0, 1)?;
        app.open_bytes(&ctx, "source.pdf", None, (*bytes).clone())?;
        let files = |name: &str| [Flavor::files(&[std::env::temp_dir().join(name)])];

        // Files copied before the pages, on a clipboard that doesn't take the page copy's line and so still holds them.
        let _ = app.clipboard.write(&files("before.png"))?;
        app.clipboard.set_synthetic(true);
        assert!(app.execute(&ctx, "page.copy"));
        app.clipboard.set_synthetic(false);
        assert!(app.execute(&ctx, "create.clipboard"));
        assert_eq!(app.views.len(), 2, "the pages are newer than these files");

        let _ = app.clipboard.write(&files("after.png"))?;
        assert!(app.execute(&ctx, "create.clipboard"));
        assert_eq!(app.views.len(), 2, "these files are newer than the pages");
        assert!(app.posted_notices.contains(&PostedNotice::new("The clipboard has no image or text")), "{:?}", app.posted_notices);
        Ok(())
    }

    /// #10239: pages copied from a PDF opened with its password keep that password for
    /// Create ▸ Clipboard, but the clip's `Debug` form doesn't show it.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn copied_pages_debug_leaves_out_the_password() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        app.clipboard = Clipboard::new(MemoryClipboard::default());
        let blank = app.session.create_blank(300.0, 500.0, 1)?;
        app.open_bytes(&ctx, "plain.pdf", None, (*blank).clone())?;
        let plain = app.views[0].id;
        let protection = pdfcraft_engine::Protection { open_password: Some("open-pw-10239".into()), ..Default::default() };
        app.session.apply(plain, pdfcraft_engine::Edit::Protect(protection))?;
        let protected = app.session.save_bytes(plain)?;

        app.open_bytes(&ctx, "secret.pdf", None, (*protected).clone())?;
        app.submit_password(&ctx, Some("open-pw-10239".into()));
        // The unlocked document opens through the open queue, which the host's threads run.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while app.views.len() < 2 && std::time::Instant::now() < deadline {
            app.poll_pending_opens(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(app.views.len(), 2, "the protected document is open");
        app.active = Some(1);
        app.views[1].select_pages(&[0]);
        assert!(app.execute(&ctx, "page.copy"));

        let clip = app.page_clipboard.as_ref().ok_or("no page clip")?;
        assert!(clip.password.is_some(), "the clip keeps the password it reads its pages with");
        assert!(!format!("{clip:?}").contains("open-pw-10239"), "the clip's Debug form shows the password");

        // Create ▸ Clipboard still opens the copied page with it.
        let _ = app.clipboard.write(&[])?;
        assert!(app.execute(&ctx, "create.clipboard"));
        assert_eq!(app.views.len(), 3, "a new PDF was created from the copied page");
        Ok(())
    }
}
