use crate::{DocInfo, Event, FieldState, FieldType, Limits, run, run_shared_calculations};
use std::sync::Arc;

// Original synthetic calculation inputs. The public Forms API documents
// AFSimple_Calculate as a complete calculation script, not an expression to assign:
// Source: Acrobat Forms API, SetJavaScriptAction, Calculation script.
fn fields() -> Vec<FieldState> {
    vec![
        FieldState::new("items.first", FieldType::Text, vec!["12.5".into()]),
        FieldState::new("items.second", FieldType::Text, vec!["4".into()]),
        FieldState::new("total", FieldType::Text, vec!["old".into()]),
        FieldState::new("double", FieldType::Text, vec![]),
    ]
}

#[test]
fn simple_calculation_writes_the_event_before_the_next_statement() {
    let outcome = run(
        "var names = ['items']; AFSimple_Calculate('SUM', names); event.value += 1;",
        &Event::field("Calculate", "total", "old"),
        &DocInfo::default(),
        &fields(),
        &[],
        Limits::default(),
    );
    assert_eq!(outcome.error, None);
    assert!(outcome.value_set);
    assert_eq!(outcome.value, "17.5", "the helper must set a numeric event.value, not only return the sum");
}

#[test]
fn simple_calculation_updates_dependants_and_restores_the_outer_event() {
    let outcome = run_shared_calculations(
        "calculateNow(); event.value;",
        &Event::field("Mouse Up", "items.first", "outer"),
        &DocInfo::default(),
        Arc::new(fields()),
        &[],
        &[(2, "var names = ['items']; AFSimple_Calculate('SUM', names);".into()), (3, "event.value = getField('total').value * 2;".into())],
        Limits::default(),
    );
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.changed.iter().find(|field| field.name == "double").map(|field| &field.value), Some(&vec!["33".into()]));
    assert_eq!(outcome.value, "outer");
    assert!(!outcome.value_set);
}

#[test]
fn simple_calculation_leaves_the_value_of_other_events_alone() {
    // A Keystroke, Validate or Format script may only read the total; the value it ends with is
    // what the field commits or shows.
    for name in ["Keystroke", "Validate", "Format"] {
        let outcome = run(
            "if (AFSimple_Calculate('SUM', ['items']) > 100) event.rc = false;",
            &Event::field(name, "total", "5"),
            &DocInfo::default(),
            &fields(),
            &[],
            Limits::default(),
        );
        assert_eq!(outcome.error, None, "{name}");
        assert_eq!(outcome.value, "5", "a {name} event must keep its value");
    }
}

#[test]
fn simple_calculation_reads_a_field_list_held_in_one_string() {
    let outcome = run(
        "var list = 'items.first, items.second'; AFSimple_Calculate('SUM', list);",
        &Event::field("Calculate", "total", "old"),
        &DocInfo::default(),
        &fields(),
        &[],
        Limits::default(),
    );
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.value, "16.5", "a string names its fields between commas");
}
