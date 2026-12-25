//! The values of a form's data that none of its fields hold: what goes for good when the XFA is
//! taken out and the fields stay.

use super::import::datasets_packet;
use super::path::{Datasets, datasets_in, parse_datasets};
use super::values::{path_of, som_of};
use super::{DataNode, Document, FieldData, FieldDatum, MAX_PICKS, Object};

/// How many values of the form's data none of `fields` holds; `fields` are the AcroForm's, as they
/// are given to [`super::read_values`]. A field holds what reading the data gives it: the text of
/// the node it binds to, or that node's picks for a multi-select list. A button or signature holds
/// no value, but an image field shows its picture.
///
/// `None` when that can't be told: the template or the data doesn't read, or the data the fields
/// are read from isn't the datasets packet that Export Data writes, so what they hold says nothing
/// of what that packet does.
pub fn unheld_values(doc: &Document, fields: &[FieldDatum]) -> Option<usize> {
    let Some(data) = form_data(doc)? else { return Some(0) };
    let tpl = crate::script::template_of(doc).ok()?;
    // The nodes themselves, not their paths: `data` stays as it is while they are compared.
    let mut held: std::collections::HashSet<*const DataNode> = std::collections::HashSet::new();
    for f in fields {
        if f.data == FieldData::None && !doc.get(f.obj).as_dict().is_some_and(|d| d.contains(crate::pdf::IMAGE_FIELD_KEY)) {
            continue;
        }
        let Some(node) = data.get(&path_of(Some(&tpl), &som_of(doc, f))) else { continue };
        if node.holds_picks() {
            // As many as `DataNode::value_at` reads.
            held.extend(node.children.iter().filter(|c| !c.text.trim().is_empty()).take(MAX_PICKS).map(std::ptr::from_ref));
        } else {
            held.insert(node);
        }
    }
    /// The values under `n`, itself included. As deep as the data tree, which stops at
    /// [`super::MAX_DEPTH`].
    fn count(n: &DataNode, held: &std::collections::HashSet<*const DataNode>) -> usize {
        let own = !n.text.trim().is_empty() && !held.contains(&std::ptr::from_ref(n));
        usize::from(own) + n.children.iter().map(|c| count(c, held)).sum::<usize>()
    }
    Some(count(&data, &held))
}

/// The form's data: `Some(None)` when it has none, `None` when that can't be told. It is what
/// Export Data writes, and only when the fields' values are read from the same data and the tree
/// holds all of it.
fn form_data(doc: &Document) -> Option<Option<DataNode>> {
    let packets = crate::read_packets(doc).ok().flatten()?;
    let read = parse_datasets(&packets.xdp);
    let (text, named) = datasets_text(doc, packets.xdp)?;
    match datasets_in(&text) {
        Datasets::Data { tree, whole: true } if read.as_ref() == Some(&tree) => Some(Some(tree)),
        Datasets::Empty if read.is_none() => Some(None),
        // A packet named for the datasets that holds none isn't one this knows how to read.
        Datasets::Missing if read.is_none() && !named => Some(None),
        _ => None,
    }
}

/// The text the form's datasets are in, and whether it is a packet named for them: the whole XDP,
/// the XFA array's one `datasets` packet, or, when the array names none, its packets put together
/// (`xdp`), as another of them may hold the datasets. `None` when the packet doesn't read, when the
/// array names several (only the first is written and exported), or when it names none and has no
/// template: its packets were then left out of `xdp`, whatever they hold.
fn datasets_text(doc: &Document, xdp: String) -> Option<(String, bool)> {
    let root = doc.root()?;
    let catalog = doc.get(root);
    let acro = doc.resolve(catalog.as_dict()?.get(b"AcroForm")?);
    let xfa = doc.resolve(acro.as_dict()?.get(b"XFA")?);
    let packet = || datasets_packet(doc).ok().flatten();
    match &*xfa {
        Object::Stream(_) => Some((packet()?, false)),
        Object::Array(items) => match items.iter().filter(|i| doc.resolve(i).as_string().is_some_and(|s| s.to_text() == "datasets")).count() {
            0 => (!xdp.is_empty()).then_some((xdp, false)),
            1 => Some((packet()?, true)),
            _ => None,
        },
        _ => None,
    }
}
