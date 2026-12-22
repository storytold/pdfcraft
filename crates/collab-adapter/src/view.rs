//! A document's merge-class projection, as a replica sees it.
//!
//! The view is what a session shows of its document: the pages a structural change may address,
//! the comments and form fields a merge-class change may address, the outline and the document
//! entries. It holds every object the file has, including the ones a PDF from a stranger carries:
//! the adapter never diffs content away (adapters.md §4).

use pdfcraft_engine::Document;

use crate::schema::MAX_OUTLINE_DEPTH;

/// A page: its position, its label and what a structural change addresses it by.
#[derive(Clone, Debug, PartialEq)]
pub struct PageNode {
    /// 0-based position in the page tree.
    pub index: usize,
    /// `/PageLabels`, falling back to the 1-based page number.
    pub label: String,
    /// Displayed size in points, after `/Rotate`.
    pub width: f32,
    pub height: f32,
    /// Clockwise rotation in degrees (0, 90, 180, 270).
    pub rotation: u16,
}

/// A comment: addressed by `/NM` (ADR-0002), never by an index.
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotationNode {
    /// `/NM`; `None` on a comment the file never named, which a session cannot address.
    pub name: Option<String>,
    /// 0-based page of the comment.
    pub page: usize,
    /// Index in the page's `/Annots`, the address an engine edit takes.
    pub index: usize,
    /// `/Subtype`, as written (`Text`, `Highlight`, …).
    pub subtype: String,
    pub contents: Option<String>,
    pub author: Option<String>,
    /// `/Rect` in PDF user space.
    pub rect: [f32; 4],
    /// `/C`, the comment's colour.
    pub color: Option<[f32; 3]>,
    /// `/QuadPoints`, one 8-number quadrilateral each.
    pub quads: Vec<[f64; 8]>,
    /// `/State` of a status reply.
    pub state: Option<String>,
    /// `/NM` of the comment this one replies to (`/IRT`).
    pub in_reply_to: Option<String>,
}

impl AnnotationNode {
    /// Whether this is a reply rather than a comment of its own.
    pub fn is_reply(&self) -> bool {
        self.in_reply_to.is_some()
    }
}

/// A form field: the node a `field.set_value` addresses.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldNode {
    /// Fully qualified name (`parent.child`).
    pub name: String,
    /// The kind, as the inspector names it (`Text`, `CheckBox`, …).
    pub kind: String,
    /// The value as one string (a check box's on state, a choice's first export value).
    pub value: Option<String>,
    /// The page of its first widget.
    pub page: Option<usize>,
}

/// A bookmark.
#[derive(Clone, Debug, PartialEq)]
pub struct OutlineNode {
    /// Its position among siblings, from the top level down.
    pub path: Vec<usize>,
    pub title: String,
    /// The page it goes to; `None` for a bookmark with a non-page action.
    pub page: Option<usize>,
    pub depth: usize,
}

/// A document's merge-class view.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PdfView {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    pub pdf_version: String,
    pub pages: Vec<PageNode>,
    pub annotations: Vec<AnnotationNode>,
    pub fields: Vec<FieldNode>,
    pub outline: Vec<OutlineNode>,
}

impl PdfView {
    /// Project an open document.
    pub fn of(document: &Document) -> Self {
        let info = &document.info;
        let pages = info
            .pages
            .iter()
            .enumerate()
            .map(|(index, page)| PageNode { index, label: page.label.clone(), width: page.width, height: page.height, rotation: page.rotation })
            .collect();
        let annotations = info
            .annotations
            .iter()
            .map(|annotation| AnnotationNode {
                name: annotation.name.clone(),
                page: annotation.page,
                index: annotation.index,
                subtype: annotation.subtype.clone(),
                contents: annotation.contents.clone(),
                author: annotation.author.clone(),
                rect: annotation.rect,
                color: annotation.color,
                quads: annotation.quads.iter().map(|quad| quad.map(f64::from)).collect(),
                state: annotation.state.clone(),
                in_reply_to: annotation.in_reply_to.clone(),
            })
            .collect();
        let fields = info
            .fields
            .iter()
            .map(|field| FieldNode { name: field.name.clone(), kind: format!("{:?}", field.kind), value: field.value.clone(), page: field.page })
            .collect();
        let mut outline = Vec::new();
        walk(&info.outline, &mut Vec::new(), &mut outline);
        Self {
            title: info.title.clone(),
            author: info.author.clone(),
            subject: info.subject.clone(),
            keywords: info.keywords.clone(),
            pdf_version: info.pdf_version.clone(),
            pages,
            annotations,
            fields,
            outline,
        }
    }

    /// The page at `index`.
    pub fn page(&self, index: usize) -> Option<&PageNode> {
        self.pages.get(index)
    }

    /// The comment named `name`.
    pub fn annotation(&self, name: &str) -> Option<&AnnotationNode> {
        self.annotations.iter().find(|annotation| annotation.name.as_deref() == Some(name))
    }

    /// The comment at `index` in `page`'s `/Annots`, the address an engine edit takes.
    pub fn annotation_at(&self, page: usize, index: usize) -> Option<&AnnotationNode> {
        self.annotations.iter().find(|annotation| annotation.page == page && annotation.index == index)
    }

    /// The form field named `name`.
    pub fn field(&self, name: &str) -> Option<&FieldNode> {
        self.fields.iter().find(|field| field.name == name)
    }

    /// Every `/NM` in the view, in the order the file lists the comments.
    pub fn annotation_names(&self) -> Vec<String> {
        self.annotations.iter().filter_map(|annotation| annotation.name.clone()).collect()
    }
}

/// Walk the outline into paths. The reader bounds how deep a file's outline is read; the adapter
/// still stops at the model's own depth so a hostile tree cannot deepen the view.
fn walk(items: &[pdfcraft_render::OutlineItem], path: &mut Vec<usize>, out: &mut Vec<OutlineNode>) {
    if path.len() >= MAX_OUTLINE_DEPTH {
        return;
    }
    for (index, item) in items.iter().enumerate() {
        path.push(index);
        out.push(OutlineNode { path: path.clone(), title: item.title.clone(), page: item.page, depth: path.len() - 1 });
        walk(&item.children, path, out);
        path.pop();
    }
}
