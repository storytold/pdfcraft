/// The kinds of field, as `field.type` names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldType {
    Text,
    CheckBox,
    RadioButton,
    ComboBox,
    ListBox,
    Button,
    Signature,
}

impl FieldType {
    pub fn name(self) -> &'static str {
        match self {
            FieldType::Text => "text",
            FieldType::CheckBox => "checkbox",
            FieldType::RadioButton => "radiobutton",
            FieldType::ComboBox => "combobox",
            FieldType::ListBox => "listbox",
            FieldType::Button => "button",
            FieldType::Signature => "signature",
        }
    }
}

/// `display.*`: visible, hidden, noPrint, noView.
pub const DISPLAY_VISIBLE: i32 = 0;

pub const DISPLAY_HIDDEN: i32 = 1;

pub const DISPLAY_NO_PRINT: i32 = 2;

pub const DISPLAY_NO_VIEW: i32 = 3;

/// Where a signature field stands, as `signatureInfo().status` and `signatureValidate()` report
/// it (ISO 32000-2 12.7.5.5: a signature field without a signature dictionary as its value is
/// unsigned).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SignatureState {
    /// No signature in the field.
    #[default]
    Unsigned,
    /// Signed, but whether the signature is valid could not be established (an untrusted signer,
    /// say).
    Unknown,
    /// Signed, and the signature fails its check.
    Invalid,
    /// Signed, intact and by a trusted signer.
    Valid,
}

impl SignatureState {
    /// The status number scripts read: 0 unsigned, 1 unknown, 2 invalid, 4 valid (3, valid with
    /// the signer's identity unverified, is reported as unknown, which is what PdfCraft can say
    /// of such a signature).
    pub fn status(self) -> i32 {
        match self {
            SignatureState::Unsigned => 0,
            SignatureState::Unknown => 1,
            SignatureState::Invalid => 2,
            SignatureState::Valid => 4,
        }
    }
}

/// `signatureInfo().status` and `signatureValidate()` of a field that is not a signature field.
pub const NOT_A_SIGNATURE_FIELD: i32 = -1;

/// A field as scripts see it.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldState {
    pub name: String,
    /// Stable PDF object identity, absent for synthetic name-only callers.
    pub object_id: Option<u64>,
    /// Runtime instance token; retired field references cannot alias reused PDF numbers.
    pub instance_id: u64,
    pub kind: FieldType,
    /// Text: the text. Check box / radio: the selected export value (empty when off). Choice:
    /// the selected export values.
    pub value: Vec<String>,
    pub default: Vec<String>,
    /// False when a PDF default stream was not decoded; reset must preserve the live value.
    pub default_known: bool,
    pub readonly: bool,
    pub required: bool,
    pub display: i32,
    /// Choice options (export value, display text); check boxes and radios: their export
    /// values, one per widget.
    pub options: Vec<(String, String)>,
    pub char_limit: Option<usize>,
    /// `textColor` / `fillColor` as Acrobat colour arrays (`["RGB", r, g, b]` etc.), when set.
    pub text_color: Option<std::sync::Arc<[String]>>,
    pub fill_color: Option<std::sync::Arc<[String]>>,
    /// Signature fields: whether the field is signed, and how its signature checks.
    pub signature: SignatureState,
    /// Normal push-button caption, when this is a button.
    pub caption: Option<String>,
    /// A setter ran, even if its text equals widget 0: other widgets may differ.
    pub caption_written: bool,
    pub rect: Option<[f64; 4]>,
    pub page_rotation: i64,
    pub page_crop: [f64; 4],
    pub stroke_color: Option<std::sync::Arc<[String]>>,
    pub text_size: f64,
    pub line_width: f64,
    pub border_style: String,
    pub user_name: String,
    pub icon: Option<u64>,
    pub caption_mixed: bool,
    pub icon_mixed: bool,
    pub icon_written: bool,
    /// JavaScript actions a script installed with `setAction` during this run, by trigger
    /// (`MouseUp`, `MouseDown`, `MouseEnter`, `MouseExit`, `OnFocus`, `OnBlur`, `Keystroke`,
    /// `Validate`, `Calculate`, `Format`), the last one for each trigger. Empty in a snapshot:
    /// the host reads the document's own actions from the PDF.
    pub actions: Vec<(String, String)>,
}

