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

/// Deleting a layer takes it out of the session's layer list, and undo brings it back; a merge
/// leaves the one layer.
#[test]
fn deleting_and_merging_layers_change_the_session_layer_list_and_undo() {
    let (mut s, id) = open(two_layers("", ""));
    s.apply(id, Edit::DeleteLayer { layers: vec![(4, 0)], remove_content: false }).unwrap();
    assert_eq!(s.get(id).unwrap().info.layers.len(), 1);
    s.undo(id).unwrap();
    assert_eq!(s.get(id).unwrap().info.layers.len(), 2);
    s.apply(id, Edit::MergeLayers { target: (4, 0), merged: vec![(5, 0)] }).unwrap();
    assert_eq!(s.get(id).unwrap().info.layers.len(), 1);
    assert!(s.apply(id, Edit::MergeLayers { target: (4, 0), merged: vec![(4, 0)] }).is_err(), "nothing to merge is refused");
}

/// Deleting or merging layers takes comments off a layer or out of the pages, so it needs the
/// comments permission as well as the content one (Table 22, bits 4 and 6).
#[test]
fn deleting_or_merging_layers_needs_the_comments_permission() {
    use crate::{EditError, edit::check_permission};
    let delete = Edit::DeleteLayer { layers: vec![(4, 0)], remove_content: false };
    let merge = Edit::MergeLayers { target: (4, 0), merged: vec![(5, 0)] };
    let batch = Edit::Batch { edits: vec![delete.clone()], label: String::new() };
    let modify_only = pdfcraft_cos::Permissions { bits: 8, owner: false, revision: 3 };
    let both = pdfcraft_cos::Permissions { bits: 8 | 32, owner: false, revision: 3 };
    let neither = pdfcraft_cos::Permissions { bits: 0, owner: false, revision: 3 };
    for edit in [&delete, &merge, &batch] {
        assert_eq!(check_permission(edit, &modify_only), Err(EditError::NotPermitted("comments")));
        assert_eq!(check_permission(edit, &neither), Err(EditError::NotPermitted("changes to the document")));
        assert_eq!(check_permission(edit, &both), Ok(()));
    }
}

/// Two layers called alike, the second hidden: undoing the deletion of the first, or its merge
/// into the second, brings the first back and leaves the second hidden. Their numbers are
/// unchanged, so this is no renumbering to follow by name.
#[test]
fn undoing_a_delete_or_merge_keeps_each_same_named_layer_its_own_visibility() {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [4 0 R 5 0 R] /D << /Order [4 0 R 5 0 R] >> >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /OCG /Name (Walls) >>")
        .obj("<< /Type /OCG /Name (Walls) >>")
        .build();
    let (mut s, id) = open(pdf);
    s.set_layer_visible(id, 1, false);
    for edit in [Edit::DeleteLayer { layers: vec![(4, 0)], remove_content: false }, Edit::MergeLayers { target: (5, 0), merged: vec![(4, 0)] }] {
        s.apply(id, edit).unwrap();
        s.undo(id).unwrap();
        let d = s.get(id).unwrap();
        assert_eq!(d.info.layers.iter().map(|l| (l.id, l.visible)).collect::<Vec<_>>(), [((4, 0), true), ((5, 0), false)]);
        assert!(d.config.layers.contains(&(5, 0, false)) && !d.config.layers.contains(&(4, 0, false)), "{:?}", d.config.layers);
    }
}

