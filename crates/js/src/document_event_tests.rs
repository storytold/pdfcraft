use crate::session::{Job, ScriptSession};
use crate::{DocInfo, Event, FieldState, FieldType};
use std::sync::Arc;

// Original synthetic document. The public event.target contract distinguishes
// field events from document/page events, whose target is the Doc (this):
// Source: JavaScript for Acrobat API Reference, event.target.
#[test]
fn document_and_page_events_keep_the_live_document_target() {
    let mut job = Job {
        script: "[initialDocument === this, initialFile, event.target.name].join('|');".into(),
        event: Event::field("Mouse Up", "qty", ""),
        doc: DocInfo { file_name: "first.pdf".into(), ..Default::default() },
        fields: Arc::new(vec![FieldState::new("qty", FieldType::Text, vec!["4".into()])]),
        doc_scripts: vec!["var initialDocument=event.target; var initialFile=event.target.documentFileName;".into()],
        calculations: vec![],
        timer: None,
    };
    let mut session = ScriptSession::default();
    let first = session.run(job.clone(), &[]);
    assert_eq!(first.error, None);
    assert!(first.doc_errors.is_empty(), "{:?}", first.doc_errors);
    assert_eq!(first.result.as_deref(), Some("true|first.pdf|qty"), "initialisers target the document, but a field event still targets its field");

    job.doc.file_name = "second.pdf".into();
    job.event = Event { kind: "Page".into(), ..Event::doc("Open") };
    job.script = "event.target.getField('qty').value=7; JSON.stringify(event); \
                  [event.target===initialDocument,event.target.documentFileName].join('|');"
        .into();
    let second = session.run(job, &[]);
    assert_eq!(second.error, None);
    assert_eq!(second.result.as_deref(), Some("true|second.pdf"));
    assert_eq!(second.changed.iter().find(|field| field.name == "qty").map(|field| &field.value), Some(&vec![String::from("7")]));
}

// The English-date retry runs the document scripts and Format in a fresh context.
#[test]
fn a_fresh_format_run_restores_the_document_before_switching_to_the_field() {
    let fields = vec![FieldState::new("prefix", FieldType::Text, vec!["Blue".into()]), FieldState::new("stamp", FieldType::Text, vec!["18".into()])];
    let out = crate::run_shared_calculations(
        "if (event.target === getField('stamp')) event.value = prefix + ':' + event.value;",
        &Event::field("Format", "stamp", "18"),
        &DocInfo::default(),
        Arc::new(fields),
        &["calculateNow(); var prefix = event.target.getField('prefix').value;".into()],
        &[(0, "throw new Error('missing input');".into())],
        Default::default(),
    );
    assert!(out.console.iter().any(|line| line.contains("missing input")));
    assert!(out.doc_errors.is_empty(), "{:?}", out.doc_errors);
    assert_eq!(out.error, None);
    assert_eq!(out.value, "Blue:18");
}

#[test]
fn a_fresh_run_keeps_document_script_names_aligned_after_refusals() {
    let doc = DocInfo { document_script_names: Arc::from([Some("refused".into()), Some("β helpers".into()), None]), ..Default::default() };
    let scripts = vec![" ".repeat(crate::run::MAX_SCRIPT_BYTES + 1), "var namedEvent=event;".into(), "var nextEvent=event;".into()];
    let out = crate::run(
        "[namedEvent.targetName,nextEvent.targetName,event.type,event.name,event.target===null].join('|');",
        &Event::console(),
        &doc,
        &[],
        &scripts,
        Default::default(),
    );
    assert_eq!(out.error, None);
    assert_eq!(out.result.as_deref(), Some("β helpers||Console|Exec|true"));
    assert_eq!(out.doc_errors.len(), 2);
    assert!(out.doc_errors[0].starts_with("document script 1:"));
    assert!(out.doc_errors[1].starts_with("document script 3:"));
}
