//! Form fields: filling them in, adding them, and the Fields panel.

use std::path::PathBuf;

use cpui::{FileDialog, FileDialogOutcome, IconName, Ui};
use pdfcraft_engine::{DataFormat, Edit, FieldProps, FieldValue, FormField, FormFieldKind, NewField, TabOrder, field_flags};
use pdfcraft_render::PageInfo;

use crate::app::Shell;
use crate::files;
use crate::panels::Panel;
use crate::text::{fill, tr};
use crate::tools::{apply, user_point, user_rect};

/// The key the add-field dialog is drawn under.
const ADD: &str = "form.add";
/// The key the field-properties dialog is drawn under.
const PROPS: &str = "form.properties";
/// The key the value dialog is drawn under.
const VALUE: &str = "form.value";
/// The key the export dialog is drawn under.
const EXPORT: &str = "form.export";
/// The key the calculation-order dialog is drawn under.
const ORDER: &str = "form.order";
/// The key the native dialog that names the exported file is opened under.
const EXPORT_FILE: &str = "form.export-file";

/// The height of a line of the Fields panel: a page's heading, or a field.
const LINE: f32 = 34.0;

/// The formats the form data can be exported in.
const FORMATS: [(DataFormat, &str); 6] = [
    (DataFormat::Xfdf, "XFDF (.xfdf)"),
    (DataFormat::Fdf, "FDF (.fdf)"),
    (DataFormat::Xml, "XML (.xml)"),
    (DataFormat::Csv, "CSV (.csv)"),
    (DataFormat::Txt, "Text (.txt)"),
    (DataFormat::Xdp, "XDP (.xdp)"),
];

/// What this module remembers between frames: its dialogs and their options.
#[derive(Default)]
pub struct State {
    /// The dialog that is open, if any.
    open: Option<Dialog>,
    /// The field the Fields panel has picked.
    selected: Option<String>,
    /// The data waiting to be written to the file the user is about to choose.
    pending: Option<Pending>,
}

/// The data to write to a file the user is about to choose.
struct Pending {
    /// The name suggested for the file.
    name: String,
    /// The bytes to write.
    bytes: Vec<u8>,
    /// Whether the native dialog has already been asked for.
    asked: bool,
}

/// The kinds of field that can be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AddKind {
    Text,
    TextTable,
    CheckBox,
    Radio,
    Combo,
    List,
    Button,
    Image,
    Date,
    Signature,
}

impl AddKind {
    /// Every kind, in the order the commands name them.
    const ALL: [AddKind; 10] = [
        AddKind::Text,
        AddKind::TextTable,
        AddKind::CheckBox,
        AddKind::Radio,
        AddKind::Combo,
        AddKind::List,
        AddKind::Button,
        AddKind::Image,
        AddKind::Date,
        AddKind::Signature,
    ];

    /// The command that adds a field of this kind.
    fn command(self) -> &'static str {
        match self {
            AddKind::Text => "form.add.text",
            AddKind::TextTable => "form.add.text_table",
            AddKind::CheckBox => "form.add.checkbox",
            AddKind::Radio => "form.add.radio",
            AddKind::Combo => "form.add.combo",
            AddKind::List => "form.add.list",
            AddKind::Button => "form.add.button",
            AddKind::Image => "form.add.image",
            AddKind::Date => "form.add.date",
            AddKind::Signature => "form.add.signature",
        }
    }

    /// The kind a command adds, when it adds one.
    fn from_command(id: &str) -> Option<AddKind> {
        AddKind::ALL.into_iter().find(|kind| kind.command() == id)
    }

    /// What the dialog calls this kind of field.
    fn label(self) -> &'static str {
        match self {
            AddKind::Text => tr("text field"),
            AddKind::TextTable => tr("text field table"),
            AddKind::CheckBox => tr("check box"),
            AddKind::Radio => tr("radio button"),
            AddKind::Combo => tr("drop-down list"),
            AddKind::List => tr("list box"),
            AddKind::Button => tr("button"),
            AddKind::Image => tr("image field"),
            AddKind::Date => tr("date field"),
            AddKind::Signature => tr("digital signature"),
        }
    }

    /// The width and height in points of a field placed with the default rectangle.
    fn default_size(self) -> (f64, f64) {
        match self {
            AddKind::TextTable => (180.0, 110.0),
            AddKind::CheckBox | AddKind::Radio => (14.0, 14.0),
            AddKind::List => (144.0, 54.0),
            AddKind::Button => (72.0, 22.0),
            AddKind::Image => (144.0, 108.0),
            AddKind::Signature => (180.0, 36.0),
            AddKind::Date => (108.0, 22.0),
            AddKind::Text | AddKind::Combo => (144.0, 22.0),
        }
    }
}

/// The dialog the module has open.
enum Dialog {
    /// Add a field to a page.
    Add(Add),
    /// The properties of a field.
    Props(Props),
    /// The value of a field.
    Value(Value),
    /// What to export.
    Export(Export),
    /// The order the calculated fields run in.
    Order(Order),
}

impl Dialog {
    /// The key the dialog is drawn under.
    fn key(&self) -> &'static str {
        match self {
            Dialog::Add(_) => ADD,
            Dialog::Props(_) => PROPS,
            Dialog::Value(_) => VALUE,
            Dialog::Export(_) => EXPORT,
            Dialog::Order(_) => ORDER,
        }
    }

    /// The title of the dialog.
    fn title(&self) -> String {
        match self {
            Dialog::Add(add) => fill("Add a {}", &[&add.kind.label()]),
            Dialog::Props(props) => fill("Properties of {}", &[&props.before.name]),
            Dialog::Value(value) => fill("Value of {}", &[&value.name]),
            Dialog::Export(_) => tr("Export the form data").to_string(),
            Dialog::Order(_) => tr("Calculation order").to_string(),
        }
    }

    /// Draws the dialog and says what it asked for.
    fn draw(&mut self, ui: &mut Ui<'_>) -> Action {
        match self {
            Dialog::Add(add) => draw_add(add, ui),
            Dialog::Props(props) => draw_props(props, ui),
            Dialog::Value(value) => draw_value(value, ui),
            Dialog::Export(export) => draw_export(export, ui),
            Dialog::Order(order) => draw_order(order, ui),
        }
    }
}