impl FieldState {
    /// Construct a field snapshot with explicit defaults for optional appearance and interaction state.
    pub fn new(name: impl Into<String>, kind: FieldType, value: Vec<String>) -> FieldState {
        FieldState {
            name: name.into(),
            object_id: None,
            instance_id: 0,
            kind,
            value,
            default: Vec::new(),
            default_known: true,
            readonly: false,
            required: false,
            display: DISPLAY_VISIBLE,
            options: Vec::new(),
            char_limit: None,
            text_color: None,
            fill_color: None,
            signature: SignatureState::Unsigned,
            caption: None,
            caption_written: false,
            rect: None,
            page_rotation: 0,
            page_crop: [0.0; 4],
            stroke_color: None,
            text_size: 0.0,
            line_width: 1.0,
            border_style: "solid".into(),
            user_name: String::new(),
            icon: None,
            caption_mixed: false,
            icon_mixed: false,
            icon_written: false,
            actions: Vec::new(),
        }
    }

    pub(crate) fn single(&self) -> String {
        self.value.first().cloned().unwrap_or_default()
    }
}

/// The event a script runs for.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    /// `Keystroke`, `Validate`, `Calculate`, `Format`, `Mouse Up`, `Open`, …
    pub name: String,
    /// `Field`, `Doc`, `Page`, …
    pub kind: String,
    /// The field the event is for.
    pub target: Option<String>,
    /// Identity for an unambiguous event.target, even with duplicate field names.
    pub target_id: Option<u64>,
    pub value: String,
    pub change: String,
    pub will_commit: bool,
}

impl Event {
    /// A field event (`event.type` = "Field").
    pub fn field(name: &str, target: &str, value: &str) -> Event {
        Event {
            name: name.into(),
            kind: "Field".into(),
            target: Some(target.into()),
            target_id: None,
            value: value.into(),
            change: String::new(),
            will_commit: true,
        }
    }

    /// A document event (`event.type` = "Doc"), e.g. Open or WillSave.
    pub fn doc(name: &str) -> Event {
        Event {
            name: name.into(),
            kind: "Doc".into(),
            target: None,
            target_id: None,
            value: String::new(),
            change: String::new(),
            will_commit: false,
        }
    }
}

/// About the document, for `this.numPages`, `this.info` and the like.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocInfo {
    /// Changes when history can replace an icon object under the same PDF reference.
    pub icon_epoch: u64,
    /// Revisions of referenced icons that can change independently across history.
    pub icon_versions: std::sync::Arc<std::collections::BTreeMap<u64, u64>>,
    pub file_name: String,
    pub num_pages: usize,
    /// The current page, 0-based.
    pub page: usize,
    /// Document information (`this.info.title` etc.): lower-case key, value.
    pub info: Vec<(String, String)>,
    /// Effective page boxes in PDF user space, ordered media, crop, bleed, trim, art.
    pub page_boxes: Vec<[[f64; 4]; 5]>,
    /// Clockwise page rotations, normalized to 0, 90, 180 or 270 degrees.
    pub page_rotations: Vec<i64>,
    /// The document has an XFA form, so scripts see `xfa_installed`.
    pub xfa: bool,
    /// The page templates, with whether each is hidden (`this.templates`, #1429).
    pub templates: Vec<(String, bool)>,
    pub zoom: f64,
    pub runtime_highlight: bool,
    /// The document's layers (optional content groups), for `getOCGs`, in the viewer's order.
    pub layers: Vec<crate::Layer>,
}

/// The icon a script's message shows: `app.alert`'s `nIcon` and `xfa.host.messageBox`'s
/// icon, numbered 0 to 3 in the JavaScript for Acrobat API Reference and the XFA
/// specification alike.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MessageIcon {
    /// 0, the default.
    #[default]
    Error,
    /// 1.
    Warning,
    /// 2.
    Question,
    /// 3.
    Status,
}

impl MessageIcon {
    /// The icon numbered `code`; a missing, fractional or out-of-range number is the default.
    pub fn from_code(code: Option<f64>) -> MessageIcon {
        match whole_code(code) {
            Some(1) => MessageIcon::Warning,
            Some(2) => MessageIcon::Question,
            Some(3) => MessageIcon::Status,
            _ => MessageIcon::Error,
        }
    }

