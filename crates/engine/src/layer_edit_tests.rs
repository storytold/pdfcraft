//! Layer property edits as the session carries them: what the view shows afterwards, reading a
//! layer, and what printing does with a changed print state.

use std::sync::Arc;

use pdfcraft_layers::{LayerEdit, OutputState};
use pdfcraft_testkit::Pdf;

use crate::{Edit, Session};

/// One page and two layers, Walls (4 0 R) and Doors (5 0 R); `extra` is added to the default
/// configuration and `walls` to the Walls group.
fn two_layers(config: &str, walls: &str) -> Vec<u8> {
    Pdf::new()
        .obj(format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [4 0 R 5 0 R] /D << /Order [4 0 R 5 0 R] {config} >> >> >>"))
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>")
        .obj(format!("<< /Type /OCG /Name (Walls) {walls} >>"))
        .obj("<< /Type /OCG /Name (Doors) >>")
        .build()
}

fn open(bytes: Vec<u8>) -> (Session, crate::DocId) {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("layers.pdf", None, Arc::new(bytes), None).expect("opens");
    (s, id)
}

/// A layer's default edited: the layer shows the new default and the renderer follows, while the
/// view of the other layers stays as the user has it.
#[test]
fn changing_a_default_shows_the_new_default_and_keeps_the_other_layers_view() {
    let (mut s, id) = open(two_layers("", ""));
    s.set_layer_visible(id, 1, false);
    let edit = LayerEdit { visible: Some(false), ..LayerEdit::default() };
    s.apply(id, Edit::SetLayerProperties { layers: vec![(4, 0)], edit }).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!((d.info.layers[0].visible, d.info.layers[0].initial), (false, false), "shown as its new default");
    assert_eq!((d.info.layers[1].visible, d.info.layers[1].initial), (false, true), "the other layer keeps the user's view");
    assert!(d.config.layers.contains(&(4, 0, false)) && d.config.layers.contains(&(5, 0, false)), "{:?}", d.config.layers);
}

/// A default made by the View auto state is edited: the setting wins, so the layer shows it.
#[test]
fn a_default_set_over_the_view_auto_state_is_shown() {
    let (mut s, id) = open(two_layers("/AS [<< /Event /View /Category [/View] /OCGs [4 0 R] >>]", "/Usage << /View << /ViewState /OFF >> >>"));
    assert!(!s.get(id).unwrap().info.layers[0].visible);
    let edit = LayerEdit { visible: Some(true), ..LayerEdit::default() };
    s.apply(id, Edit::SetLayerProperties { layers: vec![(4, 0)], edit }).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!((d.info.layers[0].visible, d.info.layers[0].initial), (true, true));
    assert!(!d.config.layers.contains(&(4, 0, false)), "{:?}", d.config.layers);
}

/// Reading a layer is not a page operation, so a page tree the viewer and the object model read
/// differently does not refuse it.
#[test]
fn a_layer_is_read_though_the_page_tree_is_damaged() {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R] /D << /Order [6 0 R] >> >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 2 >>")
        .obj("<< /Parent 2 0 R /Kids [4 0 R 5 0 R] /Count 2 >>")
        .obj("<< /Type /Page /Parent 3 0 R /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 3 0 R /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /OCG /Name (Walls) >>")
        .build();
    let (mut s, id) = open(pdf);
    let edit = LayerEdit { locked: Some(true), ..LayerEdit::default() };
    s.apply(id, Edit::SetLayerProperties { layers: vec![(6, 0)], edit }).unwrap();
    let read = s.layer_properties(id, (6, 0)).expect("the read does not walk the page tree");
    assert!(read.locked);
}

/// What printing does with the layer after its print state is set, over the `/AS` entries and
/// usage the file already had.
fn prints(config: &str, state: OutputState) -> bool {
    let walls = "/Usage << /View << /ViewState /OFF >> >>";
    let (mut s, id) = open(two_layers(config, walls));
    let edit = LayerEdit { print: Some(state), ..LayerEdit::default() };
    s.apply(id, Edit::SetLayerProperties { layers: vec![(4, 0)], edit }).unwrap();
    let d = s.get(id).unwrap();
    let cos = &d.editor.as_ref().unwrap().cos;
    let states = crate::layers::print_layer_states(cos, &d.info.layers).expect("the layer has a print application");
    states.iter().find(|l| l.id == (4, 0)).unwrap().visible
}

#[test]
fn a_print_state_prints_the_layer_whatever_else_the_file_recommends() {
    let off = "/BaseState /OFF";
    let view = "/AS [<< /Event /Print /Category [/Print /View] /OCGs [4 0 R] >>]";
    let zoom = "/AS [<< /Event /Print /Category [/Zoom] /OCGs [4 0 R] >>]";
    assert!(prints(&format!("{off} {view}"), OutputState::Always), "a view state in a Print application does not hide it");
    assert!(!prints(zoom, OutputState::Never), "an application that does not read the print state does not stand for it");
    assert!(prints(&format!("{off} {zoom}"), OutputState::Always));
    assert!(!prints(view, OutputState::Never));
}

