//! Folders and moving in the Layers panel's arrangement: each change reads back as the rows
//! asked for, keeps what the panel shows no row for, leaves layer state alone, and a damaged
//! arrangement is refused rather than guessed at.

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString};
use pdfcraft_layers::{
    Dest, MAX_LABEL_CHARS, OrderError, OrderItem, OrderRow, add_folder, move_entry, move_is_noop, order_rows, remove_folder, rename_folder,
};

/// A document with layers A, B, C, D and the given `/Order` (built from the layers) and `/Locked`.
fn build(order: impl FnOnce(&[ObjRef], &mut Document) -> Object, locked: &[usize]) -> (Document, Vec<ObjRef>) {
    let mut doc = Document::new_empty();
    let layers: Vec<ObjRef> = ["A", "B", "C", "D"]
        .iter()
        .map(|n| {
            let mut g = Dict::new();
            g.set("Type", Object::name("OCG"));
            g.set("Name", Object::String(PdfString::text(n)));
            doc.add(Object::Dict(g))
        })
        .collect();
    let refs: Vec<Object> = layers.iter().map(|r| Object::Ref(*r)).collect();
    let mut config = Dict::new();
    let order = order(&layers, &mut doc);
    if order != Object::Null {
        config.set("Order", order);
    }
    config.set("Locked", Object::Array(locked.iter().map(|i| Object::Ref(layers[*i])).collect()));
    let mut ocp = Dict::new();
    ocp.set("OCGs", Object::Array(refs));
    ocp.set("D", Object::Dict(config));
    let mut catalog = Dict::new();
    catalog.set("Type", Object::name("Catalog"));
    catalog.set("OCProperties", Object::Dict(ocp));
    let root = doc.add(Object::Dict(catalog));
    doc.trailer_mut().set("Root", Object::Ref(root));
    (doc, layers)
}

fn flat(layers: &[ObjRef], _: &mut Document) -> Object {
    Object::Array(layers.iter().map(|r| Object::Ref(*r)).collect())
}

fn text(s: &str) -> Object {
    Object::String(PdfString::text(s))
}

fn names(doc: &Document) -> Vec<String> {
    order_rows(doc)
        .unwrap()
        .iter()
        .map(|r| {
            let name = match &r.item {
                OrderItem::Folder(l) => format!("[{l}]"),
                OrderItem::Layer(o) => ["A", "B", "C", "D"][doc_index(doc, *o)].to_string(),
            };
            format!("{}{name}", "-".repeat(r.depth))
        })
        .collect()
}

fn doc_index(doc: &Document, layer: ObjRef) -> usize {
    let g = doc.get(layer);
    let name = g.as_dict().and_then(|d| d.get(b"Name")).and_then(|n| n.as_string().map(|s| s.to_text())).unwrap_or_default();
    ["A", "B", "C", "D"].iter().position(|n| *n == name).unwrap_or(0)
}

fn config(doc: &Document, key: &[u8]) -> Object {
    let catalog = doc.get(doc.root().unwrap());
    let ocp = doc.resolve(catalog.as_dict().unwrap().get(b"OCProperties").unwrap());
    let d = doc.resolve(ocp.as_dict().unwrap().get(b"D").unwrap());
    d.as_dict().unwrap().get(key).map_or(Object::Null, |o| Object::clone(&doc.resolve(o)))
}

#[test]
fn a_folder_is_added_renamed_and_removed() {
    let (mut doc, _) = build(flat, &[]);
    let out = add_folder(&mut doc, "Plumbing", Dest::Before(2)).unwrap();
    assert_eq!(out.row, 2);
    assert_eq!(names(&doc), ["A", "B", "[Plumbing]", "C", "D"]);
    rename_folder(&mut doc, 2, "Pipes").unwrap();
    assert_eq!(names(&doc), ["A", "B", "[Pipes]", "C", "D"]);
    move_entry(&mut doc, 3, Dest::EndOf(2)).unwrap();
    assert_eq!(names(&doc), ["A", "B", "[Pipes]", "-C", "D"]);
    remove_folder(&mut doc, 2).unwrap();
    assert_eq!(names(&doc), ["A", "B", "C", "D"], "what the folder held stays");
}

