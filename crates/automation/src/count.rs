//! Headless count markers in displayed page coordinates.
use std::collections::{BTreeMap, HashMap, HashSet};

use pdfcraft_engine::count_markers::{self, CountSymbol, Marker, TypeChange};
use pdfcraft_engine::{Edit, NewAnnotation, Shape, Style};
use serde_json::{Value, json};

use crate::comments::{DEFAULT_AUTHOR, hex, parse_color};
use crate::{Args, Automation, Document, Result, ToolError, failed};

const MAX_POINTS: usize = 1000;

fn change(a: &Args) -> Result<TypeChange> {
    Ok(TypeChange {
        symbol: a
            .opt_str("symbol")?
            .map(|s| CountSymbol::parse(s).ok_or_else(|| ToolError::InvalidArgs(format!("unknown count symbol {s:?}"))))
            .transpose()?,
        color: a.opt_str("color")?.map(parse_color).transpose()?,
        size: a.opt_num("size")?,
        ..Default::default()
    })
}

fn checked_size(size: Option<f64>) -> Result<Option<f64>> {
    size.map(count_markers::checked_size).transpose().map_err(|e| ToolError::InvalidArgs(e.to_string()))
}

fn points(a: &Args) -> Result<Vec<[f64; 2]>> {
    let error = || ToolError::InvalidArgs(format!("points must be a list of 1–{MAX_POINTS} finite [x, y] points"));
    let entries = a.get("points").and_then(Value::as_array).filter(|p| (1..=MAX_POINTS).contains(&p.len())).ok_or_else(error)?;
    entries
        .iter()
        .map(|p| match p.as_array().map(Vec::as_slice) {
            Some([x, y]) => x.as_f64().zip(y.as_f64()).filter(|(x, y)| x.is_finite() && y.is_finite()).map(|(x, y)| [x, y]).ok_or_else(error),
            _ => Err(error()),
        })
        .collect()
}

fn location(marker: &Marker) -> Value {
    json!({"page":marker.page + 1,"index":marker.index + 1})
}

fn at(doc: &Document, marker: &Marker) -> [f64; 2] {
    let [x, y] = marker.centre;
    doc.info.pages.get(marker.page).map_or(marker.centre, |p| p.user_to_view_f64(x, y))
}

impl Automation {
    pub(crate) fn count_add(&mut self, a: &Args) -> Result<Value> {
        let page = self.page(a)?;
        let name = count_markers::checked_name(a.str("type")?).map_err(|e| ToolError::InvalidArgs(e.to_string()))?;
        let points = points(a)?;
        let requested = change(a)?;
        let author = a.opt_str("author")?.unwrap_or(DEFAULT_AUTHOR);
        let doc = self.doc(a)?;
        let all = doc.count_markers().map_err(failed)?;
        let info = doc.info.pages.get(page).ok_or_else(|| failed("the page could not be read"))?;
        let existing = all.iter().find(|m| m.name == name);
        let (symbol, color, size) = if let Some(m) = existing {
            if requested.symbol.is_some_and(|s| s != m.symbol)
                || requested.color.is_some_and(|c| !count_markers::same_color(c, m.color))
                || requested.size.is_some_and(|s| !count_markers::same_size(s, m.size))
            {
                return Err(ToolError::InvalidArgs(format!("count type {name:?} already has a look. Use count_type_edit to change it")));
            }
            (m.symbol, m.color, m.size)
        } else {
            let used: HashSet<_> = all.iter().map(|m| m.symbol).collect();
            let symbol = requested.symbol.unwrap_or_else(|| CountSymbol::ALL.into_iter().find(|s| !used.contains(s)).unwrap_or(CountSymbol::Circle));
            (symbol, requested.color.unwrap_or(count_markers::DEFAULT_COLOR), checked_size(requested.size)?.unwrap_or(count_markers::DEFAULT_SIZE))
        };
        let before: HashSet<_> = all.iter().filter(|m| m.name == name).map(|m| (m.page, m.index)).collect();
        let half = size / 2.0;
        let edits: Vec<_> = points
            .into_iter()
            .map(|[x, y]| {
                let [a, b] = info.view_to_user_f64(x - half, y - half);
                let [c, d] = info.view_to_user_f64(x + half, y + half);
                let rect = [a.min(c), b.min(d), a.max(c), b.max(d)];
                Edit::AddAnnotation(NewAnnotation {
                    page,
                    shape: Shape::CountMarker { rect, symbol, type_name: name.to_owned() },
                    style: Style { color, ..Style::default() },
                    contents: String::new(),
                    author: author.to_owned(),
                })
            })
            .collect();
        let edit = match edits.as_slice() {
            [only] => only.clone(),
            _ => Edit::Batch { label: "Add count markers".into(), edits },
        };
        let mut out = self.apply(a, edit)?;
        let all = self.doc(a)?.count_markers().map_err(failed)?;
        out["type"] = json!(name);
        let group = all.iter().filter(|m| m.name == name);
        out["total"] = json!(group.clone().filter(|m| !m.hidden && !m.outside_page).count());
        let added = group.filter(|m| !before.contains(&(m.page, m.index)));
        out["outside_page"] = json!(added.clone().filter(|m| m.outside_page).count());
        out["markers"] = json!(added.map(location).collect::<Vec<_>>());
        Ok(out)
    }