    /// A stable name for tools and logs: `error`, `warning`, `question` or `status`.
    pub fn name(self) -> &'static str {
        match self {
            MessageIcon::Error => "error",
            MessageIcon::Warning => "warning",
            MessageIcon::Question => "question",
            MessageIcon::Status => "status",
        }
    }
}

/// The buttons a script's message offers: `app.alert`'s `nType` and `xfa.host.messageBox`'s
/// buttons, numbered 0 to 3 in both references.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MessageButtons {
    /// 0, the default.
    #[default]
    Ok,
    /// 1.
    OkCancel,
    /// 2.
    YesNo,
    /// 3.
    YesNoCancel,
}

impl MessageButtons {
    /// The buttons numbered `code`; a missing, fractional or out-of-range number is the default.
    pub fn from_code(code: Option<f64>) -> MessageButtons {
        match whole_code(code) {
            Some(1) => MessageButtons::OkCancel,
            Some(2) => MessageButtons::YesNo,
            Some(3) => MessageButtons::YesNoCancel,
            _ => MessageButtons::Ok,
        }
    }

    /// A stable name for tools and logs: `ok`, `ok_cancel`, `yes_no` or `yes_no_cancel`.
    pub fn name(self) -> &'static str {
        match self {
            MessageButtons::Ok => "ok",
            MessageButtons::OkCancel => "ok_cancel",
            MessageButtons::YesNo => "yes_no",
            MessageButtons::YesNoCancel => "yes_no_cancel",
        }
    }

    /// What a script receives when nobody picks a button (closing the dialog, no answer given):
    /// OK (1) when that is the only button, No (3) for Yes/No, otherwise Cancel (2).
    pub fn safe_default(self) -> u8 {
        match self {
            MessageButtons::Ok => 1,
            MessageButtons::YesNo => 3,
            MessageButtons::OkCancel | MessageButtons::YesNoCancel => 2,
        }
    }

    /// The number a script receives for `answer`, the button picked as the references number
    /// them (1 OK, 2 Cancel, 3 No, 4 Yes): no answer is [`MessageButtons::safe_default`], and OK
    /// where these buttons have none is Cancel. `None`: an answer these buttons can't give.
    pub fn reply(self, answer: Option<&str>) -> Option<u8> {
        let Some(answer) = answer else { return Some(self.safe_default()) };
        let n = match answer {
            "1" => 1,
            "2" => 2,
            "3" => 3,
            "4" => 4,
            _ => return None,
        };
        let accepted: &[u8] = match self {
            MessageButtons::Ok => &[1],
            MessageButtons::OkCancel => &[1, 2],
            MessageButtons::YesNo => &[3, 4],
            MessageButtons::YesNoCancel => &[2, 3, 4],
        };
        match n {
            1 if !accepted.contains(&1) => Some(2),
            n if accepted.contains(&n) => Some(n),
            _ => None,
        }
    }
}

/// `code` as one of the numbers 0 to 3 the references define, when it is exactly one.
fn whole_code(code: Option<f64>) -> Option<u8> {
    let c = code.filter(|c| c.is_finite() && c.fract() == 0.0 && (0.0..=3.0).contains(c))?;
    // In 0..=3 and whole, so the cast is exact.
    Some(c as u8)
}

/// A message a script showed (`app.alert`, `xfa.host.messageBox`), with the title, icon and
/// buttons it asked for. Its text and title are cut to a message's length.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub text: String,
    /// The dialog's title, when the script gave one.
    pub title: Option<String>,
    pub icon: MessageIcon,
    pub buttons: MessageButtons,
}

impl Message {
    /// A message with only text: no title, the default icon and an OK button.
    pub fn plain(text: impl Into<String>) -> Message {
        Message { text: text.into(), ..Default::default() }
    }

    /// Bytes of text the message holds, charged to a run's budget.
    pub(crate) fn bytes(&self) -> usize {
        self.text.len().saturating_add(self.title.as_ref().map_or(0, String::len))
    }
}