#[test]
fn a_layer_with_its_sublayers_or_a_folder_with_its_entries_moves_as_one() {
    let (mut doc, _) = build(flat, &[]);
    add_folder(&mut doc, "F", Dest::End).unwrap();
    move_entry(&mut doc, 0, Dest::EndOf(4)).unwrap();
    move_entry(&mut doc, 2, Dest::EndOf(3)).unwrap();
    assert_eq!(names(&doc), ["B", "C", "[F]", "-A", "-D"]);
    move_entry(&mut doc, 2, Dest::Before(0)).unwrap();
    assert_eq!(names(&doc), ["[F]", "-A", "-D", "B", "C"], "the folder takes its entries along");
}

#[test]
fn reordering_a_layer_changes_only_its_place() {
    let (mut doc, _) = build(flat, &[]);
    move_entry(&mut doc, 3, Dest::Before(0)).unwrap();
    assert_eq!(names(&doc), ["D", "A", "B", "C"]);
    move_entry(&mut doc, 0, Dest::End).unwrap();
    assert_eq!(names(&doc), ["A", "B", "C", "D"]);
    move_entry(&mut doc, 1, Dest::Before(1)).unwrap();
    assert_eq!(names(&doc), ["A", "B", "C", "D"], "before itself is no change");
}

#[test]
fn a_folder_cannot_move_into_itself() {
    let (mut doc, _) = build(flat, &[]);
    add_folder(&mut doc, "F", Dest::End).unwrap();
    move_entry(&mut doc, 0, Dest::EndOf(4)).unwrap();
    let before = names(&doc);
    assert_eq!(move_entry(&mut doc, 3, Dest::EndOf(3)), Err(OrderError::IntoItself));
    assert_eq!(move_entry(&mut doc, 3, Dest::Before(4)), Err(OrderError::IntoItself));
    assert_eq!(move_entry(&mut doc, 0, Dest::EndOf(1)), Err(OrderError::NotAFolder(1)));
    assert_eq!(names(&doc), before);
}

#[test]
fn locked_layers_can_be_arranged_and_stay_locked() {
    let (mut doc, layers) = build(flat, &[0, 2]);
    let locked = config(&doc, b"Locked");
    add_folder(&mut doc, "F", Dest::End).unwrap();
    move_entry(&mut doc, 0, Dest::EndOf(4)).unwrap();
    move_entry(&mut doc, 1, Dest::Before(0)).unwrap();
    assert_eq!(config(&doc, b"Locked"), locked);
    assert_eq!(config(&doc, b"Locked").as_array().unwrap().len(), 2);
    assert!(layers.len() == 4);
}

#[test]
fn entries_the_panel_shows_no_row_for_are_kept() {
    let (mut doc, layers) = build(
        |l, _| Object::Array(vec![Object::Int(7), Object::Ref(l[0]), text("stray"), Object::Ref(ObjRef::new(9999, 0)), Object::Ref(l[1])]),
        &[],
    );
    add_folder(&mut doc, "F", Dest::Before(1)).unwrap();
    move_entry(&mut doc, 0, Dest::End).unwrap();
    let kept = config(&doc, b"Order");
    let kept = kept.as_array().unwrap();
    assert!(kept.contains(&Object::Int(7)), "{kept:?}");
    assert!(kept.contains(&text("stray")), "{kept:?}");
    assert!(kept.iter().any(|o| o.as_ref() == Some(ObjRef::new(9999, 0))), "{kept:?}");
    assert!(kept.iter().any(|o| o.as_ref() == Some(layers[0])));
}

