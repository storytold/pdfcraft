//! The names a script passes to `event.target.resetForm` or `xfa.host.resetData` (`qty`,
//! `page1.qty`, `xfa.form.form1.page1.qty`, a SOM expression with its indexes, or a container
//! such as `table`), matched against SOM expressions: the document's fields, or the objects of
//! the form.
//!
//! Each name is read once. Its steps' names, joined by `.`, are the key; under it each index
//! pattern (which steps write an index) keeps the indexes it writes as a set. A field's SOM
//! expression is matched by looking up each run of its steps: the work for one field depends on
//! its depth and on how many index patterns the names have for that run, not on how many names
//! there are.

use std::cell::Cell;

use super::{HashMap, HashSet};

/// Most index patterns (which of a name's steps write an index) the names may have for one run
/// of step names: a form writes every index, none, or a few.
pub(crate) const MAX_PATTERNS: usize = 32;

/// One step of a SOM expression: its name, and what its first brackets hold, if it has any.
type Step = (String, Option<String>);

/// The steps of a SOM expression (`form1[0].row[1].amount`). Dots inside brackets don't
/// separate steps; brackets after a step's first are skipped; empty steps are left out.
fn som_steps(som: &str) -> Vec<Step> {
    let mut steps = Vec::new();
    let (mut name, mut index) = (String::new(), None::<String>);
    // Bracket depth, and whether this step's first brackets are closed.
    let (mut depth, mut closed) = (0usize, false);
    for c in som.chars() {
        match (c, depth) {
            ('[', 0) => {
                depth = 1;
                index.get_or_insert_with(String::new);
            }
            (']', 0) => {}
            (']', 1) => {
                depth = 0;
                closed = true;
            }
            ('.', 0) => {
                if !name.is_empty() {
                    steps.push((std::mem::take(&mut name), index.take()));
                }
                index = None;
                closed = false;
            }
            (_, 0) => name.push(c),
            (_, _) => {
                if c == '[' {
                    depth = depth.saturating_add(1);
                } else if c == ']' {
                    depth = depth.saturating_sub(1);
                }
                if !closed && let Some(i) = index.as_mut() {
                    i.push(c);
                }
            }
        }
    }
    if !name.is_empty() {
        steps.push((name, index));
    }
    steps
}

/// The index a step of a field's SOM expression has: none written is 0; `None` for one that
/// is not a number.
fn index_of(step: &Step) -> Option<usize> {
    step.1.as_deref().map_or(Some(0), |i| i.trim().parse().ok())
}

/// How many steps of a name are the fully qualified prefix (`xfa.form`, `$form`) that is not
/// matched against an object's steps.
fn qualified_prefix(steps: &[Step]) -> usize {
    match steps {
        [(xfa, _), (form, _), ..] if xfa == "xfa" && form == "form" => 2,
        [(form, _), ..] if form == "$form" => 1,
        _ => 0,
    }
}

/// Whether a step's index is signed (`[-1]`, `[+2]`): relative to the current instance.
fn is_relative(step: &Step) -> bool {
    step.1.as_deref().map(str::trim).is_some_and(|i| i.starts_with(['-', '+']))
}

/// `name` with each relative index (`[-n]`, `[+n]`) replaced by the index it names, as seen
/// from the object at SOM expression `current` (see [`wants`]); a name without one is
/// returned as it is. `None` when a relative index names no instance: the name names
/// nothing. `xfa.host.resetData` resolves its names this way where the script runs, so the
/// reset, done later by the engine, resets what the script named.
pub(crate) fn absolute(name: &str, current: &str) -> Option<String> {
    let name = name.trim();
    let steps = som_steps(name);
    let skip = qualified_prefix(&steps);
    if !steps.iter().skip(skip).any(is_relative) {
        return Some(name.to_string());
    }
    let current = som_steps(current);
    let mut out = Vec::with_capacity(steps.len());
    for (k, step) in steps.iter().enumerate() {
        if k >= skip && is_relative(step) {
            let Wants::At(i) = wants(step, &current, skip > 0) else { return None };
            out.push(format!("{}[{i}]", step.0));
        } else {
            out.push(match &step.1 {
                Some(i) => format!("{}[{i}]", step.0),
                None => step.0.clone(),
            });
        }
    }
    Some(out.join("."))
}

/// What one step of a name asks of an instance's index.
enum Wants {
    /// No brackets, or `[*]`: every instance.
    Every,
    /// `[n]`, or a relative index worked out: that instance only.
    At(usize),
    /// An index no instance has: past `usize`, a relative index before the first instance or in
    /// a fully qualified name, or anything else in the brackets.
    Nothing,
}

