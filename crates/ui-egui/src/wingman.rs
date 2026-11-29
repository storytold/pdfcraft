//! Read the active PDF and submit edits through its permission, undo and view-refresh path.
use crate::{PdfCraftApp, comments::CommentTool};
use craft_wingman::{Host, Tool, commands::Action};
use pdfcraft_engine::{Edit, NewAnnotation, NoteIcon, Shape};
use serde_json::{Value, json};

struct PdfHost<'a> {
    app: &'a mut PdfCraftApp,
    ctx: egui::Context,
}

impl PdfCraftApp {
    pub(crate) fn wingman_pane(&mut self, ui: &mut egui::Ui) {
        if !self.show_wingman || self.active_ids().is_none() || self.full_screen_document() || self.hidden_interface().window_ui {
            if self.wingman_open {
                self.wingman.close();
                self.wingman_open = false;
            }
            return;
        }
        if !self.wingman_open {
            return;
        }
        let mut wingman = std::mem::take(&mut self.wingman);
        egui::Panel::right("wingman-pane").resizable(true).default_size(350.0).size_range(230.0..=720.0).show(ui, |ui| {
            let mut host = PdfHost { app: self, ctx: ui.ctx().clone() };
            wingman.show(ui, &mut host);
        });
        self.wingman = wingman;
    }
}

const TOOLS: &[(Action, &str)] = &[
    (Action::new("pdf.overview", "Document", false, ""), "Read the PDF name, page count, active page, and editing permissions."),
    (
        Action::new("page.read", "Document", false, "page:index start?:index"),
        "Read selectable text from one PDF page (1-based page, 0-based line offset) and its crop box in PDF coordinates. Scanned pages may have no text layer.",
    ),
    (
        Action::new("page.comments", "Comments", false, "page:index start?:index"),
        "List one page's annotations and indices (1-based page, 0-based annotation index), paged from start.",
    ),
    (
        Action::new("comment.create", "Comments", true, "page:index x:number y:number text:text"),
        "Add a sticky note at (x,y) inside the page crop box, in PDF user space (origin bottom-left, y increases upwards); use page_read for page geometry.",
    ),
    (
        Action::new("comment.edit", "Comments", true, "page:index index:index text:text"),
        "Set the contents of an existing annotation (1-based page and 0-based annotation index).",
    ),
    (
        Action::new("comment.reply", "Comments", true, "page:index index:index text:text"),
        "Reply to an existing annotation under the configured author (1-based page and 0-based annotation index).",
    ),
    (
        Action::new("bookmark.add", "Bookmarks", true, "page:index title:string"),
        "Add a top-level bookmark after the existing bookmarks, targeting the 1-based page.",
    ),
    (Action::new("page.rotate", "Organize", true, "page:index degrees:integer"), "Rotate one 1-based page clockwise 90, 180, or 270 degrees."),
    (Action::new("page.duplicate", "Organize", true, "page:index"), "Duplicate one 1-based page immediately after the original."),
    (
        Action::new("page.move", "Organize", true, "page:index before:index"),
        "Move one 1-based page before the named 1-based page; count+1 means the end.",
    ),
    (
        Action::new("bookmark.list", "Bookmarks", false, "start?:index"),
        "List 32 bookmarks in outline order with their destination pages and a continuation offset.",
    ),
];