#[test]
fn a_file_with_no_arrangement_gets_one_listing_every_layer() {
    let (mut doc, _) = build(|_, _| Object::Null, &[]);
    add_folder(&mut doc, "F", Dest::End).unwrap();
    assert_eq!(names(&doc), ["A", "B", "C", "D", "[F]"]);
    let (mut doc, _) = build(|_, _| Object::Null, &[]);
    assert_eq!(remove_folder(&mut doc, 0), Err(OrderError::NoSuchRow(0)), "nothing to remove, nothing invented");
    assert_eq!(config(&doc, b"Order"), Object::Null);
}

#[test]
fn a_folder_kept_as_its_own_object_stays_that_object() {
    let (mut doc, layers) = build(
        |l, doc| {
            let inner = doc.add(Object::Array(vec![text("Shared"), Object::Ref(l[1]), Object::Ref(l[2])]));
            Object::Array(vec![Object::Ref(l[0]), Object::Ref(inner), Object::Ref(l[3])])
        },
        &[],
    );
    assert_eq!(names(&doc), ["A", "[Shared]", "-B", "-C", "D"]);
    move_entry(&mut doc, 4, Dest::EndOf(1)).unwrap();
    assert_eq!(names(&doc), ["A", "[Shared]", "-B", "-C", "-D"]);
    rename_folder(&mut doc, 1, "Renamed").unwrap();
    let order = config(&doc, b"Order");
    let Object::Ref(r) = order.as_array().unwrap()[1].clone() else { panic!("the folder stays an object of its own") };
    assert_eq!(doc.get(r).as_array().unwrap().len(), 4);
    assert!(layers.len() == 4);
}

#[test]
fn labels_are_checked() {
    let (mut doc, _) = build(flat, &[]);
    assert_eq!(add_folder(&mut doc, "", Dest::End), Err(OrderError::EmptyLabel));
    let long = "x".repeat(MAX_LABEL_CHARS + 1);
    assert_eq!(add_folder(&mut doc, &long, Dest::End), Err(OrderError::LabelTooLong));
    assert_eq!(rename_folder(&mut doc, 0, "n"), Err(OrderError::NotAFolder(0)));
    assert_eq!(rename_folder(&mut doc, 99, "n"), Err(OrderError::NoSuchRow(99)));
    assert_eq!(names(&doc), ["A", "B", "C", "D"]);
}

#[test]
fn a_damaged_arrangement_is_refused_and_left_alone() {
    // A folder array that contains itself.
    let (mut doc, _) = build(
        |l, doc| {
            let looped = doc.add(Object::Null);
            doc.set_existing(looped, Object::Array(vec![text("Loop"), Object::Ref(l[1]), Object::Ref(looped)])).unwrap();
            Object::Array(vec![Object::Ref(l[0]), Object::Ref(looped)])
        },
        &[],
    );
    assert!(matches!(add_folder(&mut doc, "F", Dest::End), Err(OrderError::NotEditable(_))));
    // The same array listed twice.
    let (mut doc, _) = build(
        |l, doc| {
            let twice = doc.add(Object::Array(vec![text("Twice"), Object::Ref(l[1])]));
            Object::Array(vec![Object::Ref(twice), Object::Ref(twice)])
        },
        &[],
    );
    assert!(matches!(move_entry(&mut doc, 0, Dest::End), Err(OrderError::NotEditable(_))));
    // Not an array at all.
    let (mut doc, _) = build(|_, _| Object::Int(3), &[]);
    assert!(matches!(add_folder(&mut doc, "F", Dest::End), Err(OrderError::NotEditable(_))));
    assert_eq!(config(&doc, b"Order"), Object::Int(3));
}