/// What a dialog asked for.
enum Action {
    /// Nothing yet: the dialog stays open.
    Keep,
    /// The dialog is closed and nothing is done.
    Cancel,
    /// A field is added.
    Add(Add),
    /// The properties of a field are changed.
    Props(Props),
    /// The value of a field is set.
    Value(Value),
    /// The value of a field is asked for.
    OpenValue(String),
    /// The properties of a field are asked for.
    OpenProps(String),
    /// The form data is exported.
    Export(Export),
    /// The calculation order is set.
    Order(Vec<String>),
    /// A field is picked in the Fields panel.
    Select(String),
    /// A field is deleted.
    Delete(String),
}

/// What the add-field dialog collects.
#[derive(Clone)]
struct Add {
    /// The kind of field to add.
    kind: AddKind,
    /// The name of the field; empty, the engine names it.
    name: String,
    /// The page the field goes on.
    page: usize,
    /// The number of pages of the document.
    pages: usize,
    /// The rectangle in points, from the top-left of the page as shown.
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    /// Whether a text field takes several lines.
    multiline: bool,
    /// The options of a drop-down or a list box, separated by commas.
    options: String,
    /// The export value of a radio button.
    export: String,
    /// The group a radio button joins; empty, a new group.
    group: String,
    /// The caption of a push button.
    caption: String,
    /// The rows and the columns of a text field table.
    rows: usize,
    columns: usize,
}

/// What the field-properties dialog collects.
#[derive(Clone)]
struct Props {
    /// What the field was when the dialog opened.
    before: PropsBefore,
    /// The name of the field.
    name: String,
    /// The kind of the field.
    kind: FormFieldKind,
    /// The tooltip of the field.
    tooltip: String,
    /// The value Reset form restores.
    default_value: String,
    /// The options of a choice field, separated by commas.
    options: String,
    /// Whether the field can be filled in.
    read_only: bool,
    /// Whether the field has to be filled in.
    required: bool,
    /// Whether the field's properties can be changed.
    locked: bool,
    /// Whether a text field takes several lines.
    multiline: bool,
}

/// What a field's properties were when the dialog opened.
#[derive(Clone, Default)]
struct PropsBefore {
    name: String,
    tooltip: String,
    default_value: String,
    options: String,
    read_only: bool,
    required: bool,
    locked: bool,
    multiline: bool,
}

/// What the value dialog collects.
#[derive(Clone)]
struct Value {
    /// The name of the field.
    name: String,
    /// The kind of the field.
    kind: FormFieldKind,
    /// The text of a text field.
    text: String,
    /// The export values picked in a choice field.
    picks: Vec<String>,
    /// Whether the choice field takes several values.
    multi: bool,
    /// The options of a choice field, as (export value, display text).
    options: Vec<(String, String)>,
}

/// What the export dialog collects.
#[derive(Clone)]
struct Export {
    /// The format the data is written in.
    format: DataFormat,
    /// Whether the comments are exported too.
    comments: bool,
    /// Whether the field values are exported.
    fields: bool,
}

/// What the calculation-order dialog collects.
#[derive(Clone)]
struct Order {
    /// The calculated fields, in the order they run in.
    names: Vec<String>,
}

/// Runs the command `id` when it is one of this module's; returns whether it was.
pub fn run(shell: &mut Shell, id: &str, ui: &mut Ui<'_>) -> bool {
    if let Some(kind) = AddKind::from_command(id) {
        open_add(shell, kind);
        return true;
    }
    match id {
        "form.clear" => {
            apply(shell, Edit::ResetForm { names: None });
            true
        }
        "form.flatten" => {
            apply(shell, Edit::Flatten { comments: false, fields: true });
            true
        }
        "form.detect" => {
            detect(shell);
            true
        }
        "form.prepare" => {
            prepare(shell);
            true
        }
        "form.import_data" => {
            import(shell, ui);
            true
        }
        "form.export_data" => {
            open_export(shell);
            true
        }
        "form.tab_order.row" => {
            tab_order(shell, TabOrder::Row);
            true
        }
        "form.tab_order.column" => {
            tab_order(shell, TabOrder::Column);
            true
        }
        "form.tab_order.structure" => {
            tab_order(shell, TabOrder::Structure);
            true
        }
        "form.calculation_order" => {
            open_order(shell);
            true
        }
        "form.field.properties" => {
            open_props(shell);
            true
        }
        _ => false,
    }
}

/// Whether one of this module's dialogs is open. The page view leaves the pointer alone
/// while one is, so a click meant for the dialog does not reach the pages behind it.
pub fn dialog_open(shell: &Shell) -> bool {
    shell.forms.open.is_some()
}

/// Draws the module's dialog, when one is open.
pub fn dialog(shell: &mut Shell, ui: &mut Ui<'_>) {
    export_file(shell, ui);
    let Some(mut open) = std::mem::take(&mut shell.forms.open) else { return };
    let key = open.key();
    if !ui.is_dialog_open(key) {
        ui.open_dialog(key);
    }
    let heading = open.title();
    let mut action = Action::Keep;
    ui.dialog(key).title(heading).children(|ui| {
        action = open.draw(ui);
    });
    if ui.dialog_dismissed(key) {
        ui.close_dialog(key);
        return;
    }
    match action {
        Action::Keep => shell.forms.open = Some(open),
        Action::Cancel => ui.close_dialog(key),
        Action::Add(add) => {
            ui.close_dialog(key);
            add_field(shell, add);
        }
        Action::Props(props) => {
            ui.close_dialog(key);
            set_props(shell, props);
        }
        Action::Value(value) => {
            ui.close_dialog(key);
            set_value(shell, value);
        }
        Action::Export(export) => {
            ui.close_dialog(key);
            export_data(shell, export);
        }
        Action::Order(names) => {
            ui.close_dialog(key);
            apply(shell, Edit::SetCalculationOrder { names });
        }
        Action::Select(_) | Action::Delete(_) | Action::OpenValue(_) | Action::OpenProps(_) => {}
    }
}

