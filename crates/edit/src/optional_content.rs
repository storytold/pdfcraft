//! View visibility for shape extraction, following the renderer's default configuration and
//! View auto-state precedence (render/inspect/resources.rs, ISO 32000-2 §8.11.4).

use pdfcraft_cos::{Document, ObjRef, Object};
use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
};

fn read<T>(doc: &Document, object: &Object, f: impl FnOnce(&Object) -> T) -> T {
    if object.as_ref().is_some() { f(&doc.resolve(object)) } else { f(object) }
}

/// Reads page artwork and widget appearances from one immutable document. The default
/// optional-content configuration is resolved at most once; evaluation budgets and caches
/// belong to each extraction. Borrowing the document prevents stale configuration after edits.
pub struct ArtworkReader<'a> {
    pub(crate) doc: &'a Document,
    configuration: OnceLock<Configuration>,
}

impl<'a> ArtworkReader<'a> {
    pub fn new(doc: &'a Document) -> Self {
        Self { doc, configuration: OnceLock::new() }
    }

    pub(crate) fn visibility(&self) -> Visibility<'_> {
        let configuration = self.configuration.get_or_init(|| Configuration::new(self.doc));
        Visibility { doc: self.doc, configuration, cache: HashMap::new(), work: MAX_WORK, truncated: configuration.truncated }
    }

    /// Whether the default configuration shows each of `annotations`, in their order: an
    /// annotation's `/OC` entry hides it as a layer hides content (ISO 32000-2 Table 166), and
    /// one without the entry is shown. They share one evaluation budget; `None` for an
    /// annotation it ran out before, which can't be told to be shown.
    pub fn annotations_shown(&self, annotations: impl IntoIterator<Item = ObjRef>) -> Vec<Option<bool>> {
        let mut visibility = self.visibility();
        annotations
            .into_iter()
            .map(|r| {
                let annotation = self.doc.get(r);
                let Some(membership) = annotation.as_dict().and_then(|d| d.get(b"OC")) else { return Some(true) };
                let shown = visibility.visible(membership);
                (!visibility.truncated).then_some(shown)
            })
            .collect()
    }
}

const MAX_WORK: usize = 100_000;

