use std::sync::Arc;

use super::*;
use pdfcraft_preflight::Ink;

fn spot(name: &str) -> Ink {
    Ink { name: name.into(), process: false, alternates: Vec::new(), pages: vec![0] }
}

fn list(names: &[&str]) -> InkList {
    InkList { inks: names.iter().map(|n| spot(n)).collect(), dropped: 0, complete: true }
}

fn pair(a: &str, b: &str) -> (String, String) {
    (a.into(), b.into())
}

fn aliases(pairs: &[(&str, &str)]) -> InkChoices {
    InkChoices { aliases: pairs.iter().map(|(a, b)| pair(a, b)).collect(), convert: Vec::new() }
}

#[test]
fn choices_that_cannot_be_one_run_are_refused_with_the_reason() {
    let l = list(&["Gold", "Silver", "Navy"]);
    let case = |c: InkChoices| check_choices(&l, &c).unwrap_err();
    assert_eq!(case(InkChoices::default()), InkChoiceError::Nothing);
    assert_eq!(case(aliases(&[("Gold", "Gold")])), InkChoiceError::OntoItself("Gold".into()));
    assert_eq!(case(aliases(&[("Gold", "Silver"), ("Silver", "Gold")])), InkChoiceError::Loop { a: "Gold".into(), b: "Silver".into() });
    assert_eq!(case(aliases(&[("Gold", "Silver"), ("Silver", "Navy")])), InkChoiceError::Chain { from: "Gold".into(), to: "Silver".into() });
    assert_eq!(case(aliases(&[("Gold", "Silver"), ("Gold", "Navy")])), InkChoiceError::ChosenTwice("Gold".into()));
    assert_eq!(case(InkChoices { aliases: vec![pair("Gold", "Navy")], convert: vec!["Gold".into()] }), InkChoiceError::ChosenTwice("Gold".into()));
    assert_eq!(case(aliases(&[("Rose", "Navy")])), InkChoiceError::Unknown("Rose".into()));
    assert_eq!(case(aliases(&[("Cyan", "Navy")])), InkChoiceError::Process("Cyan".into()));
    assert_eq!(case(aliases(&[("Gold", "Rose")])), InkChoiceError::NoSuchTarget { from: "Gold".into(), to: "Rose".into() });
    assert_eq!(case(InkChoices { aliases: Vec::new(), convert: vec!["All".into()] }), InkChoiceError::Unknown("All".into()));
    let twice = list(&["Gold", "Gold"]);
    assert_eq!(check_choices(&twice, &aliases(&[("Gold", "Black")])), Err(InkChoiceError::ListedTwice("Gold".into())));
}

#[test]
fn a_spot_ink_may_print_as_a_process_ink_or_as_a_converted_ink() {
    let l = list(&["Gold", "Silver"]);
    assert_eq!(check_choices(&l, &aliases(&[("Gold", "Black")])), Ok(()));
    let both = InkChoices { aliases: vec![pair("Gold", "Silver")], convert: vec!["Silver".into()] };
    assert_eq!(check_choices(&l, &both), Ok(()));
}

const OBJS: [&str; 5] = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
    "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /ColorSpace << /G [/Separation /Gold /DeviceCMYK 5 0 R] /S [/Separation /Silver /DeviceCMYK 5 0 R] /N [/Separation /Navy /DeviceCMYK 5 0 R] >> >> >>",
    "<< /Length 54 >>\nstream\n/G cs 1 scn 0 0 50 50 re f /N cs 1 scn 60 0 50 50 re f\nendstream",
    "<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0 1 0] /N 1 >>",
];

fn pdf() -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in OBJS.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", OBJS.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", OBJS.len() + 1).as_bytes());
    out
}

fn open() -> (Session, DocId) {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("inks.pdf", None, Arc::new(pdf()), None).expect("opens");
    (s, id)
}

fn names(s: &Session, id: DocId) -> Vec<String> {
    s.get(id).and_then(|d| d.inks()).map(|l| l.inks.into_iter().map(|i| i.name).collect()).unwrap_or_default()
}