/// What step `step` of a name asks for. `current` is the SOM expression of the object the
/// script runs on, for a relative index: `[-n]` and `[+n]` are the current container's index
/// minus or plus `n`, the index the step would have had without them (XFA 3.3, ch. 3,
/// "Scripting Object Model", "Relative Index", p. 120). That is the index of the deepest
/// container in `current` with the step's name, or 0 when there is none ("Inferred Index",
/// p. 119: when no index can be inferred, [0] is used). A fully qualified name (`xfa.form.…`,
/// `$form.…`) cannot use them (p. 120).
fn wants(step: &Step, current: &[Step], qualified: bool) -> Wants {
    let Some(index) = step.1.as_deref().map(str::trim) else { return Wants::Every };
    if index == "*" {
        return Wants::Every;
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if digits(index) {
        return index.parse::<usize>().map_or(Wants::Nothing, Wants::At);
    }
    let (sign, n) = match index.split_at_checked(1) {
        Some(("-", n)) => (-1, n.trim()),
        Some(("+", n)) => (1, n.trim()),
        _ => return Wants::Nothing,
    };
    if qualified || !digits(n) {
        return Wants::Nothing;
    }
    let Ok(n) = n.parse::<usize>() else { return Wants::Nothing };
    let base = current.iter().rev().find(|c| c.0 == step.0).map_or(Some(0), index_of);
    let at = match (base, sign) {
        (Some(base), -1) => base.checked_sub(n),
        (Some(base), _) => base.checked_add(n),
        (None, _) => None,
    };
    at.map_or(Wants::Nothing, Wants::At)
}

/// The indexes one index pattern writes, by the indexes themselves.
struct Pattern {
    /// Which steps write an index.
    written: Vec<bool>,
    /// The indexes written, in step order, of each name with this pattern.
    indexes: HashSet<Vec<usize>>,
}

/// More than [`MAX_PATTERNS`] index patterns for one run of step names.
#[derive(Debug, PartialEq, Eq)]
pub struct TooManyPatterns;

impl std::fmt::Display for TooManyPatterns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the names write indexes in more than {MAX_PATTERNS} different ways for the same fields")
    }
}

/// The names a script passed to `resetForm` or `resetData`, read once (see the module
/// documentation).
pub struct SomNames {
    /// Index patterns by the names of a name's steps joined by `.`.
    by_steps: HashMap<String, Vec<Pattern>>,
    /// The most steps of a name.
    longest: usize,
    /// Lookups made so far: one for each run of a field's steps, one for each pattern tried.
    work: Cell<usize>,
}

impl SomNames {
    /// Read `names`, as given to a script on the object at SOM expression `current` (for
    /// relative indexes). A name with an index no instance has names nothing and is left out.
    pub fn new(names: &[String], current: &str) -> Result<SomNames, TooManyPatterns> {
        let current = som_steps(current);
        let mut by_steps: HashMap<String, Vec<Pattern>> = HashMap::new();
        let mut longest = 0;
        'names: for name in names {
            let steps = som_steps(name.trim());
            let skip = qualified_prefix(&steps);
            let steps = steps.get(skip..).unwrap_or_default();
            if steps.is_empty() {
                continue;
            }
            let (mut written, mut indexes) = (Vec::with_capacity(steps.len()), Vec::new());
            for step in steps {
                match wants(step, &current, skip > 0) {
                    Wants::Every => written.push(false),
                    Wants::At(i) => {
                        written.push(true);
                        indexes.push(i);
                    }
                    Wants::Nothing => continue 'names,
                }
            }
            longest = longest.max(steps.len());
            let key = steps.iter().map(|s| s.0.as_str()).collect::<Vec<_>>().join(".");
            let patterns = by_steps.entry(key).or_default();
            if let Some(p) = patterns.iter_mut().find(|p| p.written == written) {
                p.indexes.insert(indexes);
            } else if patterns.len() >= MAX_PATTERNS {
                return Err(TooManyPatterns);
            } else {
                patterns.push(Pattern { written, indexes: HashSet::from([indexes]) });
            }
        }
        Ok(SomNames { by_steps, longest, work: Cell::new(0) })
    }

    /// Does a name name the object at `som` (a SOM expression with its indexes) or one of its
    /// ancestors: is it a run of `som`'s steps, with the indexes it writes? An index written
    /// names that instance only; a step without one names every instance.
    pub fn matches(&self, som: &str) -> bool {
        let have = som_steps(som);
        for end in 1..=have.len() {
            let Some(upto) = have.get(..end) else { break };
            for run in (1..=self.longest.min(end)).filter_map(|len| upto.get(end.saturating_sub(len)..)) {
                self.work.set(self.work.get().saturating_add(1));
                let key = run.iter().map(|s| s.0.as_str()).collect::<Vec<_>>().join(".");
                let Some(patterns) = self.by_steps.get(&key) else { continue };
                for p in patterns {
                    self.work.set(self.work.get().saturating_add(1));
                    let indexes: Option<Vec<usize>> = run.iter().zip(&p.written).filter(|(_, w)| **w).map(|(s, _)| index_of(s)).collect();
                    if indexes.is_some_and(|i| p.indexes.contains(&i)) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// The lookups [`SomNames::matches`] has made so far.
    pub fn work(&self) -> usize {
        self.work.get()
    }
}