#[test]
fn very_deep_and_very_large_arrangements_are_refused_without_a_crash() {
    let (mut doc, _) = build(
        |l, _| {
            let mut o = Object::Array(vec![text("deep"), Object::Ref(l[1])]);
            for _ in 0..200 {
                o = Object::Array(vec![o]);
            }
            Object::Array(vec![Object::Ref(l[0]), o])
        },
        &[],
    );
    assert!(matches!(add_folder(&mut doc, "F", Dest::End), Err(OrderError::NotEditable(_))));
    // Entries no row is shown for still count towards what a reader will read.
    let (mut doc, _) = build(|l, _| Object::Array((0..70_000).map(|i| if i == 0 { Object::Ref(l[0]) } else { Object::Int(i) }).collect()), &[]);
    assert!(matches!(add_folder(&mut doc, "F", Dest::End), Err(OrderError::NotEditable(_))));
}

#[test]
fn rows_carry_depth_and_layer() {
    let (doc, layers) = build(|l, _| Object::Array(vec![Object::Ref(l[0]), Object::Array(vec![text("F"), Object::Ref(l[1])])]), &[]);
    assert_eq!(
        order_rows(&doc).unwrap(),
        vec![
            OrderRow { depth: 0, item: OrderItem::Layer(layers[0]) },
            OrderRow { depth: 0, item: OrderItem::Folder("F".into()) },
            OrderRow { depth: 1, item: OrderItem::Layer(layers[1]) },
        ]
    );
}

#[test]
fn a_folder_another_configuration_also_names_is_refused() {
    let (mut doc, _) = build(
        |l, doc| {
            let folder = doc.add(Object::Array(vec![text("F"), Object::Ref(l[1])]));
            Object::Array(vec![Object::Ref(l[0]), Object::Ref(folder)])
        },
        &[],
    );
    let folder = config(&doc, b"Order").as_array().unwrap()[1].clone();
    // An alternate configuration lists the same folder array.
    let root = doc.root().unwrap();
    let mut catalog = doc.get(root).as_dict().unwrap().clone();
    let mut ocp = doc.resolve(catalog.get(b"OCProperties").unwrap()).as_dict().unwrap().clone();
    let mut alternate = Dict::new();
    alternate.set("Order", Object::Array(vec![folder]));
    ocp.set("Configs", Object::Array(vec![Object::Dict(alternate)]));
    catalog.set("OCProperties", Object::Dict(ocp));
    doc.set_existing(root, Object::Dict(catalog)).unwrap();
    let before = config(&doc, b"Order");
    assert!(matches!(rename_folder(&mut doc, 1, "G"), Err(OrderError::NotEditable(_))));
    assert_eq!(config(&doc, b"Order"), before);
}

/// A page's optional content membership dictionary holding `array` as its `/OCGs`.
fn membership_over(doc: &mut Document, array: ObjRef) {
    let mut ocmd = Dict::new();
    ocmd.set("Type", Object::name("OCMD"));
    ocmd.set("OCGs", Object::Ref(array));
    ocmd.set("P", Object::name("AllOn"));
    doc.add(Object::Dict(ocmd));
}

#[test]
fn a_folder_a_membership_dictionary_also_names_is_copied_before_it_changes() {
    let (mut doc, layers) = build(
        |l, doc| {
            let folder = doc.add(Object::Array(vec![text("F"), Object::Ref(l[1]), Object::Ref(l[2])]));
            let other = doc.add(Object::Array(vec![text("G"), Object::Ref(l[3])]));
            Object::Array(vec![Object::Ref(l[0]), Object::Ref(folder), Object::Ref(other)])
        },
        &[],
    );
    let entries = config(&doc, b"Order").as_array().unwrap().to_vec();
    let (Object::Ref(shared), Object::Ref(alone)) = (entries[1].clone(), entries[2].clone()) else { panic!("folders are objects") };
    let shared_before = Object::clone(&doc.get(shared));
    membership_over(&mut doc, shared);
    rename_folder(&mut doc, 1, "Renamed").unwrap();
    move_entry(&mut doc, 0, Dest::EndOf(4)).unwrap();
    assert_eq!(*doc.get(shared), shared_before, "the array the membership dictionary names is untouched");
    assert_eq!(names(&doc), ["[Renamed]", "-B", "-C", "[G]", "-D", "-A"]);
    let entries = config(&doc, b"Order").as_array().unwrap().to_vec();
    let Object::Ref(copy) = entries[0].clone() else { panic!("the copied folder stays an object of its own") };
    assert_ne!(copy, shared);
    // Held by the arrangement alone, a folder is written where it is.
    assert_eq!(entries[1], Object::Ref(alone));
    assert!(doc.get(alone).as_array().unwrap().len() == 3);
    assert!(layers.len() == 4);
}