/// Draws the side panel `panel` when it is one of this module's; returns whether it drew it.
pub fn panel(shell: &mut Shell, ui: &mut Ui<'_>, panel: Panel) -> bool {
    if panel != Panel::Fields {
        return false;
    }
    let Some(doc) = shell.active_doc() else { return true };
    let rows: Vec<Row> = doc.form.iter().map(Row::of).collect();
    let filling = doc.allows_form_filling();
    let lines = lines(rows);
    if lines.is_empty() {
        ui.row().w_fill().px(8.0).py(2.0).children(|ui| {
            ui.text(tr("This document has no form field.")).muted();
        });
        return true;
    }
    let mut action: Option<Action> = None;
    let mut go = None;
    ui.list(lines.len()).row_height(LINE).fill().show(|ui, line| match &lines[line] {
        Line::Page(page) => heading(ui, *page),
        Line::Field(row) => {
            let Some(act) = field_line(ui, row, filling) else { return };
            // Picking a field shows the page it is on, as a click on its widget does.
            if matches!(act, Action::Select(_)) {
                go = row.page;
            }
            action = Some(act);
        }
    });
    if let Some(page) = go {
        shell.go_to_page(page);
    }
    match action {
        Some(Action::Select(name)) => shell.forms.selected = Some(name),
        Some(Action::OpenValue(name)) => open_value(shell, &name),
        Some(Action::OpenProps(name)) => open_props_of(shell, &name),
        Some(Action::Delete(name)) => {
            apply(shell, Edit::DeleteField { name });
        }
        _ => {}
    }
    true
}

/// A line of the Fields panel: the heading over a page, or a field.
enum Line {
    /// The heading over the fields of a page, numbered from one.
    Page(usize),
    /// A field of the document.
    Field(Row),
}

/// The lines of the Fields panel: each page's fields under a heading of their own.
fn lines(rows: Vec<Row>) -> Vec<Line> {
    let mut lines = Vec::with_capacity(rows.len() + 1);
    let mut shown = None;
    for row in rows {
        let page = row.page.map(|page| page + 1);
        if let Some(page) = page
            && shown != Some(page)
        {
            lines.push(Line::Page(page));
            shown = Some(page);
        }
        lines.push(Line::Field(row));
    }
    lines
}

/// Draws the heading that opens a page's fields.
fn heading(ui: &mut Ui<'_>, page: usize) {
    ui.row().w_fill().h_fill().px(8.0).items_center().children(|ui| {
        ui.text(fill("Page {}", &[&page])).text_sm().font_semibold();
    });
}

/// Draws a field as one compact line: its kind, its name, and its value at the right, with the
/// menu of the actions it allows. A click on the line picks the field.
fn field_line(ui: &mut Ui<'_>, row: &Row, filling: bool) -> Option<Action> {
    let theme = ui.theme();
    let mut action = None;
    let mut opened = false;
    let (_, response) = ui.row().w_fill().h_fill().px(8.0).gap(6.0).items_center().children_with_response(|ui| {
        ui.icon(kind_icon(row.kind)).size(15.0).text_color(theme.accent);
        ui.text(row.name.as_str()).truncate().tooltip(row.tip.as_str());
        ui.spacer();
        ui.text(row.value.as_str()).muted().truncate();
        let more = ui.button(tr("Field actions")).icon(IconName::More).icon_only().ghost().tooltip(tr("Field actions")).response();
        opened = more.clicked();
        ui.dropdown_menu(&more).children(|ui| {
            if ui.menu_item(tr("Value")).disabled(!filling || row.read_only || !fillable(row.kind)).clicked() {
                action = Some(Action::OpenValue(row.name.clone()));
            }
            if ui.menu_item(tr("Properties")).clicked() {
                action = Some(Action::OpenProps(row.name.clone()));
            }
            if ui.menu_item(tr("Delete")).disabled(row.locked).clicked() {
                action = Some(Action::Delete(row.name.clone()));
            }
        });
    });
    // The menu's button sits on the line, so a press on it must not pick the field as well.
    if response.clicked() && !opened {
        return Some(Action::Select(row.name.clone()));
    }
    action
}

/// Acts on the file a dialog of this module returned; returns whether the dialog was its own.
pub fn file_result(shell: &mut Shell, key: &str, paths: &[PathBuf]) -> bool {
    if key != files::IMPORT_DATA {
        return false;
    }
    let Some(path) = paths.first() else { return true };
    let bytes = match files::read(path) {
        Ok(bytes) => bytes,
        Err(why) => {
            shell.say(why);
            return true;
        }
    };
    let name = path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |name| name.to_string_lossy().into_owned());
    apply(shell, Edit::ImportData { name, bytes });
    true
}

