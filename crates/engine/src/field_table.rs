//! Prepare a form ▸ Text field table: one undoable edit adding a [`FieldTable`]'s cells as text
//! fields. The table is laid out and named in `pdfcraft_forms::table`; this maps its cells from
//! view space onto the page and refuses, before anything is added, what `add_field` would refuse.

pub use pdfcraft_forms::table::*;

use pdfcraft_forms::MIN_FIELD_SIDE;
use pdfcraft_render::PageInfo;

use crate::{Edit, FormField, NewField};

/// The edit's name in the history ("Undo Add text field table"), one of [`crate::BATCH_LABELS`].
pub const LABEL: &str = "Add text field table";

/// The history entry for a grid copied from an existing field.
pub const COPY_LABEL: &str = "Copy field into grid";

/// The edit adding `table`'s cells to `page` (0-based, shown as `info`) of a document whose
/// fields are `form`. Refused, with nothing added, when a cell would be too small on the page or
/// its name can't be used.
pub fn edit(table: &FieldTable, page: usize, info: &PageInfo, form: &[FormField]) -> Result<Edit, TableError> {
    edit_with_quadding(table, page, info, form, None)
}

/// The same table edit, with an explicit initial alignment for its new text fields when given.
pub fn edit_with_quadding(table: &FieldTable, page: usize, info: &PageInfo, form: &[FormField], quadding: Option<i64>) -> Result<Edit, TableError> {
    let cells = table.cells_for(form.iter().map(|f| f.name.as_str()))?;
    // A page turned a quarter runs down the screen along user space's x.
    let sideways = matches!(info.rotation, 90 | 270);
    let mut edits = Vec::with_capacity(cells.len());
    for cell in cells {
        let [x0, y0, x1, y1] = cell.rect;
        let rect = info.view_rect_to_user([x0 as f32, y0 as f32, x1 as f32, y1 as f32]).map(f64::from);
        // A corner past `f32`'s range comes back infinite.
        if !rect.iter().all(|v| v.is_finite()) {
            return Err(TableError::Numbers);
        }
        // `add_field`'s own test, after the page's scale (`/UserUnit`) and rounding to `f32`.
        let (across, down) = if sideways { (rect[3] - rect[1], rect[2] - rect[0]) } else { (rect[2] - rect[0], rect[3] - rect[1]) };
        if down < MIN_FIELD_SIDE {
            return Err(TableError::RowsTooShort);
        }
        if across < MIN_FIELD_SIDE {
            return Err(TableError::ColumnTooNarrow);
        }
        edits.push(Edit::add_field(page, rect, NewField::Text { multiline: false }, Some(cell.name), quadding));
    }
    Ok(Edit::Batch { label: LABEL.to_owned(), edits })
}

/// Whether a grid can copy widget `widget` of `field`: `pdfcraft_forms::copy_field`'s own test
/// ([`pdfcraft_forms::copyable_widget`]), so the preview and the copy agree.
pub fn copyable(field: &FormField, widget: usize) -> bool {
    pdfcraft_forms::copyable_widget(field, widget).is_ok()
}