impl Host for PdfHost<'_> {
    fn app_name(&self) -> &'static str {
        "PdfCraft"
    }

    fn supports_visual(&self) -> bool {
        self.app.active_ids().and_then(|(_, id)| self.app.session.get(id)).is_some_and(|d| d.allows_copying())
    }

    fn visual_png(&self) -> Result<Vec<u8>, String> {
        let (i, id) = self.app.active_ids().ok_or("No PDF is active")?;
        let doc = self.app.session.get(id).ok_or("Document closed")?;
        doc.check_copying().map_err(|e| e.to_string())?;
        let page = self.app.views[i].current();
        let info = doc.info.pages.get(page).ok_or("No current page")?;
        let size = f64::from(info.width.max(info.height));
        // The native exporter clamps at 18 DPI. Refuse oversized pages rather than silently
        // allocating an unbounded preview when that lower bound exceeds our pixel budget.
        if !size.is_finite() || !(0.0..=4096.0).contains(&size) || size == 0.0 {
            return Err("Page is too large to preview safely".into());
        }
        pdfcraft_engine::export::Exporter::new(doc).png(page, (72.0 * 1024.0 / size).clamp(18.0, 144.0))
    }
    fn target(&self) -> String {
        let Some((i, id)) = self.app.active_ids() else { return String::new() };
        let Some(doc) = self.app.session.get(id) else { return String::new() };
        let view = &self.app.views[i];
        format!(
            "{}:{}:{}:{:?}:{:?}:{:?}",
            id.0,
            doc.edit_generation(),
            view.current(),
            view.selected.items,
            view.session.text.selection,
            view.session.comments.primary()
        )
    }
    fn tools(&self) -> Vec<Tool> {
        TOOLS.iter().map(|(a, description)| a.tool(description)).collect()
    }
    fn references(&self) -> &'static [&'static str] {
        &["document", "page", "selection"]
    }
    fn reference(&self, name: &str) -> Option<Value> {
        let (i, id) = self.app.active_ids()?;
        let doc = self.app.session.get(id)?;
        let view = &self.app.views[i];
        let n = view.current();
        match name {
            "document" => Some(
                json!({"name":doc.name,"pages":doc.info.pages.len(),"currentPage":n+1,"copyAllowed":doc.allows_copying(),"assembleAllowed":doc.allows_assembly()}),
            ),
            "page" => doc.info.pages.get(n).map(|p| {
                let mut page = json!({"page":n+1,"width":p.width,"height":p.height,"crop":p.crop,"rotate":p.rotation});
                if doc.allows_copying() {
                    page["label"] = json!(p.label);
                }
                page
            }),
            "selection" if doc.allows_copying() => Some(json!({"pages":view.target_pages().into_iter().take(128).map(|n|n+1).collect::<Vec<_>>(),
                "annotation":view.session.comments.primary().map(|(p,i)|json!({"page":p+1,"index":i})),
                "text":view.selected_text().map(|t|t.chars().take(8192).collect::<String>())})),
            _ => None,
        }
    }
    fn call(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        if self.app.modal_open() {
            return Err("Finish the open PDF dialog first".into());
        }
        let (a, _) = TOOLS.iter().find(|(a, _)| a.id.replace('.', "_") == name).ok_or("Unknown PDF tool")?;
        a.validate(args)?;
        let (view, id) = self.app.active_ids().ok_or("No PDF is active")?;
        if self.app.has_unsaved_typing(view) && !matches!(a.id, "pdf.overview" | "page.read" | "page.comments" | "bookmark.list") {
            return Err("Finish or cancel the active PDF text edit first".into());
        }
        let doc = self.app.session.get(id).ok_or("The document closed")?;
        if a.id == "pdf.overview" {
            return self.reference("document").ok_or_else(|| "No active PDF".into());
        }
        if a.id == "bookmark.list" {
            doc.check_copying().map_err(|e| e.to_string())?;
            let start = args["start"].as_u64().unwrap_or(0) as usize;
            let b = self.app.session.bookmark_page(id, start, 32).ok_or("No bookmarks available")?;
            let rows = b.rows.iter().map(|r| json!({"title":r.title,"path":r.path,"page":r.page.map(|p|p+1)})).collect::<Vec<_>>();
            return Ok(json!({"bookmarks":rows,"next":b.next,"truncated":b.truncated}));
        }
        let page = args["page"].as_u64().and_then(|i| usize::try_from(i).ok()).and_then(|i| i.checked_sub(1)).ok_or("Pages start at 1")?;
        let info = doc.info.pages.get(page).ok_or("Page out of range")?;
        let start = args["start"].as_u64().unwrap_or(0) as usize;
        let get_text = || args["text"].as_str().ok_or("Missing text").map(str::to_owned);
        let index = args["index"].as_u64().unwrap_or(0) as usize;
        let edit = match a.id {
            "page.read" => {
                doc.check_copying().map_err(|e| e.to_string())?;
                let text = if let Some(cached) = self.app.views[view].session.texts.get(&page) {
                    cached.plain_text()
                } else {
                    let source = doc.export_source();
                    pdfcraft_render::PageRenderer::new(source.bytes, source.config).filtered_text(page, Default::default())?.plain_text()
                };
                let rows = text.lines().skip(start).take(32).map(|s| s.chars().take(2048).collect::<String>()).collect::<Vec<_>>();
                let total = text.lines().count();
                return Ok(
                    json!({"page":page+1,"crop":info.crop,"rotation":info.rotation,"lines":rows,"totalLines":total,"next":(start.saturating_add(32)<total).then_some(start.saturating_add(32))}),
                );
            }
            "page.comments" => {
                doc.check_copying().map_err(|e| e.to_string())?;
                let items=doc.info.annotations.iter().filter(|a|a.page==page).skip(start).take(32).map(|a|json!({
                    "index":a.index,"kind":a.subtype,"author":a.author,"rect":a.rect,"contents":a.contents.as_deref().map(|s|s.chars().take(2048).collect::<String>())
                })).collect::<Vec<_>>();
                return Ok(json!({"page":page+1,"comments":items}));
            }
            "comment.create" => {
                let x = args["x"].as_f64().ok_or("Expected x")?;
                let y = args["y"].as_f64().ok_or("Expected y")?;
                let [x0, y0, x1, y1] = info.crop.map(f64::from);
                if !(x0..=x1).contains(&x) || !(y0..=y1).contains(&y) {
                    return Err("Note falls outside the page crop box".into());
                }
                Edit::AddAnnotation(NewAnnotation {
                    page,
                    shape: Shape::Note { at: [x, y], icon: NoteIcon::Comment },
                    style: self.app.comment_prefs.style(CommentTool::Note),
                    contents: get_text()?,
                    author: self.app.comment_prefs.author.clone(),
                })
            }
            "comment.edit" => Edit::SetAnnotationContents { page, index, text: get_text()? },
            "comment.reply" => Edit::ReplyToAnnotation { page, index, text: get_text()?, author: self.app.comment_prefs.author.clone() },
            "bookmark.add" => Edit::AddBookmark {
                parent: vec![],
                index: doc.info.outline.len(),
                title: args["title"].as_str().ok_or("Missing title")?.into(),
                page,
                left: None,
                top: None,
            },
            "page.rotate" => {
                let degrees = args["degrees"].as_i64().ok_or("Expected integer degrees")?;
                if !matches!(degrees, 90 | 180 | 270) {
                    return Err("Use 90, 180 or 270 degrees clockwise".into());
                }
                Edit::RotatePages { pages: vec![page], degrees }
            }
            "page.duplicate" => Edit::DuplicatePages { pages: vec![page], at: Some(page + 1) },
            "page.move" => {
                let before = args["before"]
                    .as_u64()
                    .and_then(|i| usize::try_from(i).ok())
                    .and_then(|i| i.checked_sub(1))
                    .filter(|i| *i <= doc.info.pages.len())
                    .ok_or("Invalid destination page")?;
                // The engine expects an insertion index after taking out the moving page.
                let to = before - usize::from(page < before);
                Edit::MovePages { pages: vec![page], to }
            }
            _ => return Err("Unknown PDF operation".into()),
        };
        if self.app.apply_edit(&self.ctx, edit) {
            Ok(json!({"applied":true,"page":page+1}))
        } else {
            Err("PdfCraft refused the edit; check the document permissions and current selection".into())
        }
    }
}