/// Acts on a click on a page that was not a drag (the point is in the page's view space);
/// returns whether it did something.
pub fn clicked(shell: &mut Shell, page: usize, x: f32, y: f32) -> bool {
    let Some(doc) = shell.active_doc() else { return false };
    let Some(info) = doc.info.pages.get(page) else { return false };
    let Some((index, widget)) = field_at(&doc.form, info, page, x, y) else { return false };
    let field = &doc.form[index];
    let name = field.name.clone();
    let read_only = field.read_only() || field.widgets.get(widget).is_some_and(|w| w.read_only);
    let filling = doc.allows_form_filling();
    let hit = match field.kind {
        FormFieldKind::CheckBox => Hit::Check { name: name.clone(), on: field.widget_on(widget) },
        FormFieldKind::Radio => Hit::Radio { name: name.clone(), widget },
        FormFieldKind::Text => Hit::Text { name: name.clone(), text: field.value.first().cloned().unwrap_or_default() },
        FormFieldKind::Combo | FormFieldKind::List => Hit::Choice {
            name: name.clone(),
            kind: field.kind,
            options: field.options.clone(),
            picks: field.export_values(),
            multi: field.has(field_flags::MULTI_SELECT),
        },
        FormFieldKind::PushButton | FormFieldKind::Signature => return true,
    };
    if !filling {
        shell.say(tr("This document does not allow filling forms"));
        return true;
    }
    if read_only {
        shell.say(fill("{} is read-only", &[&name]));
        return true;
    }
    match hit {
        Hit::Check { name, on } => {
            apply(shell, Edit::SetFieldValue { name, value: FieldValue::Check(!on) });
        }
        Hit::Radio { name, widget } => {
            apply(shell, Edit::SetFieldValue { name, value: FieldValue::Widget(widget) });
        }
        Hit::Text { name, text } => {
            shell.forms.open =
                Some(Dialog::Value(Value { name, kind: FormFieldKind::Text, text, picks: Vec::new(), multi: false, options: Vec::new() }));
        }
        Hit::Choice { name, kind, options, picks, multi } => {
            shell.forms.open = Some(Dialog::Value(Value { name, kind, text: String::new(), picks, multi, options }));
        }
    }
    true
}

/// What a click on a field asks for.
enum Hit {
    /// A check box, checked or not.
    Check { name: String, on: bool },
    /// A radio button, and the widget it is.
    Radio { name: String, widget: usize },
    /// A text field, and what it holds.
    Text { name: String, text: String },
    /// A choice field, its options and what is picked.
    Choice { name: String, kind: FormFieldKind, options: Vec<(String, String)>, picks: Vec<String>, multi: bool },
}

/// One field of the Fields panel.
struct Row {
    /// The name of the field.
    name: String,
    /// The kind of the field.
    kind: FormFieldKind,
    /// What the row says about the field when it is hovered.
    tip: String,
    /// The value of the field.
    value: String,
    /// The page the field is on.
    page: Option<usize>,
    /// Whether the field can be filled in.
    read_only: bool,
    /// Whether the field's properties can be changed.
    locked: bool,
}

impl Row {
    /// The row of a field of the document.
    fn of(field: &FormField) -> Row {
        let kind = field.kind;
        let page = field.widgets.first().and_then(|widget| widget.page);
        let tip = match page {
            Some(page) => fill("Page {} · {}", &[&(page + 1), &kind_label(kind)]),
            None => kind_label(kind).to_string(),
        };
        Row { name: field.name.clone(), kind, tip, value: field.display_value(), page, read_only: field.read_only(), locked: field.locked() }
    }
}

/// Whether a kind of field has a default value.
fn has_default(kind: FormFieldKind) -> bool {
    matches!(kind, FormFieldKind::Text | FormFieldKind::CheckBox | FormFieldKind::Radio | FormFieldKind::Combo | FormFieldKind::List)
}

/// Whether a kind of field takes a value.
fn fillable(kind: FormFieldKind) -> bool {
    matches!(kind, FormFieldKind::Text | FormFieldKind::CheckBox | FormFieldKind::Radio | FormFieldKind::Combo | FormFieldKind::List)
}

/// What a kind of field is called.
fn kind_label(kind: FormFieldKind) -> &'static str {
    match kind {
        FormFieldKind::Text => tr("Text"),
        FormFieldKind::CheckBox => tr("Check box"),
        FormFieldKind::Radio => tr("Radio"),
        FormFieldKind::PushButton => tr("Button"),
        FormFieldKind::Combo => tr("Drop-down"),
        FormFieldKind::List => tr("List"),
        FormFieldKind::Signature => tr("Signature"),
    }
}

/// The icon that stands for a kind of field in the Fields panel.
fn kind_icon(kind: FormFieldKind) -> IconName {
    match kind {
        FormFieldKind::Text => IconName::Type,
        FormFieldKind::CheckBox => IconName::SquareCheck,
        FormFieldKind::Radio => IconName::Circle,
        FormFieldKind::Combo => IconName::List,
        FormFieldKind::List => IconName::SymbolField,
        FormFieldKind::PushButton => IconName::Mouse,
        FormFieldKind::Signature => IconName::PenTool,
    }
}

/// The field and the widget under a point of a page, if any.
fn field_at(form: &[FormField], info: &PageInfo, page: usize, x: f32, y: f32) -> Option<(usize, usize)> {
    let [px, py] = user_point(info, x, y);
    for (index, field) in form.iter().enumerate() {
        for (widget, w) in field.widgets.iter().enumerate() {
            if w.page != Some(page) || w.hidden {
                continue;
            }
            if in_rect(w.rect, [px, py]) {
                return Some((index, widget));
            }
        }
    }
    None
}

/// Whether a point is inside a rectangle, whatever order its corners come in.
fn in_rect(rect: [f64; 4], point: [f64; 2]) -> bool {
    let [x0, y0, x1, y1] = rect;
    let (x0, x1) = (x0.min(x1), x0.max(x1));
    let (y0, y1) = (y0.min(y1), y0.max(y1));
    point[0] >= x0 && point[0] <= x1 && point[1] >= y0 && point[1] <= y1
}

/// The options of a text, separated by commas.
fn option_list(text: &str) -> Vec<String> {
    text.split(',').map(str::trim).filter(|option| !option.is_empty()).map(str::to_string).collect()
}