/// A membership dictionary naming `array` under another generation, as a damaged cross-reference
/// table can leave it; `wrapped` puts that reference in an array, as `/OCGs` may be.
fn membership_over_generation(doc: &mut Document, array: ObjRef, wrapped: bool) {
    let other = Object::Ref(ObjRef::new(array.num, array.generation.wrapping_add(1)));
    let mut ocmd = Dict::new();
    ocmd.set("Type", Object::name("OCMD"));
    ocmd.set("OCGs", if wrapped { Object::Array(vec![other]) } else { other });
    ocmd.set("P", Object::name("AllOn"));
    doc.add(Object::Dict(ocmd));
}

#[test]
fn a_folder_a_membership_dictionary_names_under_another_generation_is_copied_before_it_changes() {
    for wrapped in [false, true] {
        let (mut doc, _) = build(
            |l, doc| {
                let folder = doc.add(Object::Array(vec![text("F"), Object::Ref(l[1])]));
                Object::Array(vec![Object::Ref(l[0]), Object::Ref(folder), Object::Ref(l[2]), Object::Ref(l[3])])
            },
            &[],
        );
        let Object::Ref(shared) = config(&doc, b"Order").as_array().unwrap()[1].clone() else { panic!("a folder object") };
        let before = Object::clone(&doc.get(shared));
        membership_over_generation(&mut doc, shared, wrapped);
        rename_folder(&mut doc, 1, "Renamed").unwrap();
        assert_eq!(*doc.get(shared), before, "the array the membership dictionary names is untouched (wrapped: {wrapped})");
        assert_eq!(names(&doc), ["A", "[Renamed]", "-B", "C", "D"]);
        let Object::Ref(copy) = config(&doc, b"Order").as_array().unwrap()[1].clone() else { panic!("the copied folder is an object") };
        assert_ne!(copy, shared);
    }
}

#[test]
fn an_arrangement_inside_a_dictionary_another_holder_names_is_written_to_a_copy() {
    let (mut doc, _) = build(flat, &[]);
    let root = doc.root().unwrap();
    let mut catalog = doc.get(root).as_dict().cloned().unwrap();
    let ocp = doc.add(catalog.get(b"OCProperties").cloned().unwrap());
    catalog.set("OCProperties", Object::Ref(ocp));
    doc.set(root, Object::Dict(catalog));
    let mut other = Dict::new();
    other.set("Properties", Object::Ref(ocp));
    doc.add(Object::Dict(other));
    let before = Object::clone(&doc.get(ocp));
    add_folder(&mut doc, "Plumbing", Dest::Before(2)).unwrap();
    assert_eq!(names(&doc), ["A", "B", "[Plumbing]", "C", "D"], "read where the catalog points");
    assert_eq!(*doc.get(ocp), before, "the dictionary the other holder names keeps its arrangement");
}

#[test]
fn a_folder_the_edit_leaves_as_it_was_stays_the_shared_object() {
    let (mut doc, _) = build(
        |l, doc| {
            let folder = doc.add(Object::Array(vec![text("F"), Object::Ref(l[1])]));
            Object::Array(vec![Object::Ref(l[0]), Object::Ref(folder), Object::Ref(l[2]), Object::Ref(l[3])])
        },
        &[],
    );
    let Object::Ref(shared) = config(&doc, b"Order").as_array().unwrap()[1].clone() else { panic!("a folder object") };
    membership_over(&mut doc, shared);
    let objects = doc.object_numbers().len();
    move_entry(&mut doc, 0, Dest::End).unwrap();
    assert_eq!(names(&doc), ["[F]", "-B", "C", "D", "A"]);
    assert_eq!(config(&doc, b"Order").as_array().unwrap()[0], Object::Ref(shared));
    assert_eq!(doc.object_numbers().len(), objects, "no copy is made of what did not change");
}

