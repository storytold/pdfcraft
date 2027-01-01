//! A stream where the layer data wants a dictionary: reading takes the stream's dictionary, as the
//! renderer does, and an edit that has to change it is refused with the document as it was. An
//! edit that leaves the stream alone still works.

use pdfcraft_cos::Stream;

use super::*;

fn streamed(dict: Dict) -> Object {
    Object::Stream(Stream { dict, raw: b"data".to_vec().into() })
}

fn written(doc: &Document) -> Vec<u8> {
    write_full(doc, &SaveOptions::default()).unwrap()
}

fn damaged(error: &LayerError) -> bool {
    matches!(error, LayerError::Damaged(_))
}

fn catalog(doc: &Document) -> Dict {
    doc.get(doc.root().unwrap()).as_dict().cloned().unwrap()
}

fn properties_dict(doc: &Document) -> Dict {
    catalog(doc).get(b"OCProperties").and_then(Object::as_dict).cloned().unwrap()
}

/// Two layers, the second locked, the default configuration `/BaseState /OFF`.
fn file() -> (Document, Vec<ObjRef>) {
    let mut config = Dict::new();
    config.set("BaseState", Object::name("OFF"));
    let (mut doc, l) = layered(&["Walls", "Doors"], config, true);
    set_config(&mut doc, "Locked", refs(&[l[1]]));
    (doc, l)
}

/// Locking and showing layer 0, and adding a layer, are each refused and change nothing.
fn refuses_every_edit(doc: &mut Document, l: &[ObjRef]) {
    let before = written(doc);
    for change in [LayerEdit { locked: Some(true), ..edit() }, LayerEdit { visible: Some(true), ..edit() }] {
        let error = set_properties(doc, l[0], &change).unwrap_err();
        assert!(damaged(&error), "{change:?}: {error:?}");
        let error = set_properties_all(doc, l, &change).unwrap_err();
        assert!(damaged(&error), "{change:?}: {error:?}");
        assert_eq!(written(doc), before, "{change:?}");
        let error = add_layer(doc, "New", &change).unwrap_err();
        assert!(damaged(&error), "{change:?}: {error:?}");
        assert_eq!(written(doc), before, "{change:?}");
    }
}

#[test]
fn a_default_configuration_that_is_a_stream_keeps_its_data() {
    let (mut doc, l) = file();
    let stream = doc.add(streamed(properties_dict(&doc).get(b"D").and_then(Object::as_dict).cloned().unwrap()));
    set_ocp(&mut doc, "D", Object::Ref(stream));
    assert!(!properties(&doc, l[0]).unwrap().visible, "/BaseState /OFF is read from the stream");
    assert!(properties(&doc, l[1]).unwrap().locked);
    refuses_every_edit(&mut doc, &l);
    set_properties(&mut doc, l[0], &LayerEdit { name: Some("Renamed".into()), ..edit() }).unwrap();
    assert_eq!(properties(&doc, l[0]).unwrap().name, "Renamed", "an edit that leaves the stream alone still works");
    assert!(matches!(&*doc.get(stream), Object::Stream(s) if s.raw.as_ref() == b"data"));
}

#[test]
fn an_oc_properties_that_is_a_stream_keeps_its_data() {
    let (mut doc, l) = file();
    let stream = doc.add(streamed(properties_dict(&doc)));
    let mut root = catalog(&doc);
    root.set("OCProperties", Object::Ref(stream));
    doc.set(doc.root().unwrap(), Object::Dict(root));
    assert!(properties(&doc, l[1]).unwrap().locked, "the stream's dictionary is read");
    refuses_every_edit(&mut doc, &l);
    assert!(matches!(&*doc.get(stream), Object::Stream(s) if s.raw.as_ref() == b"data"));
}

/// Layer 0 has a `/Usage` that is a stream holding Print and View states, both off, applied by
/// applications of the default configuration.
fn with_usage_stream() -> (Document, Vec<ObjRef>, ObjRef) {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let state = |key: &str| {
        let mut sub = Dict::new();
        sub.set(key, Object::name("OFF"));
        Object::Dict(sub)
    };
    let mut usage = Dict::new();
    usage.set("Print", state("PrintState"));
    usage.set("View", state("ViewState"));
    let usage = doc.add(streamed(usage));
    set_usage(&mut doc, l[0], Object::Ref(usage));
    set_config(&mut doc, "AS", Object::Array(vec![usage_application("Print", "Print", l[0]), usage_application("View", "View", l[0])]));
    (doc, l, usage)
}