#[test]
fn several_inks_are_applied_as_one_undo_step() {
    let (mut s, id) = open();
    let choices = InkChoices { aliases: vec![pair("Gold", "Black")], convert: vec!["Navy".into()] };
    let plan = s.plan_ink_choices(id, &choices).expect("plans");
    assert_eq!(plan.aliases.len(), 1);
    assert!(plan.converted.as_ref().is_some_and(|c| c.converted() > 0));
    let edit = plan.edit.expect("an edit");
    assert!(matches!(&edit, Edit::Batch { edits, .. } if edits.len() == 2), "the alias and the conversion are one batch: {edit:?}");
    s.apply(id, edit).expect("applies");
    let after = names(&s, id);
    assert!(!after.iter().any(|n| n == "Gold"), "the aliased ink is gone: {after:?}");
    assert!(after.iter().any(|n| n == "Black"), "it prints as Black now: {after:?}");
    assert!(after.iter().any(|n| n == "Silver"), "the ink left alone stays: {after:?}");
    assert_eq!(s.get(id).and_then(|d| d.can_undo()), Some(INK_MANAGER_LABEL));
    s.undo(id).expect("one undo");
    let back = names(&s, id);
    assert!(back.iter().any(|n| n == "Gold") && !back.iter().any(|n| n == "Black"), "the inks are back: {back:?}");
    assert!(s.get(id).and_then(|d| d.can_undo()).is_none(), "the whole run was one step");
}

#[test]
fn a_step_that_changes_nothing_is_dropped_instead_of_failing_the_run() {
    let (s, id) = open();
    // Silver is defined but nothing paints with it, so converting it changes nothing.
    let choices = InkChoices { aliases: vec![pair("Gold", "Black")], convert: vec!["Silver".into()] };
    let plan = s.plan_ink_choices(id, &choices).expect("plans");
    let Some(Edit::Batch { edits, .. }) = plan.edit else { panic!("a batch") };
    assert_eq!(edits.len(), 1, "only the alias remains");
    assert_eq!(plan.converted.as_ref().map(SpotsConverted::converted), Some(0), "the report is kept, with nothing converted");
    assert_eq!(
        plan.outcomes,
        vec![InkResult { ink: "Gold".into(), outcome: InkOutcome::Aliased }, InkResult { ink: "Silver".into(), outcome: InkOutcome::Unused },],
        "Gold commits, Silver is named as an unused definition"
    );
    let only = InkChoices { aliases: Vec::new(), convert: vec!["Silver".into()] };
    let plan = s.plan_ink_choices(id, &only).expect("plans");
    assert!(plan.edit.is_none(), "nothing to do is no edit");
    assert_eq!(plan.converted.as_ref().map(SpotsConverted::converted), Some(0), "and the conversion still reports");
}

#[test]
fn every_chosen_ink_has_one_outcome() {
    let (s, id) = open();
    let choices = InkChoices { aliases: vec![pair("Gold", "Black")], convert: vec!["Navy".into(), "Silver".into()] };
    let plan = s.plan_ink_choices(id, &choices).expect("plans");
    let outcome = |n: &str| plan.outcomes.iter().filter(|r| r.ink == n).map(|r| r.outcome).collect::<Vec<_>>();
    assert_eq!(outcome("Gold"), [InkOutcome::Aliased]);
    assert_eq!(outcome("Navy"), [InkOutcome::Converted]);
    assert_eq!(outcome("Silver"), [InkOutcome::Unused]);
    assert_eq!(plan.outcomes.len(), 3, "no chosen ink is left out: {:?}", plan.outcomes);
}

#[test]
fn refused_choices_change_nothing() {
    let (s, id) = open();
    let before = names(&s, id);
    let e = s.plan_ink_choices(id, &aliases(&[("Gold", "Gold")])).unwrap_err();
    assert!(matches!(e, EditError::Invalid(_)), "{e:?}");
    assert_eq!(names(&s, id), before);
}