/// A document whose `/Order` lists `n` layers, one row each.
fn with_rows(n: usize) -> Document {
    let mut doc = Document::new_empty();
    let layers: Vec<Object> = (0..n)
        .map(|i| {
            let mut g = Dict::new();
            g.set("Type", Object::name("OCG"));
            g.set("Name", Object::String(PdfString::text(&format!("L{i}"))));
            Object::Ref(doc.add(Object::Dict(g)))
        })
        .collect();
    let mut config = Dict::new();
    config.set("Order", Object::Array(layers.clone()));
    let mut ocp = Dict::new();
    ocp.set("OCGs", Object::Array(layers));
    ocp.set("D", Object::Dict(config));
    let mut catalog = Dict::new();
    catalog.set("Type", Object::name("Catalog"));
    catalog.set("OCProperties", Object::Dict(ocp));
    let root = doc.add(Object::Dict(catalog));
    doc.trailer_mut().set("Root", Object::Ref(root));
    doc
}

#[test]
fn a_layer_past_the_rows_the_panel_lists_is_refused_and_changes_nothing() {
    let mut doc = with_rows(4095);
    pdfcraft_layers::add_layer(&mut doc, "last", &pdfcraft_layers::LayerEdit::default()).unwrap();
    assert_eq!(order_rows(&doc).unwrap().len(), 4096);
    let before = write_bytes(&doc);
    let err = pdfcraft_layers::add_layer(&mut doc, "one too many", &pdfcraft_layers::LayerEdit::default()).unwrap_err();
    assert!(matches!(err, pdfcraft_layers::LayerError::TooManyRows(4096)), "{err:?}");
    assert_eq!(write_bytes(&doc), before);
    assert_eq!(order_rows(&doc).unwrap().len(), 4096, "the arrangement still reads");
}

fn write_bytes(doc: &Document) -> Vec<u8> {
    pdfcraft_cos::write_full(doc, &pdfcraft_cos::SaveOptions::default()).unwrap()
}

fn nested(layers: &[ObjRef], _: &mut Document) -> Object {
    let r = |i: usize| Object::Ref(layers[i]);
    Object::Array(vec![r(0), Object::Array(vec![r(1), r(2)]), r(3)])
}

#[test]
fn rows_in_messages_are_numbered_from_one_as_the_tools_take_them() {
    assert_eq!(OrderError::NoSuchRow(99).to_string(), "there is no row 100 in the Layers panel");
    assert_eq!(OrderError::NotAFolder(0).to_string(), "row 1 is a layer, not a folder");
    let (mut doc, _) = build(flat, &[]);
    assert_eq!(move_entry(&mut doc, 0, Dest::EndOf(0)), Err(OrderError::NotAFolder(0)));
    assert_eq!(move_entry(&mut doc, 0, Dest::EndOf(2)), Err(OrderError::NotAFolder(2)));
}

#[test]
fn a_layer_moves_with_its_sublayers_and_a_sublayer_moves_alone() {
    let (mut doc, _) = build(nested, &[]);
    assert_eq!(names(&doc), ["A", "-B", "-C", "D"]);
    move_entry(&mut doc, 0, Dest::End).unwrap();
    assert_eq!(names(&doc), ["D", "A", "-B", "-C"]);
    let (mut doc, _) = build(nested, &[]);
    move_entry(&mut doc, 1, Dest::End).unwrap();
    assert_eq!(names(&doc), ["A", "-C", "D", "B"]);
}