#[test]
fn a_usage_that_is_a_stream_refuses_the_edit_that_would_change_it() {
    let (mut doc, l, usage) = with_usage_stream();
    let read = properties(&doc, l[0]).unwrap();
    assert_eq!((read.print, read.visible), (OutputState::Never, false), "read through the stream's dictionary");
    let kept = doc.get(usage);
    // The last asks for the state the stream has already.
    for change in [
        LayerEdit { print: Some(OutputState::Always), ..edit() },
        LayerEdit { visible: Some(true), ..edit() },
        LayerEdit { print: Some(OutputState::Never), ..edit() },
    ] {
        let before = written(&doc);
        let error = set_properties(&mut doc, l[0], &change).unwrap_err();
        assert!(damaged(&error), "{change:?}: {error:?}");
        assert_eq!(written(&doc), before, "{change:?}");
    }
    set_properties(&mut doc, l[0], &LayerEdit { name: Some("Renamed".into()), locked: Some(true), ..edit() }).unwrap();
    assert_eq!(doc.get(usage), kept, "the stream is left as it was");
}

#[test]
fn a_usage_category_that_is_a_stream_refuses_the_edit_that_would_change_it() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let mut print = Dict::new();
    print.set("PrintState", Object::name("OFF"));
    let print = doc.add(streamed(print));
    let mut usage = Dict::new();
    usage.set("Print", Object::Ref(print));
    set_usage(&mut doc, l[0], Object::Dict(usage));
    set_config(&mut doc, "AS", Object::Array(vec![usage_application("Print", "Print", l[0])]));
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::Never, "read through the stream's dictionary");
    let before = written(&doc);
    let error = set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Always), ..edit() }).unwrap_err();
    assert!(damaged(&error), "{error:?}");
    assert_eq!(written(&doc), before);
    assert!(matches!(&*doc.get(print), Object::Stream(s) if s.raw.as_ref() == b"data"));
}

/// Layer 0 is listed by a Print application that is a stream, and has a print state of its own.
fn with_application_stream() -> (Document, Vec<ObjRef>, ObjRef) {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let mut sub = Dict::new();
    sub.set("PrintState", Object::name("OFF"));
    let mut usage = Dict::new();
    usage.set("Print", Object::Dict(sub));
    set_usage(&mut doc, l[0], Object::Dict(usage));
    let application = usage_application("Print", "Print", l[0]).as_dict().cloned().unwrap();
    let application = doc.add(streamed(application));
    set_config(&mut doc, "AS", Object::Array(vec![Object::Ref(application)]));
    (doc, l, application)
}

#[test]
fn an_application_that_is_a_stream_refuses_the_edit_that_would_change_it() {
    let (mut doc, l, application) = with_application_stream();
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::Never, "the stream's dictionary applies the state");
    let kept = doc.get(application);
    let before = written(&doc);
    // Listing another layer would add it to the stream's `/OCGs`; so would unlisting this one.
    let error = set_properties(&mut doc, l[1], &LayerEdit { print: Some(OutputState::Never), ..edit() }).unwrap_err();
    assert!(damaged(&error), "{error:?}");
    let error = set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::WhenVisible), ..edit() }).unwrap_err();
    assert!(damaged(&error), "{error:?}");
    assert_eq!(written(&doc), before);
    // This layer is listed already: its state changes in its own group and the stream stays.
    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Always), ..edit() }).unwrap();
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::Always);
    assert_eq!(doc.get(application), kept, "the stream is left as it was");
}

#[test]
fn a_catalog_or_a_group_that_is_a_stream_is_refused_when_an_edit_must_change_it() {
    let (mut doc, l) = file();
    let root = doc.root().unwrap();
    let kept = streamed(catalog(&doc));
    doc.set(root, kept.clone());
    let before = written(&doc);
    assert!(damaged(&set_properties(&mut doc, l[0], &LayerEdit { locked: Some(true), ..edit() }).unwrap_err()));
    assert!(damaged(&add_layer(&mut doc, "New", &edit()).unwrap_err()));
    assert_eq!(written(&doc), before);
    assert_eq!(*doc.get(root), kept);

    let (mut doc, l) = file();
    let group = doc.get(l[0]).as_dict().cloned().unwrap();
    doc.set(l[0], streamed(group));
    let before = written(&doc);
    assert!(damaged(&set_properties(&mut doc, l[0], &LayerEdit { name: Some("Renamed".into()), ..edit() }).unwrap_err()));
    assert_eq!(written(&doc), before);
    // What the group itself does not hold can still change, and what is as asked is left.
    let group = doc.get(l[0]);
    let visible = properties(&doc, l[0]).unwrap().visible;
    let same = LayerEdit { visible: Some(visible), print: Some(OutputState::WhenVisible), ..edit() };
    set_properties(&mut doc, l[0], &same).unwrap();
    assert_eq!(written(&doc), before);
    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(!visible), locked: Some(true), ..edit() }).unwrap();
    let now = properties(&doc, l[0]).unwrap();
    assert_eq!((now.visible, now.locked), (!visible, true));
    assert_eq!(doc.get(l[0]), group, "the stream is left as it was");
}