fn pdf_with_spaces(spaces: &str) -> Vec<u8> {
    pdf_built(spaces, "", "", &[])
}

/// As [`pdf_with_spaces`], with extra catalog and page entries and extra objects numbered from 6.
fn pdf_built(spaces: &str, catalog: &str, page: &str, more: &[&str]) -> Vec<u8> {
    let mut o = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog}>>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200] >>".to_owned(),
        format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R {page}/Resources << /ColorSpace << {spaces} >> >> >>"),
        "<< /Length 54 >>\nstream\n/A cs 1 scn 0 0 50 50 re f /B cs 1 scn 60 0 50 50 re f\nendstream".to_owned(),
        "<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0 1 0] /N 1 >>".to_owned(),
    ];
    o.extend(more.iter().map(|m| (*m).to_owned()));
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in o.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", o.len() + 1).as_bytes());
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", o.len() + 1).as_bytes());
    out
}

fn open_spaces(spaces: &str) -> (Session, DocId) {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("n.pdf", None, Arc::new(pdf_with_spaces(spaces)), None).expect("opens");
    (s, id)
}

#[test]
fn all_and_none_are_not_inks_to_convert_or_alias() {
    let (s, id) = open_spaces("/A [/Separation /All /DeviceCMYK 5 0 R] /B [/DeviceN [/Gold /None /All] /DeviceCMYK 5 0 R]");
    assert_eq!(names(&s, id), vec!["Gold".to_owned()], "only the real ink is listed");
    let convert = InkChoices { aliases: Vec::new(), convert: vec!["All".into()] };
    assert_eq!(s.plan_ink_choices(id, &convert), Err(EditError::Invalid("the document names no ink All".into())));
    let alias = aliases(&[("Gold", "None")]);
    assert!(matches!(s.plan_ink_choices(id, &alias), Err(EditError::Invalid(why)) if why.contains("no such ink")));
}

#[test]
fn a_devicen_ink_converts_only_with_the_inks_it_shares_a_space_with() {
    let (mut s, id) = open_spaces("/A [/DeviceN [/Gold /Silver] /DeviceCMYK 5 0 R] /B [/Separation /Navy /DeviceCMYK 5 0 R]");
    assert_eq!(names(&s, id), vec!["Gold".to_owned(), "Navy".to_owned(), "Silver".to_owned()]);
    // Converting one ink of a two-ink space is refused, with the reason, and changes nothing.
    let err = s.plan_ink_choices(id, &InkChoices { aliases: Vec::new(), convert: vec!["Gold".into()] });
    assert!(matches!(&err, Err(EditError::Invalid(why)) if why.contains("Gold") && why.contains("Silver")), "{err:?}");
    // Printing it as another ink still works, inside the space.
    let plan = s.plan_ink_choices(id, &aliases(&[("Gold", "Black")])).expect("plans");
    s.apply(id, plan.edit.expect("an edit")).expect("applies");
    let after = names(&s, id);
    assert!(!after.iter().any(|n| n == "Gold") && after.iter().any(|n| n == "Silver"), "{after:?}");
}

#[test]
fn a_partial_ink_list_refuses_every_choice() {
    let mut cut_short = list(&["Gold", "Navy"]);
    cut_short.dropped = 3;
    assert_eq!(check_choices(&cut_short, &aliases(&[("Gold", "Navy")])), Err(InkChoiceError::Incomplete));
    let mut stopped = list(&["Gold", "Navy"]);
    stopped.complete = false;
    assert_eq!(check_choices(&stopped, &aliases(&[("Gold", "Navy")])), Err(InkChoiceError::Incomplete));
    assert_eq!(check_choices(&list(&["Gold", "Navy"]), &aliases(&[("Gold", "Navy")])), Ok(()));
}