/// Undoing a batch that changed a layer's default and added another layer shows the restored
/// default, as undoing the property edit alone does.
#[test]
fn undoing_a_batch_that_also_adds_a_layer_restores_the_default_shown() {
    let (mut s, id) = open(two_layers("", ""));
    // Hiding the second layer makes the renderer carry per-layer states, so the first layer's must be in them.
    s.set_layer_visible(id, 1, false);
    let hide = Edit::SetLayerProperties { layers: vec![(4, 0)], edit: LayerEdit { visible: Some(false), ..LayerEdit::default() } };
    let add = Edit::AddLayer { name: "Roof".into(), edit: LayerEdit::default() };
    s.apply(id, Edit::Batch { label: "layers".into(), edits: vec![hide, add] }).unwrap();
    assert!(!s.get(id).unwrap().info.layers[0].visible);
    s.undo(id).unwrap();
    let d = s.get(id).unwrap();
    assert_eq!((d.info.layers[0].visible, d.info.layers[0].initial), (true, true));
    let shown: Vec<_> = d.config.layers.iter().map(|l| (l.0, l.1, l.2)).collect();
    assert!(shown.contains(&(4, 0, true)) && !shown.contains(&(4, 0, false)), "{shown:?}");
}

/// A layer hidden and then deleted comes back hidden when the deletion is undone, and stays so
/// through redo and a second undo.
#[test]
fn undoing_a_delete_brings_the_layer_back_with_the_view_it_had() {
    let (mut s, id) = open(two_layers("", ""));
    s.set_layer_visible(id, 0, false);
    s.apply(id, Edit::DeleteLayer { layers: vec![(4, 0)], remove_content: false }).unwrap();
    for _ in 0..2 {
        s.undo(id).unwrap();
        let d = s.get(id).unwrap();
        assert_eq!(d.info.layers.iter().map(|l| (l.id, l.visible)).collect::<Vec<_>>(), [((4, 0), false), ((5, 0), true)]);
        s.redo(id).unwrap();
    }
}

/// After a full save renumbers the objects, undo and redo follow the layers by name: the one the
/// user hid stays the hidden one, whatever numbers the old graph gave the layers.
#[test]
fn undo_and_redo_after_a_full_save_keep_each_layers_visibility() {
    let original = two_layers("", "");
    let (mut s, id) = open(original.clone());
    s.apply(id, Edit::DeleteLayer { layers: vec![(4, 0)], remove_content: false }).unwrap();
    s.set_layer_visible(id, 0, false);
    let saved = s.save_full_bytes(id).unwrap();
    assert!(!saved.starts_with(&original), "a full save rewrites the file, so the history stands on an earlier one");
    s.mark_saved(id, saved, None).unwrap();
    for _ in 0..2 {
        s.undo(id).unwrap();
        let d = s.get(id).unwrap();
        let hidden: Vec<_> = d.info.layers.iter().filter(|l| !l.visible).map(|l| l.name.clone()).collect();
        assert_eq!(hidden, ["Doors"], "{:?}", d.info.layers.iter().map(|l| (l.id, &l.name, l.visible)).collect::<Vec<_>>());
        s.redo(id).unwrap();
        let d = s.get(id).unwrap();
        let hidden: Vec<_> = d.info.layers.iter().filter(|l| !l.visible).map(|l| l.name.clone()).collect();
        assert_eq!(hidden, ["Doors"]);
    }
}

/// A hidden layer is deleted and the deletion undone; its default is then edited twice. The layer
/// shows the default it was last given, not the view kept for it while it was away.
#[test]
fn a_layer_back_from_a_delete_shows_a_default_edited_afterwards() {
    let (mut s, id) = open(two_layers("", ""));
    s.set_layer_visible(id, 0, false);
    s.apply(id, Edit::DeleteLayer { layers: vec![(4, 0)], remove_content: false }).unwrap();
    s.undo(id).unwrap();
    for shown in [false, true] {
        let edit = LayerEdit { visible: Some(shown), ..LayerEdit::default() };
        s.apply(id, Edit::SetLayerProperties { layers: vec![(4, 0)], edit }).unwrap();
    }
    let d = s.get(id).unwrap();
    assert_eq!((d.info.layers[0].visible, d.info.layers[0].initial), (true, true));
    assert!(!d.config.layers.contains(&(4, 0, false)), "{:?}", d.config.layers);
}