/// The names a table's cells take: `count` names after `base`, none of them a name taken.
fn free_names(taken: &[String], base: &str, count: usize) -> Option<Vec<String>> {
    let is_taken = |name: &str| taken.iter().any(|other| other == name);
    for start in 0..1000u32 {
        let names: Vec<String> = (0..count).map(|i| format!("{base}{}", start + u32::try_from(i).unwrap_or(0) + 1)).collect();
        if !names.iter().any(|name| is_taken(name)) {
            return Some(names);
        }
    }
    None
}

/// Moves the name at `index` one place earlier or later in the order.
fn move_name(names: &mut [String], index: usize, earlier: bool) {
    let to = if earlier { index.checked_sub(1) } else { index.checked_add(1) };
    let Some(to) = to else { return };
    if to >= names.len() {
        return;
    }
    names.swap(index, to);
}

/// Adds the fields the engine finds on the pages of the document.
fn detect(shell: &mut Shell) {
    let Some(id) = shell.active_id() else {
        shell.say(tr("Open a document first"));
        return;
    };
    // The engine finds the fields and adds them as one undoable step.
    match shell.session.auto_detect_fields(id, &[]) {
        Ok(names) => {
            if names.is_empty() {
                shell.say(tr("No form field was detected"));
                return;
            }
            shell.after_edit();
            shell.say(fill("Detected {} form field(s)", &[&names.len()]));
        }
        Err(why) => shell.say(why.to_string()),
    }
}

/// Prepares a form: the Fields panel, and the fields detected when the document has none.
fn prepare(shell: &mut Shell) {
    shell.show_panel(Panel::Fields);
    let empty = shell.active_doc().is_some_and(|doc| doc.form.is_empty() && doc.allows_modification());
    if empty {
        detect(shell);
    }
}

/// Sets the tab order of every page of the document.
fn tab_order(shell: &mut Shell, order: TabOrder) {
    let Some(doc) = shell.active_doc() else { return };
    let pages: Vec<usize> = (0..doc.info.pages.len()).collect();
    apply(shell, Edit::SetTabOrder { pages, order });
}

/// Asks for the data file to import.
fn import(shell: &mut Shell, ui: &mut Ui<'_>) {
    if shell.active_id().is_none() {
        shell.say(tr("Open a document first"));
        return;
    }
    ui.show_file_dialog(
        files::IMPORT_DATA,
        FileDialog::open_file()
            .title(tr("Import form data"))
            .filter(tr("Form data"), &["xfdf", "fdf", "xml", "csv", "txt", "tab", "tsv", "xdp"])
            .filter(tr("All files"), &["*"]),
    );
}

/// Opens the dialog that exports the form data.
fn open_export(shell: &mut Shell) {
    if shell.active_id().is_none() {
        shell.say(tr("Open a document first"));
        return;
    }
    let export = Export { format: DataFormat::Xfdf, comments: false, fields: true };
    shell.forms.open = Some(Dialog::Export(export));
}

/// Exports the data of the document and asks where to write it.
fn export_data(shell: &mut Shell, export: Export) {
    let Some(id) = shell.active_id() else { return };
    let bytes = match shell.session.export_data(id, export.format, export.comments, export.fields) {
        Ok(bytes) => bytes,
        Err(why) => {
            shell.say(why.to_string());
            return;
        }
    };
    let name = shell.active_doc().map_or_else(|| "form-data".to_string(), |doc| files::with_extension(&doc.name, extension(export.format)));
    shell.forms.pending = Some(Pending { name, bytes, asked: false });
}

/// Writes the exported data to the file the user chose.
fn export_file(shell: &mut Shell, ui: &mut Ui<'_>) {
    let Some(pending) = shell.forms.pending.as_mut() else { return };
    if !pending.asked {
        pending.asked = true;
        ui.show_file_dialog(
            EXPORT_FILE,
            FileDialog::save_file().title(tr("Export the form data")).file_name(&pending.name).filter(tr("Data files"), &["*"]),
        );
        return;
    }
    match ui.file_dialog_outcome(EXPORT_FILE) {
        Some(FileDialogOutcome::Chosen(paths)) => {
            let path = paths.first().cloned();
            let Some(pending) = shell.forms.pending.take() else { return };
            let Some(path) = path else { return };
            match files::write(&path, &pending.bytes) {
                Ok(()) => shell.say(fill("Exported {}", &[&path.display()])),
                Err(why) => shell.say(why),
            }
        }
        Some(_) => shell.forms.pending = None,
        None => {}
    }
}

/// The extension a format is written with.
fn extension(format: DataFormat) -> &'static str {
    match format {
        DataFormat::Xfdf => "xfdf",
        DataFormat::Fdf => "fdf",
        DataFormat::Xml => "xml",
        DataFormat::Csv => "csv",
        DataFormat::Txt => "txt",
        DataFormat::Xdp => "xdp",
    }
}

/// Opens the dialog that adds a field of a kind to the current page.
fn open_add(shell: &mut Shell, kind: AddKind) {
    let page = shell.active_tab().map(|tab| tab.view.page).unwrap_or(0);
    let pages = shell.active_doc().map_or(1, |doc| doc.info.pages.len().max(1));
    let (width, height) = kind.default_size();
    let add = Add {
        kind,
        name: String::new(),
        page: page.min(pages - 1),
        pages,
        left: 72.0,
        top: 72.0,
        width,
        height,
        multiline: false,
        options: String::new(),
        export: "Choice1".to_string(),
        group: String::new(),
        caption: String::new(),
        rows: 4,
        columns: 2,
    };
    shell.forms.open = Some(Dialog::Add(add));
}

/// Adds the field the dialog collected.
fn add_field(shell: &mut Shell, add: Add) {
    let Some(doc) = shell.active_doc() else {
        shell.say(tr("Open a document first"));
        return;
    };
    let Some(info) = doc.info.pages.get(add.page) else {
        shell.say(tr("This page is not in the document"));
        return;
    };
    let rect = user_rect(info, [add.left as f32, add.top as f32, (add.left + add.width) as f32, (add.top + add.height) as f32]);
    let name = add.name.trim();
    let name = (!name.is_empty()).then(|| name.to_string());
    let mut edits = add.edits(&doc.form, rect, name);
    if edits.is_empty() {
        shell.say(tr("Nothing was added"));
        return;
    }
    let label = fill("Add {}", &[&add.kind.label()]);
    let edit = if edits.len() == 1 { edits.remove(0) } else { Edit::Batch { label, edits } };
    apply(shell, edit);
}