#[test]
fn an_alias_a_devicen_space_would_leave_half_done_is_refused_whole() {
    let (s, id) = open_spaces("/A [/DeviceN [/Gold /Silver] /DeviceCMYK 5 0 R] /B [/Separation /Gold /DeviceCMYK 5 0 R]");
    let err = s.plan_ink_choices(id, &aliases(&[("Gold", "Silver")]));
    assert!(matches!(&err, Err(EditError::Invalid(why)) if why.contains("DeviceN") && why.contains("nothing was changed")), "{err:?}");
}

#[test]
fn an_alias_a_devicen_space_alone_would_leave_is_not_called_unchanged() {
    let (s, id) = open_spaces("/A [/DeviceN [/Gold /Silver] /DeviceCMYK 5 0 R]");
    let err = s.plan_ink_choices(id, &aliases(&[("Gold", "Silver")]));
    assert!(matches!(&err, Err(EditError::Invalid(why)) if why.contains("DeviceN") && why.contains("nothing was changed")), "{err:?}");
}

#[test]
fn a_chosen_ink_the_conversion_would_leave_alone_refuses_the_whole_run() {
    // Navy's alternate is DeviceRGB, which the conversion won't take, so Gold's alias and conversion go with it.
    let (s, id) = open_spaces("/A [/Separation /Gold /DeviceCMYK 5 0 R] /B [/Separation /Navy /DeviceRGB 5 0 R]");
    for choices in [
        InkChoices { aliases: Vec::new(), convert: vec!["Gold".into(), "Navy".into()] },
        InkChoices { aliases: vec![pair("Gold", "Black")], convert: vec!["Navy".into()] },
    ] {
        let err = s.plan_ink_choices(id, &choices);
        assert!(matches!(&err, Err(EditError::Invalid(why)) if why.contains("Navy") && why.contains("nothing was changed")), "{err:?}");
    }
}

#[test]
fn a_used_ink_that_cannot_be_converted_refuses_all_and_changes_nothing() {
    // Navy is painted but its alternate is RGB; Silver is merely defined; Gold's alias is otherwise fine.
    let (s, id) =
        open_spaces("/A [/Separation /Gold /DeviceCMYK 5 0 R] /B [/Separation /Navy /DeviceRGB 5 0 R] /C [/Separation /Silver /DeviceCMYK 5 0 R]");
    let before = names(&s, id);
    let choices = InkChoices { aliases: vec![pair("Gold", "Black")], convert: vec!["Navy".into(), "Silver".into()] };
    let err = s.plan_ink_choices(id, &choices);
    assert!(matches!(&err, Err(EditError::Invalid(why)) if why.contains("Navy") && why.contains("nothing was changed")), "{err:?}");
    assert_eq!(names(&s, id), before);
    assert!(s.get(id).and_then(|d| d.can_undo()).is_none(), "no edit was made");
}

fn signed() -> Vec<u8> {
    let field = "<< /Type /Annot /Subtype /Widget /FT /Sig /T (Sig) /V 7 0 R /Rect [20 20 180 60] /P 3 0 R >>";
    let sig = "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 1 2 1] /Contents <00> >>";
    pdf_built("/A [/Separation /Gold /DeviceCMYK 5 0 R]", "/AcroForm << /Fields [6 0 R] >> ", "/Annots [6 0 R] ", &[field, sig])
}

#[test]
fn a_signed_document_is_refused_for_every_choice() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("signed.pdf", None, Arc::new(signed()), None).expect("opens");
    assert!(s.get(id).is_some_and(|d| d.is_signed()), "the fixture is signed");
    let err = s.plan_ink_choices(id, &aliases(&[("Gold", "Black")]));
    assert_eq!(err, Err(EditError::Invalid(SIGNED_REASON.into())));
}

/// A session holding the one-ink document encrypted with the user-access `permissions` bits.
fn open_permitted(permissions: i32) -> (Session, DocId) {
    let mut doc = pdfcraft_cos::Document::open(Arc::new(pdf_with_spaces("/A [/Separation /Gold /DeviceCMYK 5 0 R]"))).expect("parses");
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions,
        encrypt_metadata: true,
        seed: [5; 32],
    })
    .expect("encrypts");
    let bytes = pdfcraft_cos::write_full(&doc, &Default::default()).expect("writes");
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("p.pdf", None, Arc::new(bytes), None).expect("opens");
    (s, id)
}

