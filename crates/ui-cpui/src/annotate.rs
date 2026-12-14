//! Comments: what each tool puts on a page, what the Comments panel does with them, and the
//! redaction marks, which are comments of their own.

use cpui::Ui;
use pdfcraft_engine::{Edit, LineEnding, Markup, NewAnnotation, NoteIcon, OverlayLook, Shape, Style, rect_quad};

use crate::app::Shell;
use crate::canvas::Tool;
use crate::dialogs::PromptThen;
use crate::panels::Panel;
use crate::text::{fill, tr};
use crate::tools::{apply, author, user_point, user_rect};

/// What a tool left on a page, waiting for the shell to turn it into a comment. The page view
/// can neither apply an edit nor open a dialog, so it leaves this for the shell.
#[derive(Clone, Debug)]
pub struct Draft {
    pub tool: Tool,
    pub page: usize,
    /// Where the pointer went down and up, in the page's view space.
    pub from: (f32, f32),
    pub to: (f32, f32),
    /// The ink stroke, in view space.
    pub ink: Vec<(f32, f32)>,
    /// The quads of the selected text, in user space, for the markup tools.
    pub quads: Vec<[f64; 8]>,
    /// The selected text.
    pub text: String,
}

impl Draft {
    /// A draft that only has a place on a page.
    pub fn at(tool: Tool, page: usize, from: (f32, f32), to: (f32, f32)) -> Draft {
        Draft { tool, page, from, to, ink: Vec::new(), quads: Vec::new(), text: String::new() }
    }
}

/// Turns what a tool left on a page into a comment.
pub fn finish(shell: &mut Shell, draft: Draft) {
    let Some(info) = shell.active_doc().and_then(|doc| doc.info.pages.get(draft.page)).cloned() else { return };
    let page = draft.page;
    let rect = user_rect(&info, [draft.from.0, draft.from.1, draft.to.0, draft.to.1]);
    match draft.tool {
        Tool::Note => shell.prompt(tr("Sticky note"), tr("Note"), "", PromptThen::Note { page, at: [rect[0], rect[3]] }),
        Tool::TextBox => shell.prompt(tr("Text box"), tr("Text"), "", PromptThen::TextBox { page, rect }),
        Tool::Ink => {
            if draft.ink.len() > 1 {
                let strokes = vec![draft.ink.iter().map(|&(x, y)| user_point(&info, x, y)).collect()];
                add(shell, page, Shape::Ink { strokes }, String::new());
            }
        }
        Tool::Line | Tool::Arrow => {
            let end = if draft.tool == Tool::Arrow { LineEnding::OpenArrow } else { LineEnding::None };
            let from = user_point(&info, draft.from.0, draft.from.1);
            let to = user_point(&info, draft.to.0, draft.to.1);
            add(shell, page, Shape::Line { from, to, start: LineEnding::None, end }, String::new());
        }
        Tool::Square => {
            add(shell, page, Shape::Rectangle { rect }, String::new());
        }
        Tool::Circle => {
            add(shell, page, Shape::Oval { rect }, String::new());
        }
        Tool::Redact => {
            let shape = Shape::Redact { quads: vec![rect_quad(rect)], overlay: String::new(), look: OverlayLook::default() };
            add(shell, page, shape, String::new());
        }
        Tool::Highlight | Tool::Underline | Tool::Strikeout | Tool::Squiggly => {
            if draft.quads.is_empty() {
                shell.say(tr("Select the text to mark first"));
                return;
            }
            let kind = match draft.tool {
                Tool::Underline => Markup::Underline,
                Tool::Strikeout => Markup::StrikeOut,
                Tool::Squiggly => Markup::Squiggly,
                _ => Markup::Highlight,
            };
            add(shell, page, Shape::TextMarkup { kind, quads: draft.quads }, draft.text);
        }
        Tool::Select | Tool::Hand => {}
    }
}

/// What a prompt of this module was answered with; false for the prompts of other modules.
pub fn answered(shell: &mut Shell, then: PromptThen, text: String) -> bool {
    match then {
        PromptThen::Note { page, at } => add(shell, page, Shape::Note { at, icon: NoteIcon::Comment }, text),
        PromptThen::TextBox { page, rect } => add(shell, page, Shape::TextBox { rect, font_size: 12.0 }, text),
        PromptThen::CommentText { page, index } => apply(shell, Edit::SetAnnotationContents { page, index, text }),
        PromptThen::CommentReply { page, index } => apply(shell, Edit::ReplyToAnnotation { page, index, text, author: author(shell) }),
    }
}