impl Add {
    /// The edits that add what the dialog collected.
    fn edits(&self, form: &[FormField], rect: [f64; 4], name: Option<String>) -> Vec<Edit> {
        match self.kind {
            AddKind::TextTable => self.table_edits(form, rect),
            _ => vec![Edit::AddField { page: self.page, rect, kind: self.new_field(), name }],
        }
    }

    /// The field the dialog describes.
    fn new_field(&self) -> NewField {
        match self.kind {
            AddKind::Text | AddKind::TextTable => NewField::Text { multiline: self.multiline },
            AddKind::CheckBox => NewField::CheckBox,
            AddKind::Radio => {
                let group = self.group.trim();
                let export = self.export.trim();
                let export = if export.is_empty() { "Choice1" } else { export };
                NewField::Radio { group: (!group.is_empty()).then(|| group.to_string()), export: export.to_string() }
            }
            AddKind::Combo => NewField::Combo { options: option_list(&self.options), editable: false },
            AddKind::List => NewField::List { options: option_list(&self.options), multi: false },
            AddKind::Button => NewField::Button { caption: self.caption.clone() },
            AddKind::Image => NewField::Image,
            AddKind::Date => NewField::Date,
            AddKind::Signature => NewField::Signature,
        }
    }

    /// The text fields of a table, one in each cell of the rectangle.
    fn table_edits(&self, form: &[FormField], rect: [f64; 4]) -> Vec<Edit> {
        let rows = self.rows.max(1);
        let columns = self.columns.max(1);
        let taken: Vec<String> = form.iter().map(|field| field.name.clone()).collect();
        let base = self.name.trim();
        let base = if base.is_empty() { "Text" } else { base };
        let Some(names) = free_names(&taken, base, rows * columns) else { return Vec::new() };
        let [x0, y0, x1, y1] = rect;
        let width = (x1 - x0) / columns as f64;
        let height = (y1 - y0) / rows as f64;
        let mut edits = Vec::with_capacity(names.len());
        for (index, name) in names.into_iter().enumerate() {
            let row = index / columns;
            let column = index % columns;
            let cell = [x0 + column as f64 * width, y0 + row as f64 * height, x0 + (column + 1) as f64 * width, y0 + (row + 1) as f64 * height];
            edits.push(Edit::AddField { page: self.page, rect: cell, kind: NewField::Text { multiline: false }, name: Some(name) });
        }
        edits
    }
}

/// Opens the dialog that changes the properties of the picked field.
fn open_props(shell: &mut Shell) {
    let Some(name) = shell.forms.selected.clone() else {
        shell.say(tr("Pick a field in the Fields panel first"));
        return;
    };
    open_props_of(shell, &name);
}

/// Opens the dialog that changes the properties of a field.
fn open_props_of(shell: &mut Shell, name: &str) {
    let Some(doc) = shell.active_doc() else { return };
    let Some(field) = doc.form.iter().find(|field| field.name == name) else {
        shell.say(fill("This document has no field named {}", &[&name]));
        return;
    };
    let before = PropsBefore {
        name: field.name.clone(),
        tooltip: field.tooltip.clone().unwrap_or_default(),
        default_value: field.default.first().cloned().unwrap_or_default(),
        options: field.options.iter().map(|(_, display)| display.clone()).collect::<Vec<String>>().join(", "),
        read_only: field.read_only(),
        required: field.has(field_flags::REQUIRED),
        locked: field.locked(),
        multiline: field.has(field_flags::MULTILINE),
    };
    let props = Props {
        name: before.name.clone(),
        kind: field.kind,
        tooltip: before.tooltip.clone(),
        default_value: before.default_value.clone(),
        options: before.options.clone(),
        read_only: before.read_only,
        required: before.required,
        locked: before.locked,
        multiline: before.multiline,
        before,
    };
    shell.forms.open = Some(Dialog::Props(props));
}

/// Changes the properties of a field, as the dialog collected them.
fn set_props(shell: &mut Shell, draft: Props) {
    let before = &draft.before;
    let mut props = FieldProps::default();
    if draft.name != before.name {
        props.name = Some(draft.name.clone());
    }
    if draft.tooltip != before.tooltip {
        props.tooltip = Some(draft.tooltip.clone());
    }
    if draft.default_value != before.default_value {
        props.default_value = Some(Some(draft.default_value.clone()));
    }
    if draft.options != before.options {
        props.options = Some(option_list(&draft.options));
    }
    if draft.read_only != before.read_only {
        props.read_only = Some(draft.read_only);
    }
    if draft.required != before.required {
        props.required = Some(draft.required);
    }
    if draft.locked != before.locked {
        props.locked = Some(draft.locked);
    }
    if draft.multiline != before.multiline {
        props.multiline = Some(draft.multiline);
    }
    if props == FieldProps::default() {
        shell.say(tr("Nothing was changed"));
        return;
    }
    apply(shell, Edit::SetFieldProps { name: before.name.clone(), props: Box::new(props) });
}

/// Opens the dialog that sets the value of a field.
fn open_value(shell: &mut Shell, name: &str) {
    let Some(doc) = shell.active_doc() else { return };
    let Some(field) = doc.form.iter().find(|field| field.name == name) else {
        shell.say(fill("This document has no field named {}", &[&name]));
        return;
    };
    let value = Value {
        name: field.name.clone(),
        kind: field.kind,
        text: field.value.first().cloned().unwrap_or_default(),
        picks: field.export_values(),
        multi: field.has(field_flags::MULTI_SELECT),
        options: field.options.clone(),
    };
    shell.forms.open = Some(Dialog::Value(value));
}