#[cfg(test)]
thread_local! {
    pub(crate) static CONFIGURATION_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct Configuration {
    off: HashSet<ObjRef>,
    ignored: HashSet<ObjRef>,
    no_intents: bool,
    work: usize,
    truncated: bool,
}

impl Configuration {
    fn new(doc: &Document) -> Self {
        #[cfg(test)]
        CONFIGURATION_BUILDS.set(CONFIGURATION_BUILDS.get() + 1);
        let mut result = Self { off: HashSet::new(), ignored: HashSet::new(), no_intents: false, work: MAX_WORK, truncated: false };
        let Some(root) = doc.root() else { return result };
        let cat = doc.get(root);
        if let Some(props) = cat.as_dict().and_then(|cat| cat.get(b"OCProperties")) {
            read(doc, props, |props| {
                let Some(props) = props.as_dict() else { return };
                let Some(config) = props.get(b"D") else { return };
                read(doc, config, |config| {
                    let Some(config) = config.as_dict() else { return };
                    // An omitted configuration intent defaults to View. An explicit empty
                    // array disables optional content filtering altogether (§8.11.2.3).
                    let intent = config.get(b"Intent");
                    if intent.is_some_and(|o| read(doc, o, |v| v.as_array().is_some_and(Vec::is_empty))) {
                        result.no_intents = true;
                        return;
                    }
                    let groups = result.references(doc, props.get(b"OCGs"));
                    let mut known: HashSet<_> = groups.iter().copied().collect();
                    if config.name(b"BaseState") == Some(b"OFF") {
                        result.off.extend(groups);
                    }
                    for on in result.references(doc, config.get(b"ON")) {
                        result.off.remove(&on);
                    }
                    let off = result.references(doc, config.get(b"OFF"));
                    result.off.extend(off);
                    let mut auto = HashMap::new();
                    if let Some(apps) = config.get(b"AS") {
                        read(doc, apps, |apps| {
                            if let Some(apps) = apps.as_array() {
                                for app in apps {
                                    if !result.charge() {
                                        break;
                                    }
                                    read(doc, app, |app| {
                                        let Some(app) = app.as_dict() else { return };
                                        if app.name(b"Event") != Some(b"View") {
                                            return;
                                        }
                                        let view = app.get(b"Category").is_some_and(|v| {
                                            read(doc, v, |v| v.as_array().is_some_and(|a| a.iter().take(32).any(|n| n.as_name() == Some(b"View"))))
                                        });
                                        if !view {
                                            return;
                                        }
                                        for group in result.references(doc, app.get(b"OCGs")) {
                                            if !known.contains(&group) {
                                                continue;
                                            }
                                            let object = doc.get(group);
                                            let state = object.as_dict().and_then(|g| g.get(b"Usage")).and_then(|u| {
                                                read(doc, u, |u| {
                                                    u.as_dict()?.get(b"View").and_then(|v| {
                                                        read(doc, v, |v| match v.as_dict()?.name(b"ViewState") {
                                                            Some(b"ON") => Some(true),
                                                            Some(b"OFF") => Some(false),
                                                            _ => None,
                                                        })
                                                    })
                                                })
                                            });
                                            if let Some(state) = state {
                                                *auto.entry(group).or_insert(true) &= state;
                                            }
                                        }
                                    });
                                }
                            }
                        });
                    }
                    for (group, visible) in auto {
                        if visible {
                            result.off.remove(&group);
                        } else {
                            result.off.insert(group);
                        }
                    }
                    // A group with no matching intent contributes neither ON nor OFF
                    // to a membership. Check all groups, even those that default to ON.
                    let mut intents = HashSet::new();
                    result.visit_intents(doc, intent, |name| {
                        intents.insert(name.to_vec());
                        false
                    });
                    if !intents.contains(b"All".as_slice()) {
                        known.extend(result.off.iter().copied());
                        for r in known {
                            if !result.charge() {
                                break;
                            }
                            let group = doc.get(r);
                            let intent = group.as_dict().and_then(|d| d.get(b"Intent"));
                            if !result.visit_intents(doc, intent, |name| intents.contains(name)) {
                                result.ignored.insert(r);
                            }
                        }
                    }
                });
            });
        }
        result
    }

    fn charge(&mut self) -> bool {
        if self.work == 0 {
            self.truncated = true;
            return false;
        }
        self.work -= 1;
        true
    }

    /// Stop at the first matching intent. Charge array entries and the bytes copied
    /// or hashed, including when many groups reuse an indirect array.
    fn visit_intents(&mut self, doc: &Document, value: Option<&Object>, mut visit: impl FnMut(&[u8]) -> bool) -> bool {
        let Some(value) = value else { return visit(b"View") };
        read(doc, value, |value| {
            let values = value.as_array().map(Vec::as_slice).unwrap_or(std::slice::from_ref(value));
            let mut named = false;
            for item in values {
                if !self.charge() {
                    return false;
                }
                let matched = read(doc, item, |item| {
                    let Some(name) = item.as_name() else { return false };
                    named = true;
                    if name.len() > self.work {
                        self.truncated = true;
                        return false;
                    }
                    self.work -= name.len();
                    visit(name)
                });
                if matched || self.truncated {
                    return matched;
                }
            }
            !named && visit(b"View")
        })
    }

    fn references(&mut self, doc: &Document, value: Option<&Object>) -> Vec<ObjRef> {
        let Some(value) = value else { return Vec::new() };
        read(doc, value, |value| {
            let Some(values) = value.as_array() else { return Vec::new() };
            values.iter().take_while(|_| self.charge()).filter_map(Object::as_ref).collect()
        })
    }
}

pub(crate) struct Visibility<'a> {
    doc: &'a Document,
    configuration: &'a Configuration,
    cache: HashMap<ObjRef, bool>,
    work: usize,
    pub truncated: bool,
}

/// An ignored group leaves content visible on its own, but has no vote in a policy
/// or expression. A failed evaluation is separate and must not reveal content.
enum GroupState {
    Ignored,
    Active(bool),
}