    pub(crate) fn count_list(&self, a: &Args) -> Result<Value> {
        let only = a.opt_int("page")?.map(|_| self.page(a)).transpose()?;
        let doc = self.doc(a)?;
        let all = doc.count_markers().map_err(failed)?;
        let mut order = Vec::new();
        let mut groups = HashMap::<&str, Vec<&Marker>>::new();
        for m in all.iter().filter(|m| only.is_none_or(|page| page == m.page)) {
            groups
                .entry(&m.name)
                .or_insert_with(|| {
                    order.push(m.name.as_str());
                    Vec::new()
                })
                .push(m);
        }
        let types: Vec<_> = order
            .into_iter()
            .filter_map(|name| {
                let group = groups.get(name)?;
                let first = group.first()?;
                let mut pages = BTreeMap::new();
                for m in group {
                    *pages.entry(m.page + 1).or_insert(0usize) += usize::from(!m.hidden && !m.outside_page);
                }
                // To two decimals. Only the fraction is scaled, as a huge size times 100 is infinite.
                let size = first.size.trunc() + (first.size.fract() * 100.0).round() / 100.0;
                Some(json!({
                    "name":name,
                    "symbol":first.symbol.argument(),
                    "color":hex(first.color.map(|c| c as f32)),
                    "size":size,
                    "mixed":group.iter().any(|m| m.symbol != first.symbol ||
                        !count_markers::same_color(m.color, first.color) || !count_markers::same_size(m.size, first.size)),
                    "count":pages.values().sum::<usize>(),
                    "pages":pages.into_iter().map(|(page,count)| json!({"page":page,"count":count})).collect::<Vec<_>>(),
                    "hidden":group.iter().filter(|m| m.hidden).count(),
                    "outside_page":group.iter().filter(|m| m.outside_page).count(),
                    "locked":group.iter().filter(|m| m.locked).count(),
                    "markers":group.iter().map(|m| json!({"page":m.page + 1,"index":m.index + 1,"at":at(doc,m)})).collect::<Vec<_>>(),
                }))
            })
            .collect();
        Ok(json!({"types":types}))
    }

    pub(crate) fn count_type_edit(&mut self, a: &Args) -> Result<Value> {
        let name = a.str("type")?.trim().to_owned();
        let new_name = a.opt_str("name")?.map(count_markers::checked_name).transpose().map_err(|e| ToolError::InvalidArgs(e.to_string()))?;
        let merge = a.opt_bool("merge")?.unwrap_or(false);
        let look = change(a)?;
        let change = TypeChange { name: new_name.map(str::to_owned), merge, size: checked_size(look.size)?, ..look };
        let markers = self.doc(a)?.count_markers().map_err(failed)?;
        let changed = markers.iter().filter(|m| m.name == name || (merge && new_name == Some(m.name.as_str()))).count();
        let mut out = self.apply(a, Edit::EditCountType { name, change })?;
        out["changed"] = json!(changed);
        Ok(out)
    }

    pub(crate) fn count_type_delete(&mut self, a: &Args) -> Result<Value> {
        let name = a.str("type")?.trim().to_owned();
        let markers = self.doc(a)?.count_markers().map_err(failed)?;
        let targets: Vec<_> = markers.iter().filter(|m| m.name == name).collect();
        let pages = targets.chunk_by(|a, b| a.page == b.page).count();
        let mut out = self.apply(a, Edit::DeleteCountType { name })?;
        // A marker of another type can go too, as a reply to one of these.
        let left = self.doc(a)?.count_markers().map_err(failed)?.len();
        out["deleted"] = json!(markers.len().saturating_sub(left));
        out["pages"] = json!(pages);
        Ok(out)
    }
}