/// Sets the value of a field, as the dialog collected it.
fn set_value(shell: &mut Shell, draft: Value) {
    let value = match draft.kind {
        FormFieldKind::Text => FieldValue::Text(draft.text),
        FormFieldKind::Combo | FormFieldKind::List => FieldValue::Choice(draft.picks),
        _ => return,
    };
    apply(shell, Edit::SetFieldValue { name: draft.name, value });
}

/// Opens the dialog that sets the order the calculated fields run in.
fn open_order(shell: &mut Shell) {
    let Some(doc) = shell.active_doc() else {
        shell.say(tr("Open a document first"));
        return;
    };
    let names: Vec<String> = doc.calculation_order().fields.iter().map(|field| field.name.clone()).collect();
    if names.is_empty() {
        shell.say(tr("This form has no calculated field"));
        return;
    }
    shell.forms.open = Some(Dialog::Order(Order { names }));
}

/// Draws the dialog that adds a field to a page.
fn draw_add(draft: &mut Add, ui: &mut Ui<'_>) -> Action {
    let mut ok = false;
    let mut cancel = false;
    ui.column().w(420.0).gap(8.0).children(|ui| {
        field_row(ui, tr("Name"), &mut draft.name, tr("the engine names it"));
        page_row(ui, draft);
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Left")).muted().w(90.0);
            ui.number_input(&mut draft.left, 0.0..=4000.0);
            ui.text(tr("Top")).muted().w(44.0);
            ui.number_input(&mut draft.top, 0.0..=4000.0);
        });
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Width")).muted().w(90.0);
            ui.number_input(&mut draft.width, 1.0..=4000.0);
            ui.text(tr("Height")).muted().w(56.0);
            ui.number_input(&mut draft.height, 1.0..=4000.0);
        });
        ui.text(tr("in points, from the top-left of the page as shown")).muted();
        add_options(ui, draft);
        buttons(ui, &mut ok, &mut cancel, tr("Add"));
    });
    if cancel {
        Action::Cancel
    } else if ok {
        Action::Add(draft.clone())
    } else {
        Action::Keep
    }
}

/// The options of the kind of field being added.
fn add_options(ui: &mut Ui<'_>, draft: &mut Add) {
    match draft.kind {
        AddKind::Text => {
            ui.checkbox(&mut draft.multiline, tr("Several lines"));
        }
        AddKind::Radio => {
            field_row(ui, tr("Group"), &mut draft.group, tr("a new group"));
            field_row(ui, tr("Value"), &mut draft.export, tr("Choice1"));
        }
        AddKind::Combo | AddKind::List => {
            field_row(ui, tr("Options"), &mut draft.options, tr("one, two, three"));
        }
        AddKind::Button => {
            field_row(ui, tr("Caption"), &mut draft.caption, tr("the label of the button"));
        }
        AddKind::TextTable => {
            ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                ui.text(tr("Rows")).muted().w(90.0);
                let mut rows = i32::try_from(draft.rows).unwrap_or(4);
                if ui.number_input(&mut rows, 1..=100).changed() {
                    draft.rows = usize::try_from(rows.max(1)).unwrap_or(4);
                }
                ui.text(tr("Columns")).muted().w(70.0);
                let mut columns = i32::try_from(draft.columns).unwrap_or(2);
                if ui.number_input(&mut columns, 1..=50).changed() {
                    draft.columns = usize::try_from(columns.max(1)).unwrap_or(2);
                }
            });
        }
        AddKind::CheckBox | AddKind::Image | AddKind::Date | AddKind::Signature => {}
    }
}

/// Draws the dialog that changes the properties of a field.
fn draw_props(draft: &mut Props, ui: &mut Ui<'_>) -> Action {
    let mut ok = false;
    let mut cancel = false;
    ui.column().w(420.0).gap(8.0).children(|ui| {
        field_row(ui, tr("Name"), &mut draft.name, "");
        field_row(ui, tr("Tooltip"), &mut draft.tooltip, "");
        if has_default(draft.kind) {
            field_row(ui, tr("Default"), &mut draft.default_value, "");
        }
        if matches!(draft.kind, FormFieldKind::Combo | FormFieldKind::List) {
            field_row(ui, tr("Options"), &mut draft.options, tr("one, two, three"));
        }
        ui.row().w_fill().gap(12.0).children(|ui| {
            ui.checkbox(&mut draft.read_only, tr("Read-only"));
            ui.checkbox(&mut draft.required, tr("Required"));
            ui.checkbox(&mut draft.locked, tr("Locked"));
        });
        if draft.kind == FormFieldKind::Text {
            ui.checkbox(&mut draft.multiline, tr("Several lines"));
        }
        buttons(ui, &mut ok, &mut cancel, tr("Apply"));
    });
    if cancel {
        Action::Cancel
    } else if ok {
        Action::Props(draft.clone())
    } else {
        Action::Keep
    }
}

/// Draws the dialog that sets the value of a field.
fn draw_value(draft: &mut Value, ui: &mut Ui<'_>) -> Action {
    let mut ok = false;
    let mut cancel = false;
    ui.column().w(380.0).gap(8.0).children(|ui| {
        match draft.kind {
            FormFieldKind::Text => {
                let response = ui.text_input(&mut draft.text).autofocus().w_fill().response();
                if response.submitted() {
                    ok = true;
                }
            }
            FormFieldKind::Combo | FormFieldKind::List => {
                choice(ui, draft);
            }
            _ => {}
        }
        buttons(ui, &mut ok, &mut cancel, tr("Set"));
    });
    if cancel {
        Action::Cancel
    } else if ok {
        Action::Value(draft.clone())
    } else {
        Action::Keep
    }
}