/// Adds a comment to a page, in the style its shape asks for.
fn add(shell: &mut Shell, page: usize, shape: Shape, contents: String) -> bool {
    let style = Style::default_for(&shape);
    let edit = Edit::AddAnnotation(NewAnnotation { page, shape, style, contents, author: author(shell) });
    apply(shell, edit)
}

/// The commands this module runs; false for the ones it leaves to others.
pub fn run(shell: &mut Shell, id: &str, _ui: &mut Ui<'_>) -> bool {
    let tool = match id {
        "comment.note" => Tool::Note,
        "comment.freetext" => Tool::TextBox,
        "comment.highlight" => Tool::Highlight,
        "comment.underline" => Tool::Underline,
        "comment.strikeout" => Tool::Strikeout,
        "comment.squiggly" => Tool::Squiggly,
        "comment.ink" => Tool::Ink,
        "comment.line" => Tool::Line,
        "comment.arrow" => Tool::Arrow,
        "comment.square" => Tool::Square,
        "comment.circle" => Tool::Circle,
        "redact.mark" => Tool::Redact,
        "comment.list" => {
            shell.show_panel(Panel::Comments);
            return true;
        }
        "comment.hide_all" => {
            let Some(id) = shell.active_id() else { return true };
            let hidden = shell.session.get(id).is_some_and(|doc| doc.comments_hidden());
            shell.session.set_hide_comments(id, !hidden);
            shell.say(if hidden { tr("Comments shown") } else { tr("Comments hidden") });
            return true;
        }
        "comment.flatten" => return apply(shell, Edit::Flatten { comments: true, fields: false }),
        "redact.apply" => return apply(shell, Edit::ApplyRedactions { pages: None }),
        "redact.clear" => return apply(shell, Edit::ClearRedactions),
        _ => return false,
    };
    shell.set_tool(tool);
    true
}

/// What the Comments panel was asked to do.
enum Action {
    Edit(usize, usize, String),
    Reply(usize, usize),
    Delete(usize, usize),
}

/// The Comments panel: every comment of the document, and what can be done to it. Returns
/// whether it drew the panel it was asked for.
pub fn panel(shell: &mut Shell, ui: &mut Ui<'_>, panel: Panel) -> bool {
    if panel != Panel::Comments {
        return false;
    }
    let Some(doc) = shell.active_doc() else { return true };
    let rows: Vec<(usize, usize, String, String, bool)> = doc
        .info
        .annotations
        .iter()
        .map(|note| {
            let who = note.author.clone().unwrap_or_else(|| tr("Unknown").to_string());
            let what = note.contents.clone().filter(|text| !text.is_empty()).unwrap_or_else(|| note.subtype.clone());
            (note.page, note.index, who, what, doc.annotation_deletable(note.page, note.index))
        })
        .collect();
    let mut action: Option<Action> = None;
    let mut go = None;
    ui.list(rows.len()).row_height(56.0).fill().show(|ui, row| {
        let (page, index, who, what, deletable) = &rows[row];
        ui.column().w_fill().h_fill().px(6.0).py(2.0).gap(2.0).children(|ui| {
            if ui.button(fill("{}: {}", &[who, what])).small().ghost().w_fill().tooltip(fill("Page {}", &[&(*page + 1)])).clicked() {
                go = Some(*page);
            }
            ui.row().w_fill().gap(4.0).children(|ui| {
                if ui.button(tr("Edit")).small().ghost().clicked() {
                    action = Some(Action::Edit(*page, *index, what.clone()));
                }
                if ui.button(tr("Reply")).small().ghost().clicked() {
                    action = Some(Action::Reply(*page, *index));
                }
                if ui.button(tr("Delete")).small().ghost().disabled(!deletable).clicked() {
                    action = Some(Action::Delete(*page, *index));
                }
            });
        });
    });
    if rows.is_empty() {
        ui.row().w_fill().px(6.0).children(|ui| {
            ui.text(tr("No comments in this document.")).muted();
        });
    }
    if let Some(page) = go {
        shell.go_to_page(page);
    }
    match action {
        Some(Action::Edit(page, index, text)) => shell.prompt(tr("Edit comment"), tr("Text"), &text, PromptThen::CommentText { page, index }),
        Some(Action::Reply(page, index)) => shell.prompt(tr("Reply"), tr("Reply"), "", PromptThen::CommentReply { page, index }),
        Some(Action::Delete(page, index)) => {
            apply(shell, Edit::DeleteAnnotation { page, index });
        }
        None => {}
    }
    true
}