impl Visibility<'_> {
    fn charge(&mut self) -> bool {
        if self.work == 0 {
            self.truncated = true;
            return false;
        }
        self.work -= 1;
        true
    }

    pub fn visible(&mut self, object: &Object) -> bool {
        if self.configuration.no_intents {
            return true;
        }
        if self.truncated {
            return false;
        }
        if let Some(r) = object.as_ref()
            && let Some(visible) = self.cache.get(&r)
        {
            return *visible;
        }
        let visible = matches!(self.evaluate(object, 0), Some(GroupState::Ignored | GroupState::Active(true)));
        if let Some(r) = object.as_ref()
            && self.cache.len() < 20_000
        {
            self.cache.insert(r, visible);
        }
        visible
    }

    fn evaluate(&mut self, object: &Object, depth: usize) -> Option<GroupState> {
        use GroupState::{Active, Ignored};
        if depth > 64 || !self.charge() {
            self.truncated = true;
            return None;
        }
        read(self.doc, object, |value| match value {
            Object::Null => Some(Ignored),
            Object::Dict(dict) if dict.name(b"Type") == Some(b"OCG") => match object.as_ref() {
                Some(r) if self.configuration.ignored.contains(&r) => Some(Ignored),
                r => Some(Active(r.is_none_or(|r| !self.configuration.off.contains(&r)))),
            },
            Object::Dict(dict) if dict.name(b"Type") == Some(b"OCMD") => {
                if let Some(expression) = dict.get(b"VE") {
                    return self.evaluate(expression, depth + 1);
                }
                let Some(groups) = dict.get(b"OCGs") else { return Some(Ignored) };
                let (mut any, mut all, mut has_group) = (false, true, false);
                read(self.doc, groups, |values| {
                    let values = values.as_array().map(Vec::as_slice).unwrap_or(std::slice::from_ref(groups));
                    for group in values {
                        // Null and ignored members still consume evaluation work.
                        let Active(on) = self.evaluate(group, depth + 1)? else { continue };
                        has_group = true;
                        any |= on;
                        all &= on;
                    }
                    // Empty or null-only membership has no effect (ISO 32000-2, Table 99).
                    if !has_group {
                        return Some(Ignored);
                    }
                    match dict.name(b"P") {
                        None | Some(b"AnyOn") => Some(Active(any)),
                        Some(b"AllOn") => Some(Active(all)),
                        Some(b"AnyOff") => Some(Active(!all)),
                        Some(b"AllOff") => Some(Active(!any)),
                        _ => None,
                    }
                })
            }
            Object::Array(values) => {
                let (operator, args) = values.split_first()?;
                match operator.as_name() {
                    Some(b"Not") if args.len() == 1 => Some(match self.evaluate(args.first()?, depth + 1)? {
                        Active(on) => Active(!on),
                        Ignored => Ignored,
                    }),
                    Some(op @ (b"And" | b"Or")) if !args.is_empty() => {
                        let mut result = Ignored;
                        for arg in args {
                            let Active(on) = self.evaluate(arg, depth + 1)? else { continue };
                            result = Active(match result {
                                Ignored => on,
                                Active(previous) if op == b"And" => previous && on,
                                Active(previous) => previous || on,
                            });
                        }
                        Some(result)
                    }
                    _ => None,
                }
            }
            _ => Some(Active(true)),
        })
    }
}

/// Marked-content nesting is not part of q/Q graphics state. Each Form call gets its own
/// stack while inheriting whether its caller draws at all.
#[derive(Default)]
pub(crate) struct Marked {
    stack: Vec<bool>,
    excess: usize,
    pub truncated: bool,
}
impl Marked {
    pub fn visible(&self) -> bool {
        self.excess == 0 && self.stack.last().copied().unwrap_or(true)
    }
    pub fn update(&mut self, op: &pdfcraft_content::Op, props: &pdfcraft_cos::Dict, visibility: &mut Visibility<'_>) -> bool {
        match op.op.as_slice() {
            b"BDC" | b"BMC" => {
                if self.stack.len() == 256 || self.excess > 0 {
                    self.excess = self.excess.saturating_add(1);
                    self.truncated = true;
                } else {
                    let visible = self.visible()
                        && (op.op != b"BDC"
                            || op.name(0) != Some(b"OC")
                            || op.operands.get(1).is_none_or(|p| visibility.visible(p.as_name().and_then(|n| props.get(n)).unwrap_or(p))));
                    self.stack.push(visible);
                }
                true
            }
            b"EMC" => {
                if self.excess > 0 {
                    self.excess -= 1;
                } else {
                    self.stack.pop();
                }
                true
            }
            _ => false,
        }
    }
}