/// Draws the choice of a drop-down or a list box.
fn choice(ui: &mut Ui<'_>, draft: &mut Value) {
    if draft.multi {
        for (export, display) in &draft.options {
            let mut on = draft.picks.iter().any(|pick| pick == export);
            if ui.checkbox(&mut on, display.clone()).response().changed() {
                if on {
                    if !draft.picks.iter().any(|pick| pick == export) {
                        draft.picks.push(export.clone());
                    }
                } else {
                    draft.picks.retain(|pick| pick != export);
                }
            }
        }
        return;
    }
    let mut options: Vec<(String, String)> = vec![(String::new(), tr("(none)").to_string())];
    options.extend(draft.options.iter().cloned());
    let mut picked = draft.picks.first().cloned().unwrap_or_default();
    if ui.select(&mut picked, &options).w_fill().changed() {
        draft.picks = if picked.is_empty() { Vec::new() } else { vec![picked] };
    }
}

/// Draws the dialog that says what to export.
fn draw_export(draft: &mut Export, ui: &mut Ui<'_>) -> Action {
    let mut ok = false;
    let mut cancel = false;
    ui.column().w(360.0).gap(8.0).children(|ui| {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(tr("Format")).muted().w(90.0);
            ui.select(&mut draft.format, &FORMATS).w_fill();
        });
        ui.checkbox(&mut draft.comments, tr("Comments"));
        ui.checkbox(&mut draft.fields, tr("Fields"));
        buttons(ui, &mut ok, &mut cancel, tr("Export"));
    });
    if cancel {
        Action::Cancel
    } else if ok {
        Action::Export(draft.clone())
    } else {
        Action::Keep
    }
}

/// Draws the dialog that sets the order the calculated fields run in.
fn draw_order(draft: &mut Order, ui: &mut Ui<'_>) -> Action {
    let mut ok = false;
    let mut cancel = false;
    let mut moved: Option<(usize, bool)> = None;
    ui.column().w(420.0).gap(8.0).children(|ui| {
        ui.text(tr("The order the calculated fields run in")).muted();
        ui.scroll().h(260.0).w(420.0).children(|ui| {
            for (index, name) in draft.names.iter().enumerate() {
                ui.row().w_fill().gap(6.0).items_center().children(|ui| {
                    ui.text(name.clone()).truncate();
                    ui.spacer();
                    if ui.button("\u{2191}").small().ghost().disabled(index == 0).clicked() {
                        moved = Some((index, true));
                    }
                    if ui.button("\u{2193}").small().ghost().disabled(index + 1 == draft.names.len()).clicked() {
                        moved = Some((index, false));
                    }
                });
            }
        });
        buttons(ui, &mut ok, &mut cancel, tr("Apply"));
    });
    if let Some((index, earlier)) = moved {
        move_name(&mut draft.names, index, earlier);
    }
    if cancel {
        Action::Cancel
    } else if ok {
        Action::Order(draft.names.clone())
    } else {
        Action::Keep
    }
}

/// A labelled line of a dialog: a name and what was typed in it.
fn field_row(ui: &mut Ui<'_>, label: &str, value: &mut String, placeholder: &str) {
    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
        ui.text(label).muted().w(90.0);
        ui.text_input(value).placeholder(placeholder).w_fill();
    });
}

/// The line of a dialog that names the page the field goes on.
fn page_row(ui: &mut Ui<'_>, draft: &mut Add) {
    ui.row().w_fill().gap(8.0).items_center().children(|ui| {
        ui.text(tr("Page")).muted().w(90.0);
        let mut page = i32::try_from(draft.page + 1).unwrap_or(1);
        let last = i32::try_from(draft.pages).unwrap_or(1).max(1);
        if ui.number_input(&mut page, 1..=last).changed() {
            draft.page = usize::try_from(page.max(1) - 1).unwrap_or(0).min(draft.pages.saturating_sub(1));
        }
    });
}

/// The buttons of a dialog: whether they were pressed.
fn buttons(ui: &mut Ui<'_>, ok: &mut bool, cancel: &mut bool, label: &str) {
    ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
        if ui.button(tr("Cancel")).clicked() {
            *cancel = true;
        }
        if ui.button(label).primary().clicked() {
            *ok = true;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_inside_a_widget_is_found() {
        let rect = [10.0, 20.0, 40.0, 60.0];
        assert!(in_rect(rect, [20.0, 30.0]));
        assert!(in_rect(rect, [10.0, 20.0]));
        assert!(in_rect(rect, [40.0, 60.0]));
        assert!(!in_rect(rect, [9.0, 30.0]));
        assert!(!in_rect(rect, [20.0, 61.0]));
    }

    #[test]
    fn a_rectangle_with_its_corners_the_other_way_is_read_the_same() {
        assert!(in_rect([40.0, 60.0, 10.0, 20.0], [20.0, 30.0]));
        assert!(!in_rect([40.0, 60.0, 10.0, 20.0], [50.0, 30.0]));
    }

    #[test]
    fn options_are_read_as_a_list() {
        assert_eq!(option_list(" one, two ,, three "), vec!["one", "two", "three"]);
        assert!(option_list("").is_empty());
        assert!(option_list(" , ").is_empty());
    }

    #[test]
    fn a_table_names_its_cells_after_the_first_free_names() {
        let taken = vec!["Text1".to_string(), "Text2".to_string()];
        assert_eq!(free_names(&taken, "Text", 2), Some(vec!["Text3".to_string(), "Text4".to_string()]));
        assert_eq!(free_names(&[], "Cell", 1), Some(vec!["Cell1".to_string()]));
    }

    #[test]
    fn a_field_moves_one_place_in_the_order() {
        let mut names = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        move_name(&mut names, 2, true);
        assert_eq!(names, vec!["a", "c", "b"]);
        move_name(&mut names, 0, true);
        assert_eq!(names, vec!["a", "c", "b"]);
        move_name(&mut names, 2, false);
        assert_eq!(names, vec!["a", "c", "b"]);
    }
}
