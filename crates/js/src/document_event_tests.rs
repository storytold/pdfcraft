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