/// Something a script asked the viewer to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// `this.resetForm([names])` (empty: every field).
    Reset(Vec<String>),
    Print,
    /// `this.pageNum = n` (0-based).
    GoToPage(usize),
    LaunchUrl(String),
    /// `this.submitForm(url)`: never sent on PdfCraft's own.
    Submit(String),
    /// `field.setFocus()`.
    Focus(String),
    /// Focus a specific AcroForm field when several fields share its name.
    FocusField {
        name: String,
        object_id: u64,
    },
    Beep,
    Zoom(f64),
    Highlight(bool),
    /// `app.execMenuItem("SaveAs")` (XFA forms' Save buttons).
    SaveAs,
    /// `app.openDoc(cPath)`: the path as the script gave it (relative to this document's
    /// folder). A request only: the viewer asks the user before opening any file.
    OpenDoc(String),
    /// `this.exportDataObject(cName, …, nLaunch)`: the attached file `name`, to open (`nLaunch`
    /// 1 or 2) or to save (0).
    OpenAttachment {
        name: String,
        open: bool,
    },
    /// `app.execMenuItem("ShowHide…")`: show the side panel, or hide it when it is showing.
    ShowPanel(Panel),
    /// `template.spawn(nPage, bRename, bOverlay)` or `this.spawnPageFromTemplate(…)`: a page from
    /// template `name` at `page` (0-based), with its fields renamed or not, or laid over `page`.
    SpawnTemplate {
        name: String,
        page: usize,
        rename: bool,
        overlay: bool,
    },
    /// `template.hidden = hidden`.
    SetTemplateHidden {
        name: String,
        hidden: bool,
    },
}

/// A side panel a script can show or hide (`app.execMenuItem("ShowHideFileAttachment")`, …).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    /// The document's bookmarks (outline).
    Bookmarks,
    /// Page thumbnails.
    Pages,
    /// The files attached to the document.
    Attachments,
    /// The document's signatures and their validity.
    Signatures,
    /// The document's layers (optional content).
    Layers,
}

impl Panel {
    /// The panel's name in automation output, fixed whatever the variant is called.
    pub fn id(self) -> &'static str {
        match self {
            Panel::Bookmarks => "bookmarks",
            Panel::Pages => "pages",
            Panel::Attachments => "attachments",
            Panel::Signatures => "signatures",
            Panel::Layers => "layers",
        }
    }
}

/// What running a script did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    /// The runtime could not execute the callback safely.
    pub execution_refused: bool,
    /// Execution was refused before invoking any code in the retained realm.
    pub realm_untouched: bool,
    /// Sticky admission failure: callers must not commit a partial run, even if JS caught the error.
    pub reset_limit_exceeded: bool,
    /// Calculation exhaustion rejects script writeback even if the script catches the error.
    pub calculation_limit_exceeded: bool,
    /// `event.rc`: `false` rejects the keystroke or value.
    pub rc: bool,
    /// `event.value` after the script.
    pub value: String,
    /// Whether the script assigned `event.value`, even the value it already had.
    pub value_set: bool,
    pub change: String,
    /// Fields whose value or properties the script changed, as they are now.
    pub changed: Vec<FieldState>,
    /// Fields given a value by a Calculate script or a `field.value` assignment; their Format
    /// script must redraw the appearance.
    pub formatted: std::collections::BTreeSet<String>,
    /// The messages the script showed, in order.
    pub alerts: Vec<Message>,
    pub console: Vec<String>,
    pub requests: Vec<Request>,
    /// The script's error (syntax error, exception, or a limit reached), if it failed.
    pub error: Option<String>,
    /// Errors in the document-level scripts that ran first. Each is a script of its own: one
    /// that throws stops where it failed, and the others and the script itself still run (#3940).
    pub doc_errors: Vec<String>,
    /// The script's completion value (what the console prints), unless undefined.
    pub result: Option<String>,
    /// The timers of a document's retained realm as they stand after the run, in the order they
    /// were set (`app.setInterval`, `app.setTimeOut`); none from a one-off run.
    pub timers: Vec<crate::Timer>,
    /// Layers the script turned on or off (`ocg.state`), as they are now: their places in
    /// [`DocInfo::layers`], and whether each is on.
    pub layers: Vec<(usize, bool)>,
}

/// Bounds that keep a script from hanging the viewer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub loop_iterations: u64,
    pub recursion: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { loop_iterations: 1_000_000, recursion: 256 }
    }
}