/// The edit laying `table` out as independent copies of widget `widget` of the field `source`,
/// one copy in each cell. Refused, with nothing added, for a field a grid can't copy
/// ([`copyable`]) and for whatever [`edit`] refuses.
pub fn copy_edit(table: &FieldTable, page: usize, info: &PageInfo, form: &[FormField], source: &str, widget: usize) -> Result<Edit, TableError> {
    if !form.iter().any(|f| f.name == source && copyable(f, widget)) {
        return Err(TableError::Uncopyable(source.to_owned()));
    }
    let batch = edit(table, page, info, form)?;
    Ok(match batch {
        Edit::Batch { edits, .. } => Edit::Batch {
            label: COPY_LABEL.to_owned(),
            edits: edits
                .into_iter()
                .map(|edit| match edit {
                    Edit::AddField { page, rect, name: Some(name), .. } => Edit::CopyField { source: source.to_owned(), widget, page, rect, name },
                    other => other,
                })
                .collect(),
        },
        other => other,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Session;

    fn page(width: f32, height: f32, crop: [f32; 4], rotation: u16) -> PageInfo {
        PageInfo { width, height, label: "1".into(), crop, rotation }
    }

    fn grid(rect: [f64; 4], rows: usize, patterns: &[&str]) -> FieldTable {
        let mut t = FieldTable::new(rect, "unused");
        t.rows = rows;
        t.columns = patterns.iter().map(|p| TableColumn { pattern: (*p).to_owned(), width: 1.0 }).collect();
        t
    }

    #[test]
    fn a_table_is_added_and_undone_as_one_step() {
        let mut s = Session::new();
        let bytes = s.create_blank(300.0, 400.0, 1).unwrap();
        let id = s.open("t.pdf", None, bytes, None).unwrap();
        // 200 × 100 points from (50, 40) down the page as displayed: two rows of two.
        let table = grid([50.0, 40.0, 250.0, 140.0], 2, &["desc_N", "price_N"]);
        let add = |s: &Session| {
            let doc = s.get(id).unwrap();
            edit(&table, 0, &doc.info.pages[0], &doc.form)
        };
        s.apply(id, add(&s).unwrap()).unwrap();
        let doc = s.get(id).unwrap();
        let rect = |name: &str| doc.form.iter().find(|f| f.name == name).map(|f| f.widgets[0].rect);
        // User space has y up: the first row is the higher one.
        assert_eq!(rect("desc_1"), Some([50.0, 310.0, 150.0, 360.0]));
        assert_eq!(rect("price_1"), Some([150.0, 310.0, 250.0, 360.0]));
        assert_eq!(rect("desc_2"), Some([50.0, 260.0, 150.0, 310.0]));
        assert_eq!(rect("price_2"), Some([150.0, 260.0, 250.0, 310.0]));
        // Laid out again over the same names, it is refused before anything is added.
        assert_eq!(add(&s).err(), Some(TableError::Taken("desc_1".into())));
        assert_eq!(s.undo(id).unwrap().to_string(), LABEL);
        assert!(s.get(id).unwrap().form.is_empty(), "one undo takes the whole table back");
    }

    #[test]
    fn a_grid_of_field_copies_is_one_undoable_edit() {
        let mut s = Session::new();
        let bytes = s.create_blank(300.0, 400.0, 1).unwrap();
        let id = s.open("copies.pdf", None, bytes, None).unwrap();
        s.apply(
            id,
            Edit::AddField { page: 0, rect: [30.0, 330.0, 130.0, 350.0], kind: NewField::Text { multiline: true }, name: Some("source".into()) },
        )
        .unwrap();
        let table = grid([30.0, 100.0, 230.0, 180.0], 2, &["a_N", "b_N"]);
        let doc = s.get(id).unwrap();
        let edit = copy_edit(&table, 0, &doc.info.pages[0], &doc.form, "source", 0).unwrap();
        s.apply(id, edit).unwrap();
        let form = &s.get(id).unwrap().form;
        assert_eq!(form.len(), 5);
        for name in ["a_1", "b_1", "a_2", "b_2"] {
            assert!(form.iter().find(|f| f.name == name).unwrap().has(pdfcraft_forms::flags::MULTILINE));
        }
        assert_eq!(s.undo(id).unwrap().to_string(), COPY_LABEL);
        assert_eq!(s.get(id).unwrap().form.len(), 1);
    }

    #[test]
    fn a_grid_copies_a_check_box_only_when_its_widgets_export_one_value() {
        let mut s = Session::new();
        let bytes = s.create_blank(300.0, 400.0, 1).unwrap();
        let id = s.open("boxes.pdf", None, bytes, None).unwrap();
        s.apply(id, Edit::AddField { page: 0, rect: [30.0, 330.0, 50.0, 350.0], kind: NewField::CheckBox, name: Some("box".into()) }).unwrap();
        let doc = s.get(id).unwrap();
        let table = grid([30.0, 100.0, 230.0, 180.0], 2, &["a_N"]);
        assert!(copy_edit(&table, 0, &doc.info.pages[0], &doc.form, "box", 0).is_ok());
        // The same box as two widgets with an export value each (`/Opt`), as the forms layer reads it.
        let mut form = doc.form.to_vec();
        let boxes = form.iter_mut().find(|f| f.name == "box").unwrap();
        boxes.widgets.push(boxes.widgets[0].clone());
        boxes.options = vec![("Yes".into(), "Yes".into()), ("No".into(), "No".into())];
        let refused = copy_edit(&table, 0, &doc.info.pages[0], &form, "box", 0);
        assert_eq!(refused.err(), Some(TableError::Uncopyable("box".into())), "the preview can't call it valid");
        // One export value from every widget is a box a grid copies, `/Opt` or not.
        let boxes = form.iter_mut().find(|f| f.name == "box").unwrap();
        boxes.options = vec![("Yes".into(), "Yes".into()); 2];
        assert!(copy_edit(&table, 0, &doc.info.pages[0], &form, "box", 0).is_ok());
        // Different on states without `/Opt` are different export values.
        let boxes = form.iter_mut().find(|f| f.name == "box").unwrap();
        boxes.options.clear();
        boxes.widgets[1].on_state = Some("Other".into());
        let refused = copy_edit(&table, 0, &doc.info.pages[0], &form, "box", 0);
        assert_eq!(refused.err(), Some(TableError::Uncopyable("box".into())));
    }

    #[test]
    fn rows_run_down_a_turned_page_as_it_is_shown() {
        let mut s = Session::new();
        let bytes = s.create_blank(300.0, 400.0, 1).unwrap();
        let id = s.open("t.pdf", None, bytes, None).unwrap();
        s.apply(id, Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
        let doc = s.get(id).unwrap();
        let info = doc.info.pages[0].clone();
        assert_eq!((info.rotation, info.width, info.height), (90, 400.0, 300.0));
        let table = grid([40.0, 30.0, 240.0, 130.0], 2, &["a_N", "b_N"]);
        s.apply(id, edit(&table, 0, &info, &doc.form).unwrap()).unwrap();
        // Each field, taken back to the page as shown, is where its cell was laid out.
        let doc = s.get(id).unwrap();
        for cell in table.cells().unwrap() {
            let r = doc.form.iter().find(|f| f.name == cell.name).unwrap().widgets[0].rect;
            let (a, b) = (info.user_to_view(r[0] as f32, r[1] as f32), info.user_to_view(r[2] as f32, r[3] as f32));
            let shown = [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])].map(f64::from);
            assert!(shown.iter().zip(cell.rect).all(|(s, c)| (s - c).abs() < 1e-3), "{}: {shown:?} vs {:?}", cell.name, cell.rect);
        }
    }

    #[test]
    fn a_cell_too_small_on_the_page_is_refused_along_the_right_side() {
        // Half a point of user space for each point shown across, a whole one down: a quarter
        // turn puts "across" on user space's y.
        let info = page(200.0, 100.0, [0.0, 0.0, 100.0, 100.0], 90);
        let narrow = grid([0.0, 0.0, 12.0, 12.0], 2, &["a_N", "b_N"]);
        assert!(narrow.cells().is_ok(), "6 × 6 shown");
        assert_eq!(edit(&narrow, 0, &info, &[]).err(), Some(TableError::ColumnTooNarrow));
        let unturned = page(100.0, 200.0, [0.0, 0.0, 100.0, 100.0], 0);
        assert_eq!(edit(&narrow, 0, &unturned, &[]).err(), Some(TableError::RowsTooShort));
        let roomy = page(100.0, 100.0, [0.0, 0.0, 100.0, 100.0], 90);
        assert!(edit(&narrow, 0, &roomy, &[]).is_ok());
    }

    /// A corner finite as an `f64` but past `f32`'s range lays out, then comes back from the page's
    /// `f32` mapping infinite: one such corner leaves a side infinite, not NaN, and the cell used to
    /// pass, for `add_field` to refuse it once the edit was applied.
    #[test]
    fn a_table_past_the_pages_number_range_is_refused_before_anything_is_added() {
        let huge = grid([0.0, 0.0, 1e39, 100.0], 2, &["a_N"]);
        assert!(huge.cells().is_ok(), "finite as laid out");
        for rotation in [0, 90] {
            let info = page(300.0, 400.0, [0.0, 0.0, 300.0, 400.0], rotation);
            assert_eq!(edit(&huge, 0, &info, &[]).err(), Some(TableError::Numbers), "/Rotate {rotation}");
        }
    }
}