/// Folder and move edits: each is one undoable step that the panel's rows follow, a refused one
/// changes nothing, and a locked layer can be arranged.
#[test]
fn layer_folders_and_moves_are_single_undoable_edits() {
    let (mut s, id) = open(two_layers("/Locked [5 0 R]", ""));
    let original = s.get(id).unwrap().bytes.clone();
    s.apply(id, Edit::AddLayerFolder { label: "Group".into(), dest: crate::LayerDest::End }).unwrap();
    assert_eq!(s.get(id).unwrap().info.layer_order.len(), 3);
    s.apply(id, Edit::MoveLayerEntry { row: 1, dest: crate::LayerDest::EndOf(2) }).unwrap();
    let rows = &s.get(id).unwrap().info.layer_order;
    assert!(rows.iter().any(|r| r.depth == 1), "the locked layer is arranged into the folder: {rows:?}");
    assert!(s.layer_properties(id, (5, 0)).unwrap().locked, "and stays locked");
    let kept = s.get(id).unwrap().bytes.clone();
    let err = s.apply(id, Edit::RenameLayerFolder { row: 0, label: "x".into() }).unwrap_err();
    assert!(matches!(err, crate::EditError::LayerOrder(_)), "{err:?}");
    assert_eq!(s.get(id).unwrap().bytes, kept, "a refused edit changes nothing");
    s.apply(id, Edit::RemoveLayerFolder { row: 1 }).unwrap();
    assert_eq!(s.get(id).unwrap().info.layer_order.len(), 2);
    for _ in 0..3 {
        s.undo(id).unwrap();
    }
    assert_eq!(s.get(id).unwrap().bytes, original, "one undo per edit takes it all back");
}

#[test]
fn a_move_that_changes_nothing_is_no_undo_step_and_leaves_the_file_clean() {
    let (mut s, id) = open(two_layers("", ""));
    let original = s.get(id).unwrap().bytes.clone();
    s.apply(id, Edit::MoveLayerEntry { row: 0, dest: crate::LayerDest::Before(1) }).unwrap();
    assert!(!s.get(id).unwrap().dirty, "nothing changed, so the file is not dirty");
    s.apply(id, Edit::AddLayerFolder { label: "Group".into(), dest: crate::LayerDest::End }).unwrap();
    s.apply(id, Edit::MoveLayerEntry { row: 0, dest: crate::LayerDest::Before(0) }).unwrap();
    s.undo(id).unwrap();
    assert_eq!(s.get(id).unwrap().bytes, original, "one undo takes back the folder: the no-op move added no step");
}

/// A batch of moves is judged by what it left: moves that cancel out are no undo step and leave the
/// file clean, while one that moved anything is kept whole.
#[test]
fn a_batch_of_moves_that_changes_nothing_is_no_undo_step_and_leaves_the_file_clean() {
    use crate::LayerDest::{Before, End};
    let mv = |row, dest| Edit::MoveLayerEntry { row, dest };
    let (mut s, id) = open(two_layers("", ""));
    let original = s.get(id).unwrap().bytes.clone();
    s.apply(id, Edit::Batch { label: "arrange".into(), edits: vec![mv(0, Before(1))] }).unwrap();
    assert!(!s.get(id).unwrap().dirty, "a batch holding a move to the same place changed nothing");
    s.apply(id, Edit::Batch { label: "arrange".into(), edits: vec![mv(0, End), mv(1, Before(0))] }).unwrap();
    assert!(!s.get(id).unwrap().dirty, "a batch whose moves cancel out changed nothing");
    s.apply(id, Edit::Batch { label: "arrange".into(), edits: vec![mv(0, Before(1)), mv(0, End)] }).unwrap();
    assert!(s.get(id).unwrap().dirty, "a batch that moved a layer is kept");
    s.undo(id).unwrap();
    assert_eq!(s.get(id).unwrap().bytes, original, "the no-op batches added no undo step");
}

/// Undoing a batch that changed a layer's default and added another layer shows the restored
/// default, as undoing the property edit alone does.
#[test]
fn undoing_a_batch_that_also_adds_a_layer_restores_the_default_shown() {
    let (mut s, id) = open(two_layers("", ""));
    let hide = Edit::SetLayerProperties { layers: vec![(4, 0)], edit: LayerEdit { visible: Some(false), ..LayerEdit::default() } };
    let add = Edit::AddLayer { name: "Roof".into(), edit: LayerEdit::default() };
    s.apply(id, Edit::Batch { label: "layers".into(), edits: vec![hide, add] }).unwrap();
    assert!(!s.get(id).unwrap().info.layers[0].visible);
    s.undo(id).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!((d.info.layers[0].visible, d.info.layers[0].initial), (true, true));
    assert!(d.config.layers.is_empty() || d.config.layers.contains(&(4, 0, true)), "{:?}", d.config.layers);
}