fn kept_apart(layers: &[ObjRef], _: &mut Document) -> Object {
    let r = |i: usize| Object::Ref(layers[i]);
    Object::Array(vec![r(0), Object::Array(vec![text("F"), r(1)]), Object::Array(vec![r(2), r(3)])])
}

#[test]
fn a_move_that_would_hand_an_array_to_the_layer_before_it_is_refused_and_changes_nothing() {
    let (mut doc, _) = build(kept_apart, &[]);
    assert_eq!(names(&doc), ["A", "[F]", "-B", "-C", "-D"]);
    let before = write_bytes(&doc);
    assert_eq!(move_entry(&mut doc, 1, Dest::End), Err(OrderError::Inexpressible));
    assert_eq!(write_bytes(&doc), before);
}

#[test]
fn removing_a_folder_that_keeps_an_array_from_the_layer_before_it_is_refused() {
    let (mut doc, _) = build(kept_apart, &[]);
    let before = write_bytes(&doc);
    assert_eq!(remove_folder(&mut doc, 1), Err(OrderError::Inexpressible));
    assert_eq!(write_bytes(&doc), before);
}

#[test]
fn a_move_to_where_the_entry_already_is_changes_nothing() {
    let (doc, _) = build(flat, &[]);
    assert!(move_is_noop(&doc, 0, Dest::Before(0)));
    assert!(move_is_noop(&doc, 0, Dest::Before(1)));
    assert!(move_is_noop(&doc, 3, Dest::End));
    assert!(!move_is_noop(&doc, 0, Dest::End));
}

#[test]
fn a_layer_name_is_read_as_the_inspector_reads_it() {
    let (mut doc, layers) = build(flat, &[]);
    let mut set = |i: usize, name: Object| {
        let mut g = Dict::new();
        g.set("Type", Object::name("OCG"));
        g.set("Name", name);
        doc.set_existing(layers[i], Object::Dict(g)).unwrap();
    };
    set(0, text("  Walls \u{0}"));
    set(1, Object::name("Hidden"));
    set(2, text("   "));
    set(3, Object::Null);
    let name = |i: usize| pdfcraft_layers::properties(&doc, layers[i]).unwrap().name;
    assert_eq!([name(0), name(1), name(2), name(3)], ["Walls", "Hidden", "Layer", "Layer"]);
}

#[test]
fn a_folder_with_a_very_long_name_is_read_cut_to_the_limit() {
    let long = "x".repeat(200_000);
    let (mut doc, _) = build(|l, _| Object::Array(vec![Object::Array(vec![text(&long), Object::Ref(l[0])]), Object::Ref(l[1])]), &[]);
    let rows = order_rows(&doc).unwrap();
    assert_eq!(rows[0].item, OrderItem::Folder("x".repeat(MAX_LABEL_CHARS)));
    rename_folder(&mut doc, 0, "short").unwrap();
    assert_eq!(names(&doc)[0], "[short]");
}

fn loose_group(layers: &[ObjRef], _: &mut Document) -> Object {
    let r = |i: usize| Object::Ref(layers[i]);
    Object::Array(vec![r(0), Object::Array(vec![text("F"), r(1)]), Object::Array(vec![r(2), r(3)])])
}

#[test]
fn a_move_that_reads_the_same_but_joins_another_array_is_a_move() {
    let (mut doc, layers) = build(loose_group, &[]);
    let rows = names(&doc);
    assert_eq!(rows, ["A", "[F]", "-B", "-C", "-D"]);
    assert!(!move_is_noop(&doc, 3, Dest::EndOf(1)), "C is in another array than F");
    move_entry(&mut doc, 3, Dest::EndOf(1)).unwrap();
    assert_eq!(names(&doc), rows);
    let r = |i: usize| Object::Ref(layers[i]);
    let expected = Object::Array(vec![r(0), Object::Array(vec![text("F"), r(1), r(2)]), Object::Array(vec![r(3)])]);
    assert_eq!(config(&doc, b"Order"), expected, "C now sits inside F");
    assert!(move_is_noop(&doc, 3, Dest::EndOf(1)), "now it is where it was asked to go");
}