#[test]
fn a_document_that_forbids_changes_refuses_every_choice_though_it_has_an_editor() {
    let (s, id) = open_permitted(0b0100);
    assert!(s.get(id).is_some_and(|d| d.editor.is_some() && !d.allows_modification()), "an editor, but no permission to change");
    let alias = s.plan_ink_choices(id, &aliases(&[("Gold", "Black")]));
    assert!(matches!(&alias, Err(EditError::Invalid(why)) if why.contains("permissions")), "{alias:?}");
    let convert = s.plan_ink_choices(id, &InkChoices { aliases: Vec::new(), convert: vec!["Gold".into()] });
    assert!(matches!(&convert, Err(EditError::Invalid(why)) if why.contains("permissions")), "{convert:?}");
}

#[test]
fn converting_needs_the_permission_to_change_comments_but_an_alias_does_not() {
    let (s, id) = open_permitted(0b1100);
    assert!(s.get(id).is_some_and(|d| d.allows_modification() && !d.allows_annotation()), "modify without comments");
    let err = s.plan_ink_choices(id, &InkChoices { aliases: Vec::new(), convert: vec!["Gold".into()] });
    assert!(matches!(&err, Err(EditError::Invalid(why)) if why.contains("permissions")), "{err:?}");
    assert!(s.plan_ink_choices(id, &aliases(&[("Gold", "Black")])).is_ok());
}

/// Two pages that paint with Gold; the second page's only content stream names a filter it can't decode when `broken`.
fn two_gold_pages(broken: bool) -> Vec<u8> {
    let space = "/ColorSpace << /A [/Separation /Gold /DeviceCMYK 5 0 R] >>";
    let paint = "/A cs 1 scn 0 0 50 50 re f";
    let second = if broken {
        "<< /Length 7 /Filter /NoSuchFilter >>\nstream\ngarbage\nendstream".to_owned()
    } else {
        format!("<< /Length {} >>\nstream\n{paint}\nendstream", paint.len())
    };
    let o = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 /MediaBox [0 0 200 200] >>".to_owned(),
        format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << {space} >> >>"),
        format!("<< /Length {} >>\nstream\n{paint}\nendstream", paint.len()),
        "<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 0 1 0] /N 1 >>".to_owned(),
        format!("<< /Type /Page /Parent 2 0 R /Contents 7 0 R /Resources << {space} >> >>"),
        second,
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in o.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", o.len() + 1).as_bytes());
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", o.len() + 1).as_bytes());
    out
}

#[test]
fn a_page_whose_content_cannot_be_read_refuses_a_conversion_the_other_pages_could_make() {
    let convert = InkChoices { aliases: Vec::new(), convert: vec!["Gold".into()] };
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("whole.pdf", None, Arc::new(two_gold_pages(false)), None).expect("opens");
    let plan = s.plan_ink_choices(id, &convert).expect("plans");
    assert!(plan.converted.as_ref().is_some_and(|c| c.converted() >= 2), "both pages convert when both read: {plan:?}");
    let id = s.open("broken.pdf", None, Arc::new(two_gold_pages(true)), None).expect("opens");
    let err = s.plan_ink_choices(id, &convert);
    assert!(matches!(&err, Err(EditError::Invalid(why)) if why.contains("read") && why.contains("nothing was changed")), "{err:?}");
}

#[test]
fn an_alias_plans_even_when_a_page_cannot_be_read() {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("broken.pdf", None, Arc::new(two_gold_pages(true)), None).expect("opens");
    let alias = s.plan_ink_choices(id, &aliases(&[("Gold", "Black")]));
    assert!(alias.is_ok(), "an alias reads no content: {alias:?}");
}