#[test]
fn a_move_within_its_own_array_to_its_own_place_is_a_no_op_and_writes_nothing() {
    let (mut doc, _) = build(loose_group, &[]);
    let before = write_bytes(&doc);
    assert!(move_is_noop(&doc, 2, Dest::Before(2)));
    assert!(move_is_noop(&doc, 2, Dest::EndOf(1)));
    assert!(move_is_noop(&doc, 3, Dest::Before(4)));
    assert!(!move_is_noop(&doc, 4, Dest::End), "D is not at the top level");
    assert_eq!(move_entry(&mut doc, 2, Dest::EndOf(1)).map(|o| o.row), Ok(2));
    assert_eq!(write_bytes(&doc), before);
}

fn two_sublayer_arrays(layers: &[ObjRef], _: &mut Document) -> Object {
    let r = |i: usize| Object::Ref(layers[i]);
    Object::Array(vec![r(0), Object::Array(vec![r(1)]), Object::Array(vec![r(2)])])
}

#[test]
fn emptying_a_sublayer_array_does_not_hand_the_next_array_to_the_layer_before_it() {
    let (mut doc, _) = build(two_sublayer_arrays, &[]);
    assert_eq!(names(&doc), ["A", "-B", "-C"]);
    let before = write_bytes(&doc);
    assert!(!move_is_noop(&doc, 1, Dest::End));
    assert_eq!(move_entry(&mut doc, 1, Dest::End), Err(OrderError::Inexpressible));
    assert_eq!(write_bytes(&doc), before);
}

fn folder_alone_in_sublayers(layers: &[ObjRef], _: &mut Document) -> Object {
    let r = |i: usize| Object::Ref(layers[i]);
    Object::Array(vec![r(0), Object::Array(vec![Object::Array(vec![text("F")])]), Object::Array(vec![r(1)])])
}

#[test]
fn removing_the_only_folder_in_a_sublayer_array_does_not_hand_the_next_array_to_the_layer_before_it() {
    let (mut doc, _) = build(folder_alone_in_sublayers, &[]);
    assert_eq!(names(&doc), ["A", "-[F]", "-B"]);
    let before = write_bytes(&doc);
    assert_eq!(remove_folder(&mut doc, 1), Err(OrderError::Inexpressible));
    assert_eq!(write_bytes(&doc), before);
}

#[test]
fn a_file_that_already_lists_more_rows_than_the_panel_shows_gets_no_new_layer() {
    let mut doc = with_rows(4097);
    let before = write_bytes(&doc);
    let err = pdfcraft_layers::add_layer(&mut doc, "more", &pdfcraft_layers::LayerEdit::default()).unwrap_err();
    assert!(matches!(err, pdfcraft_layers::LayerError::TooManyRows(4096)), "{err:?}");
    assert_eq!(write_bytes(&doc), before);
}

/// A move that puts a folder where it already is still says whether the folder follows a layer.
#[test]
fn a_move_that_changes_nothing_still_reports_a_folder_that_follows_a_layer() {
    let (mut doc, _) = build(
        |l, _| {
            let r = |i: usize| Object::Ref(l[i]);
            Object::Array(vec![r(0), Object::Array(vec![text("F"), r(1)]), r(2), r(3)])
        },
        &[],
    );
    assert_eq!(names(&doc), ["A", "[F]", "-B", "C", "D"]);
    assert!(move_is_noop(&doc, 1, Dest::Before(1)));
    let out = move_entry(&mut doc, 1, Dest::Before(1)).unwrap();
    assert_eq!((out.row, out.after_layer), (1, true));
    let out = move_entry(&mut doc, 0, Dest::Before(0)).unwrap();
    assert_eq!((out.row, out.after_layer), (0, false), "a layer entry never reports it");
}
