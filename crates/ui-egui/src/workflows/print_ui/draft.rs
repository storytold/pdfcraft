use super::properties_paper;
use super::setups::{self, PrinterSetup};
use super::{Binding, BookletSubset, Content, Layout, Orientation, PageOrder, SizeMode, Subset, print, spool};
use pdfcraft_engine::print::PAPERS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    All,
    Current,
    Range,
    /// The pages picked in the Pages panel or the organize grid when the dialog opened.
    Selected,
    /// Only the area chosen with Snapshot (`PrintDraft::area`).
    Area,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handling {
    Size,
    Poster,
    Multiple,
    Booklet,
    /// Shipping label: cut to the printed area, turned upright, one per sheet.
    Label,
}

/// The percent a custom scale can be (the dialog's field and a saved setting).
pub const CUSTOM_SCALE: std::ops::RangeInclusive<f64> = 1.0..=1000.0;

/// The resolutions the Print dialog offers for Print as image, in dots per inch.
pub const IMAGE_DPI: [f64; 3] = [150.0, 300.0, 600.0];

/// A driver's per-job settings can contain credentials. Never include them in debug output.
#[derive(Clone, PartialEq)]
pub struct PrivateDriverSettings(pub spool::DriverSettings);

impl std::fmt::Debug for PrivateDriverSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PrivateDriverSettings([redacted])")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PrintDraft {
    /// The unit the sheet size is shown in (Preferences).
    pub units: crate::units::Unit,
    /// The user chose the printer, so a list arriving late doesn't move it to the default.
    pub printer_picked: bool,
    /// `None` = Save as PDF.
    pub printer: Option<String>,
    pub copies: u32,
    pub collate: bool,
    pub grayscale: bool,
    /// `None` = the printer's own default (its Properties), as Acrobat does.
    pub duplex: Option<spool::Duplex>,
    pub which: Which,
    pub range: String,
    /// The pages `Which::Selected` prints (0-based, in page order); empty when none were picked.
    pub selected: Vec<usize>,
    /// The area Snapshot's Print area… asked for: (page, rectangle in display space, points, y up).
    pub area: Option<(usize, [f64; 4])>,
    pub subset: Subset,
    pub reverse: bool,
    pub handling: Handling,
    pub size: SizeMode,
    pub custom_scale: f64,
    pub per_sheet: usize,
    /// Pages per sheet: Custom, `cols` across by `rows` down instead of `per_sheet`.
    pub custom_grid: bool,
    pub cols: usize,
    pub rows: usize,
    pub order: PageOrder,
    pub border: bool,
    pub auto_rotate: bool,
    pub booklet_subset: BookletSubset,
    pub binding: Binding,
    /// Booklet creep compensation, points per sheet.
    pub creep: f64,
    pub poster_scale: f64,
    pub overlap: f64,
    pub cut_marks: bool,
    pub orientation: Orientation,
    pub content: Content,
    /// Print as image (Acrobat's Advanced Print Setup) at `dpi`.
    pub as_image: bool,
    pub dpi: f64,
    /// Print colours as black: the pages go as pure black and white pictures at `dpi`.
    pub black_only: bool,
    /// Index into the paper list: the standard sizes, then `custom_papers`.
    pub paper: usize,
    /// Paper sizes added with Custom…, kept with the settings.
    pub custom_papers: Vec<crate::print_paper::CustomPaper>,
    /// The custom paper being added: name, width and height as typed (the preferences' unit).
    pub custom_new: Option<(String, String, String)>,
    /// The paper chosen before Label put label stock in, so leaving Label gives it back (#3564).
    pub paper_before_label: Option<usize>,
    /// Whether the user has explicitly chosen or overridden the paper size.
    pub paper_overridden: bool,
    /// A remembered paper not yet available until this printer's catalog arrives.
    pub pending_setup_paper: Option<(String, String)>,
    /// The list of papers available for selection (standard PAPERS plus any detected from the driver).
    pub papers: Vec<(String, (f64, f64))>,
    /// The sheet shown in the preview (0-based).
    pub sheet: usize,
    pub current_page: usize,
    /// The printer driver's own options and the printer they were read for (Properties…, CUPS).
    pub driver_options: Option<(String, Vec<spool::PrinterOption>)>,
    /// Driver options set away from the printer's defaults, for `driver_options`' printer.
    pub driver_choices: std::collections::BTreeMap<String, String>,
    /// Settings for this draft only, never persisted with printer setups.
    pub driver_settings: Option<PrivateDriverSettings>,
    pub show_driver_options: bool,
    /// Why the printer's preferences window didn't open (Windows).
    pub driver_error: Option<String>,
    /// A per-job settings failure blocks printing until the choice is replaced or discarded.
    pub driver_settings_error: Option<String>,
    /// Label: turn a further 180°.
    pub label_flip: bool,
    /// Label: each page's printed area and text direction, read when Label is chosen
    /// ([`PdfCraftApp::read_label_crops`]); empty until then.
    pub crops: Vec<Option<print::Crop>>,
    /// The pages `crops` were read for, so a changed page selection reads them again.
    pub crop_pages: Option<Vec<usize>>,
    /// The printer whose options are being read in the background (CUPS runs `lpoptions`,
    /// which a stuck CUPS can hold up; #1818). The panel says so meanwhile.
    pub driver_options_loading: Option<String>,
    /// The printer whose papers and default paper are being read in the background.
    pub papers_loading: Option<String>,
    /// Whether each printer's driver takes two-sided settings, as read in the background for
    /// the printer picked (see [`TwoSidedSource`](super::TwoSidedSource)); `None` when it couldn't be read.
    pub two_sided: std::collections::BTreeMap<String, Option<bool>>,
    /// The paper, sizing and two-sided choice each printer was last printed with, the printer
    /// printed to last first; kept across restarts (#2001).
    pub setups: Vec<(String, PrinterSetup)>,
}

impl Default for PrintDraft {
    fn default() -> Self {
        PrintDraft {
            units: Default::default(),
            printer_picked: false,
            printer: None,
            copies: 1,
            collate: true,
            grayscale: false,
            duplex: None,
            which: Which::All,
            range: String::new(),
            selected: Vec::new(),
            area: None,
            subset: Subset::All,
            reverse: false,
            handling: Handling::Size,
            size: SizeMode::Fit,
            custom_scale: 100.0,
            per_sheet: 2,
            custom_grid: false,
            cols: 2,
            rows: 1,
            order: PageOrder::Horizontal,
            border: false,
            auto_rotate: true,
            booklet_subset: BookletSubset::BothSides,
            binding: Binding::Left,
            creep: 0.0,
            poster_scale: 200.0,
            overlap: 18.0,
            cut_marks: true,
            orientation: Orientation::Auto,
            content: Content::DocumentAndMarkups,
            as_image: false,
            black_only: false,
            dpi: 300.0,
            paper: 0,
            custom_papers: Vec::new(),
            custom_new: None,
            paper_before_label: None,
            paper_overridden: false,
            pending_setup_paper: None,
            papers: default_papers(),
            sheet: 0,
            current_page: 0,
            driver_options: None,
            driver_choices: Default::default(),
            driver_settings: None,
            show_driver_options: false,
            driver_error: None,
            driver_settings_error: None,
            label_flip: false,
            crops: Vec::new(),
            crop_pages: None,
            driver_options_loading: None,
            papers_loading: None,
            two_sided: Default::default(),
            setups: Vec::new(),
        }
    }
}

/// Standard fallback paper presets.
pub fn default_papers() -> Vec<(String, (f64, f64))> {
    PAPERS.iter().map(|(n, s)| (n.to_string(), *s)).collect()
}

impl PrintDraft {
    /// Apply a per-job driver dialog transactionally. Cancellation and errors keep the old choice.
    /// `opened` is the paper Properties opens on; `read_returned` reads what the accepted settings
    /// hold, so a paper or a turn chosen in the dialog becomes the draft's
    /// ([`properties_paper`](super::properties_paper)). It is not called when `opened` is unknown
    /// or the draft prints labels, since the answer could not be used.
    pub(super) fn driver_dialog_with(
        &mut self,
        dialog: impl FnOnce(&mut spool::Job) -> Result<bool, String>,
        opened: Option<spool::Paper>,
        read_returned: impl FnOnce(&spool::DriverSettings) -> Option<spool::Paper>,
    ) -> Result<bool, String> {
        let Some(printer) = self.printer.clone() else { return Ok(false) };
        let mut job = self.job("");
        if dialog(&mut job)? {
            let settings = job
                .driver_settings
                .filter(|s| s.printer() == printer)
                .ok_or_else(|| "The printer did not return settings for the selected printer.".to_string())?;
            let returned = if opened.is_some() && self.handling != Handling::Label { read_returned(&settings) } else { None };
            let chosen = properties_paper::chosen(&properties_paper::PropertiesPapers { opened, returned });
            self.driver_settings = Some(PrivateDriverSettings(settings));
            self.adopt_properties_paper(chosen);
            return Ok(true);
        }
        Ok(false)
    }
    /// Find the index of a paper in `self.papers` matching `size`, allowing for orientation.
    pub fn matching_paper(&self, size: (f64, f64)) -> Option<usize> {
        print::matching_paper(size).or_else(|| {
            self.papers.iter().position(|(_, p)| {
                ((p.0 - size.0).abs() <= 0.5 && (p.1 - size.1).abs() <= 0.5) || ((p.0 - size.1).abs() <= 0.5 && (p.1 - size.0).abs() <= 0.5)
            })
        })
    }

    /// Whether automatic paper detection for the selected printer is in progress and unresolved.
    ///
    /// When true, the user has not explicitly chosen or overridden the paper, and the selected
    /// printer's media sizes and default paper are still being read in the background off the GUI thread.
    pub fn papers_loading(&self) -> bool {
        let Some(p) = self.printer.as_deref() else { return false };
        (!self.paper_overridden || self.pending_setup_paper.as_ref().is_some_and(|(printer, _)| printer == p))
            && self.papers_loading.as_deref() == Some(p)
    }

    /// Drop forms from the old printer, while keeping standard and app-added custom papers.
    pub fn change_printer_papers(&mut self) {
        let is_driver = |idx: usize| idx >= PAPERS.len() && idx < self.papers.len();
        let current_driver = is_driver(self.paper);
        let before_driver = self.paper_before_label.is_some_and(is_driver);
        if current_driver {
            self.paper = 0;
        }
        if before_driver {
            self.paper_before_label = Some(0);
        }
        if current_driver || (self.handling == Handling::Label && before_driver) {
            self.paper_overridden = false;
        }
        self.pending_setup_paper = None;
        self.apply_printer_papers(Vec::new());
    }

    /// Refresh `self.papers` with driver-reported media sizes, preserving the current selection.
    pub fn update_printer_papers(&mut self) {
        self.update_printer_papers_with(None);
    }

    /// Refresh `self.papers` with driver-reported media sizes from an optional source or the driver.
    pub fn update_printer_papers_with(&mut self, source: Option<&super::PrinterPapersSource>) {
        let detected = if let Some(ref printer) = self.printer {
            if let Some(source) = source { source(printer) } else { spool::printer_papers(printer) }
        } else {
            Vec::new()
        };
        self.apply_printer_papers(detected);
    }

    /// Apply driver-reported media sizes to `self.papers`, preserving the current selection.
    pub fn apply_printer_papers(&mut self, detected: Vec<(String, (f64, f64))>) {
        let custom_paper_idx = self.paper.checked_sub(self.papers.len());
        let before_label_custom = self.paper_before_label.and_then(|idx| idx.checked_sub(self.papers.len()));
        let before_label = if before_label_custom.is_some() { None } else { self.paper_before_label.and_then(|idx| self.papers.get(idx).cloned()) };
        let current_name = self.paper_name().to_string();
        let current_size = self.paper_size();
        let mut papers = default_papers();
        for (name, size) in detected {
            if !(size.0 >= 72.0 && size.1 >= 72.0 && size.0.is_finite() && size.1.is_finite()) {
                continue;
            }
            let norm = (size.0.min(size.1), size.0.max(size.1));
            if !papers.iter().any(|(_, s)| {
                let s_norm = (s.0.min(s.1), s.0.max(s.1));
                (s_norm.0 - norm.0).abs() <= 0.5 && (s_norm.1 - norm.1).abs() <= 0.5
            }) {
                papers.push((name, size));
            }
        }
        self.papers = papers;
        if let Some(c_idx) = custom_paper_idx {
            if c_idx < self.custom_papers.len() {
                self.paper = self.papers.len() + c_idx;
            } else {
                self.paper = 0;
            }
        } else if let Some(pos) =
            self.papers.iter().position(|(n, s)| n == &current_name && (s.0 - current_size.0).abs() <= 0.5 && (s.1 - current_size.1).abs() <= 0.5)
        {
            self.paper = pos;
        } else if let Some(pos) = self.papers.iter().position(|(_, s)| (s.0 - current_size.0).abs() <= 0.5 && (s.1 - current_size.1).abs() <= 0.5) {
            self.paper = pos;
        } else {
            self.papers.push((current_name, current_size));
            self.paper = self.papers.len() - 1;
        }
        if let Some(c_idx) = before_label_custom {
            if c_idx < self.custom_papers.len() {
                self.paper_before_label = Some(self.papers.len() + c_idx);
            } else {
                self.paper_before_label = None;
            }
        } else {
            self.paper_before_label = before_label.map(|(name, size)| {
                if let Some(pos) = self.papers.iter().position(|(n, s)| n == &name && (s.0 - size.0).abs() <= 0.5 && (s.1 - size.1).abs() <= 0.5) {
                    pos
                } else if let Some(pos) = self.papers.iter().position(|(_, s)| (s.0 - size.0).abs() <= 0.5 && (s.1 - size.1).abs() <= 0.5) {
                    pos
                } else {
                    self.papers.push((name, size));
                    self.papers.len() - 1
                }
            });
        }
    }

    /// Auto-select the printer's configured default paper (from DEVMODE / driver settings).
    pub fn auto_select_default_paper(&mut self) {
        self.auto_select_default_paper_with(None);
    }

    /// Auto-select the printer's default paper using an optional source (or DEVMODE / driver settings).
    pub fn auto_select_default_paper_with(&mut self, source: Option<&super::DefaultPaperSource>) {
        if let Some(ref printer) = self.printer {
            let detected = if let Some(source) = source { source(printer) } else { spool::printer_default_paper(printer) };
            self.apply_default_paper(detected);
        }
    }

    /// Apply the detected default paper.
    pub fn apply_default_paper(&mut self, detected: Option<(String, (f64, f64))>) {
        if let Some((name, size)) = detected
            && let Some(pos) = self.find_or_add_paper(name, size)
        {
            if self.handling == Handling::Label {
                if !self.paper_overridden {
                    self.paper_before_label = Some(pos);
                }
            } else {
                self.paper = pos;
            }
        }
    }

    /// Locate `(name, size)` in `self.papers`, or append it if missing. Returns the paper index.
    pub fn find_or_add_paper(&mut self, name: String, size: (f64, f64)) -> Option<usize> {
        if !(size.0 >= 72.0 && size.1 >= 72.0 && size.0.is_finite() && size.1.is_finite()) {
            return None;
        }
        if let Some(pos) = print::matching_paper(size) {
            Some(pos)
        } else if !name.is_empty() {
            let norm = (size.0.min(size.1), size.0.max(size.1));
            if let Some(pos) = self.papers.iter().position(|(n, s)| {
                n.eq_ignore_ascii_case(&name) && {
                    let s_norm = (s.0.min(s.1), s.0.max(s.1));
                    (s_norm.0 - norm.0).abs() <= 1.0 && (s_norm.1 - norm.1).abs() <= 1.0
                }
            }) {
                Some(pos)
            } else if let Some(pos) = self.matching_paper(size) {
                Some(pos)
            } else {
                self.papers.push((name, size));
                Some(self.papers.len() - 1)
            }
        } else if let Some(pos) = self.matching_paper(size) {
            Some(pos)
        } else {
            let custom_name = format!("{:.1} x {:.1} pt", size.0, size.1);
            self.papers.push((custom_name, size));
            Some(self.papers.len() - 1)
        }
    }

    /// Apply paper size and orientation chosen in printer properties or page setup.
    /// Returns whether the paper was taken; a refused paper leaves the size and orientation as they were.
    pub fn apply_driver_paper(&mut self, name: String, size: (f64, f64)) -> bool {
        if let Some(pos) = self.find_or_add_paper(name, size) {
            self.pending_setup_paper = None;
            self.paper_overridden = true;
            self.paper = pos;
            if size.0 > size.1 {
                self.orientation = Orientation::Landscape;
            } else if size.1 > size.0 {
                self.orientation = Orientation::Portrait;
            }
            return true;
        }
        false
    }

    /// Choose Page Sizing & Handling. Label loads label stock and remembers the paper it
    /// replaced; leaving Label gives that paper back, unless another one was picked meanwhile.
    pub fn set_handling(&mut self, handling: Handling) {
        let leaving_label = self.handling == Handling::Label && handling != Handling::Label;
        self.handling = handling;
        self.sheet = 0;
        if handling == Handling::Label {
            // A label goes on label stock.
            if self.paper != print::LABEL_PAPER {
                self.paper_before_label = Some(self.paper);
                self.paper = print::LABEL_PAPER;
            }
        } else if leaving_label
            && let Some(paper) = self.paper_before_label.take()
            && self.paper == print::LABEL_PAPER
        {
            self.paper = paper;
        }
    }

    /// Remember this draft's paper, sizing, two-sided and Reverse pages choices for its printer,
    /// after printing to it (#2001). Save as PDF has none to remember.
    pub fn remember_setup(&mut self) {
        let Some(printer) = self.printer.clone() else { return };
        // Label's stock is that job's; the printer keeps the paper Label replaced.
        let paper = if self.handling == Handling::Label { self.paper_before_label.unwrap_or(self.paper) } else { self.paper };
        // By name, so a custom paper is found again however the list changes.
        let setup = PrinterSetup {
            paper: self.paper_name_at(paper).to_string(),
            size: self.size,
            custom_scale: self.custom_scale,
            duplex: self.duplex,
            reverse: self.reverse,
        };
        setups::record(&mut self.setups, &printer, setup);
    }

    /// Bring back what the chosen printer was last printed with, when it has been printed to
    /// (#2001); a printer never printed to keeps the dialog's choices, except that it prints
    /// in order: Reverse pages is the printer's own, so it doesn't follow the last printer to
    /// the next. While Label holds the label stock, the printer's paper is what leaving Label
    /// gives back. A custom paper taken off the list since leaves the paper as it is.
    pub fn apply_setup(&mut self) {
        self.pending_setup_paper = None;
        self.reverse = self.remembered_reverse();
        let Some(printer) = self.printer.as_deref() else { return };
        let Some(setup) = self.setups.iter().find(|(name, _)| name == printer).map(|(_, s)| s.clone()) else { return };
        self.size = setup.size;
        self.custom_scale = setup.custom_scale;
        self.duplex = setup.duplex;
        if let Some(paper) = self.paper_index(&setup.paper) {
            if self.handling == Handling::Label {
                self.paper_before_label = Some(paper);
            } else {
                self.paper = paper;
            }
            // The paper this printer was last printed on is a choice, as one made in the dialog:
            // the driver's default paper, read in the background (#5861), must not replace it.
            self.paper_overridden = true;
        } else {
            self.pending_setup_paper = Some((printer.to_owned(), setup.paper));
        }
        self.sheet = 0;
    }

    /// Resolve a remembered driver form only after this destination's catalog has arrived.
    pub fn resolve_setup_paper(&mut self) {
        let Some((printer, name)) = self.pending_setup_paper.clone() else { return };
        if self.printer.as_deref() != Some(printer.as_str()) {
            return;
        }
        if let Some(paper) = self.paper_index(&name) {
            self.pending_setup_paper = None;
            if self.handling == Handling::Label {
                self.paper_before_label = Some(paper);
            } else {
                self.paper = paper;
            }
            self.paper_overridden = true;
        }
    }

    /// Bring back only Reverse pages, for a dialog that opens on the printer it had last time:
    /// the other remembered choices carry over from the session, but this one starts over with
    /// each job, so the printer's own is what it opens with.
    pub fn apply_setup_reverse(&mut self) {
        self.reverse = self.remembered_reverse();
    }

    /// Whether the chosen printer was last printed with its pages reversed. A printer never
    /// printed to, and Save as PDF, print in order.
    fn remembered_reverse(&self) -> bool {
        let Some(printer) = self.printer.as_deref() else { return false };
        self.setups.iter().any(|(name, setup)| name == printer && setup.reverse)
    }

    /// The printer printed to last, while `printers` still lists it (#2001).
    pub fn last_printer<'a>(&self, printers: &'a [craft::print::ui::Printer]) -> Option<&'a craft::print::ui::Printer> {
        let (last, _) = self.setups.first()?;
        printers.iter().find(|p| p.name == *last)
    }

    /// The engine settings for this draft (page count and labels from the document).
    pub fn settings(&self, count: usize, labels: &[String]) -> Result<print::Settings, String> {
        let size = Layout::Size(match self.size {
            SizeMode::Custom(_) => SizeMode::Custom(self.custom_scale),
            m => m,
        });
        let paper = self.paper_size();
        let raster = self.raster();
        // A selected area prints alone, its one page sized like a page of its own: Size is its
        // only handling (the dialog offers no other while it is chosen).
        if self.which == Which::Area {
            let Some((page, area)) = self.area.filter(|(p, _)| *p < count) else {
                return Err("The selected area is no longer on a page of this document.".into());
            };
            return Ok(print::Settings {
                pages: vec![page],
                paper,
                orientation: self.orientation,
                layout: size,
                content: self.content,
                raster,
                crops: Vec::new(),
                area: Some(area),
            });
        }
        if self.cut_and_stack() && matches!(self.chosen_duplex(), Some(spool::Duplex::LongEdge | spool::Duplex::ShortEdge)) {
            return Err("Cut and stack needs Two-sided: Off. Print single-sided sheets.".into());
        }
        let range = match self.which {
            Which::All | Which::Selected | Which::Current | Which::Area => None,
            Which::Range => Some(self.range.clone()),
        };
        // Selected and Current are positions, not a typed range: a range would read numbers as
        // page labels first.
        let pages = match self.which {
            Which::Selected => print::select_listed(count, &self.selected, self.subset, self.reverse),
            Which::Current => print::select_listed(count, &[self.current_page], self.subset, self.reverse),
            Which::All | Which::Range | Which::Area => print::select_pages(count, range.as_deref(), labels, self.subset, self.reverse),
        }
        // What the person got wrong about what to print is said in their language: the engine hands
        // the wording over whole and the page numbers apart from it.
        .map_err(|e| e.said(&crate::i18n::words))?;
        let layout = match self.handling {
            Handling::Size => size,
            Handling::Multiple => {
                let grid = if self.custom_grid {
                    Layout::grid(self.cols, self.rows).ok_or_else(|| tl!("Columns and rows must each be 1 to 99.").to_string())?
                } else {
                    Layout::multiple(self.per_sheet)
                };
                match grid {
                    Layout::Multiple { cols, rows, per_sheet, custom, .. } => {
                        Layout::Multiple { cols, rows, per_sheet, order: self.order, border: self.border, auto_rotate: self.auto_rotate, custom }
                    }
                    other => other,
                }
            }
            Handling::Booklet => Layout::Booklet { subset: self.booklet_subset, binding: self.binding, creep: self.creep },
            Handling::Poster => Layout::Poster { scale: self.poster_scale, overlap: self.overlap, cut_marks: self.cut_marks },
            Handling::Label => Layout::Label { flip: self.label_flip },
        };
        Ok(print::Settings {
            pages,
            paper,
            orientation: self.orientation,
            layout,
            content: self.content,
            raster: self.raster(),
            crops: self.crops.clone(),
            area: None,
        })
    }

    /// Print as image: pictures at the chosen resolution, grey when grayscale is asked for, black
    /// and white when colours print as black (which prints as image by itself).
    fn raster(&self) -> Option<print::Raster> {
        (self.as_image || self.black_only).then_some(print::Raster {
            dpi: self.dpi,
            grayscale: self.grayscale,
            black_only: self.black_only,
            colour: None,
        })
    }

    /// Whether multiple pages per sheet should be cut and stacked into sorted piles.
    fn cut_and_stack(&self) -> bool {
        self.handling == Handling::Multiple && self.order == PageOrder::CutStack
    }

    /// Whether the chosen printer's driver takes two-sided settings from other programs:
    /// `Some(false)` for one that keeps its own (no two-sided printing, or only manual two-sided in
    /// its Properties); `None` when unknown, and for Save as PDF. The printer list says when it
    /// knows; on Windows it lists the queues without asking their drivers (#3554), and the answer
    /// for the printer picked arrives in [`PrintDraft::two_sided`].
    pub fn printer_two_sided(&self) -> Option<bool> {
        self.two_sided.get(self.printer.as_ref()?).copied().flatten()
    }

    /// The Two-sided choice as the chosen printer can take it: long or short edge is left out for
    /// a printer whose driver doesn't take two-sided settings from other programs, so its own
    /// setting applies instead of the job being refused (#3208). Off and the printer's default
    /// stay as chosen: one-sided is accepted by every driver.
    fn chosen_duplex(&self) -> Option<spool::Duplex> {
        match self.duplex {
            Some(spool::Duplex::LongEdge | spool::Duplex::ShortEdge) if self.printer_two_sided() == Some(false) => None,
            chosen => chosen,
        }
    }

    /// The spooler job for this print: the dialog's copies, two-sided and colour settings, the
    /// driver options changed from the printer's defaults, and the chosen paper.
    pub fn job(&self, title: &str) -> spool::Job {
        spool::Job {
            printer: self.printer.clone(),
            copies: self.copies.max(1),
            collate: self.collate,
            // Cut and stack needs single-sided sheets, whatever the printer's default; a booklet
            // decides two-sided itself (#2707), as far as the driver takes it (#5772), leaving the
            // Two-sided choice as it was.
            duplex: if self.cut_and_stack() {
                Some(spool::Duplex::Off)
            } else if self.handling == Handling::Booklet {
                print::booklet_job_duplex(self.booklet_subset, self.printer_two_sided())
            } else {
                self.chosen_duplex()
            },
            scaling: spool::Scaling::Exact,
            grayscale: print::driver_needs_grayscale(self.grayscale, self.raster().as_ref()),
            // Set when the copy sent is made grey (`spooler_copy`, #5806).
            grey_pages: false,
            title: title.to_string(),
            // Only for the printer the options were read from.
            options: match (&self.printer, &self.driver_options) {
                (Some(p), Some((read_for, _))) if p == read_for => self.driver_choices.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                _ => Vec::new(),
            }
            .into_iter()
            // The sheet the PDF was laid out on, not the queue's default paper.
            // A user's custom label is not a keyword from the driver's media catalog.
            .chain(Some(print::paper_media_option((!self.paper_is_custom()).then(|| self.paper_name()).as_deref(), self.paper_size())))
            .collect(),
            driver_settings: self.driver_settings.as_ref().filter(|s| self.printer.as_deref() == Some(s.0.printer())).map(|s| s.0.clone()),
            windows_route: Default::default(),
        }
    }
}

#[cfg(test)]
mod private_driver_tests {
    use super::*;

    fn settings(printer: &str, marker: u8) -> spool::DriverSettings {
        let mut bytes = vec![marker; 228];
        bytes[68..70].copy_from_slice(&220u16.to_le_bytes());
        bytes[70..72].copy_from_slice(&8u16.to_le_bytes());
        spool::DriverSettings::new(printer, spool::rgb::DevMode::from_bytes(bytes).unwrap())
    }

    #[test]
    fn driver_dialog_carries_private_bytes_to_the_spooler_and_preserves_cancel() {
        let mut draft = PrintDraft { printer: Some("Office".into()), copies: 3, duplex: Some(spool::Duplex::LongEdge), ..PrintDraft::default() };
        let accepted = settings("Office", 0x5a);
        draft
            .driver_dialog_with(
                |job| {
                    job.driver_settings = Some(accepted.clone());
                    Ok(true)
                },
                None,
                |_| None,
            )
            .unwrap();
        draft
            .driver_dialog_with(
                |job| {
                    assert!(job.driver_settings.is_some());
                    job.driver_settings = None;
                    Ok(false)
                },
                None,
                |_| None,
            )
            .unwrap();
        let mut sent = None;
        let mut fake_spooler = |job: spool::Job| sent = Some(job);
        fake_spooler(draft.job("fixture"));
        let job = sent.unwrap();
        assert!(job.driver_settings == Some(accepted.clone()));
        assert_eq!(job.copies, 3);
        assert_eq!(job.duplex, Some(spool::Duplex::LongEdge));
        assert!(!job.options.is_empty());
        assert!(!format!("{draft:?}").contains("90, 90"));
        assert!(
            draft
                .driver_dialog_with(
                    |job| {
                        job.driver_settings = None;
                        Ok(true)
                    },
                    None,
                    |_| None
                )
                .is_err()
        );
        assert!(
            draft
                .driver_dialog_with(
                    |job| {
                        job.driver_settings = Some(settings("Other", 1));
                        Ok(true)
                    },
                    None,
                    |_| None
                )
                .is_err()
        );
        assert!(draft.job("fixture").driver_settings == Some(accepted));
        draft.printer = Some("Other".into());
        assert!(draft.job("fixture").driver_settings.is_none());
        draft.printer = None;
        assert!(draft.job("fixture").driver_settings.is_none());
        assert!(PrintDraft::default().driver_settings.is_none());
    }

    const A3: (f64, f64) = (841.89, 1190.55);
    const A4: (f64, f64) = (595.28, 841.89);
    const LETTER: (f64, f64) = (612.0, 792.0);

    /// An Office draft on A4, as the dialog's paper control chose it.
    fn on_a4() -> PrintDraft {
        let mut draft = PrintDraft { printer: Some("Office".into()), ..PrintDraft::default() };
        draft.paper = draft.matching_paper(A4).unwrap();
        draft.paper_overridden = true;
        draft
    }

    /// Properties opens on `opened` and the user leaves it with `returned`.
    fn properties(draft: &mut PrintDraft, opened: Option<(f64, f64)>, returned: Option<(f64, f64)>) {
        let accepted = settings("Office", 7);
        let paper = |size| ("Driver".to_string(), size);
        draft
            .driver_dialog_with(
                |job| {
                    job.driver_settings = Some(accepted.clone());
                    Ok(true)
                },
                opened.map(paper),
                |_| returned.map(paper),
            )
            .unwrap();
        assert!(draft.driver_settings.is_some());
    }

    #[test]
    fn a_paper_chosen_in_properties_becomes_the_drafts() {
        let mut draft = on_a4();
        draft.orientation = Orientation::Auto;
        properties(&mut draft, Some(A3), Some(LETTER));
        assert_eq!(draft.paper_size(), LETTER);
        assert_eq!(draft.orientation, Orientation::Auto, "portrait is what Properties opened on, not a choice");
    }

    #[test]
    fn leaving_the_opening_paper_alone_keeps_the_dialogs_paper() {
        let mut draft = on_a4();
        draft.orientation = Orientation::Landscape;
        properties(&mut draft, Some(A3), Some(A3));
        assert_eq!(draft.paper_size(), A4, "only something else changed in Properties");
        assert_eq!(draft.orientation, Orientation::Landscape);
    }

    #[test]
    fn landscape_chosen_in_properties_keeps_the_dialogs_paper() {
        let mut draft = on_a4();
        properties(&mut draft, Some(A3), Some((A3.1, A3.0)));
        assert_eq!(draft.paper_size(), A4);
        assert_eq!(draft.orientation, Orientation::Landscape);
        let mut draft = on_a4();
        properties(&mut draft, Some(A3), Some((LETTER.1, LETTER.0)));
        assert_eq!(draft.paper_size(), LETTER);
        assert_eq!(draft.orientation, Orientation::Landscape);
    }

    const WIDE_A3: (f64, f64) = (A3.1, A3.0);

    #[test]
    fn a_landscape_opening_sheet_returned_unchanged_keeps_the_dialogs_orientation() {
        for orientation in [Orientation::Auto, Orientation::Portrait] {
            let mut draft = on_a4();
            draft.orientation = orientation;
            properties(&mut draft, Some(WIDE_A3), Some(WIDE_A3));
            assert_eq!(draft.paper_size(), A4);
            assert_eq!(draft.orientation, orientation);
        }
    }

    #[test]
    fn another_paper_on_a_landscape_queue_keeps_the_dialogs_orientation() {
        let mut draft = on_a4();
        draft.orientation = Orientation::Portrait;
        properties(&mut draft, Some(WIDE_A3), Some((LETTER.1, LETTER.0)));
        assert_eq!(draft.paper_size(), LETTER);
        assert_eq!(draft.orientation, Orientation::Portrait, "landscape is what Properties opened on, not a choice");
    }

    #[test]
    fn portrait_chosen_on_a_landscape_queue_is_taken() {
        let mut draft = on_a4();
        draft.orientation = Orientation::Landscape;
        properties(&mut draft, Some(WIDE_A3), Some(A3));
        assert_eq!(draft.paper_size(), A4);
        assert_eq!(draft.orientation, Orientation::Portrait);
        let mut draft = on_a4();
        draft.orientation = Orientation::Landscape;
        properties(&mut draft, Some(WIDE_A3), Some(LETTER));
        assert_eq!(draft.paper_size(), LETTER);
        assert_eq!(draft.orientation, Orientation::Portrait);
    }

    #[test]
    fn the_returned_paper_is_read_only_when_it_can_be_used() {
        let reads = std::cell::Cell::new(0);
        let accept = |job: &mut spool::Job| {
            job.driver_settings = Some(settings("Office", 7));
            Ok(true)
        };
        let read = |_: &spool::DriverSettings| {
            reads.set(reads.get() + 1);
            Some(("Driver".to_string(), A4))
        };
        on_a4().driver_dialog_with(accept, None, read).unwrap();
        assert_eq!(reads.get(), 0, "no opening paper: the answer is thrown away");
        let mut label = on_a4();
        label.set_handling(Handling::Label);
        label.driver_dialog_with(accept, Some(("Driver".to_string(), A3)), read).unwrap();
        assert_eq!(reads.get(), 0, "label stock keeps its own paper");
        on_a4().driver_dialog_with(accept, Some(("Driver".to_string(), A3)), read).unwrap();
        assert_eq!(reads.get(), 1);
    }

    #[test]
    fn a_refused_small_turned_sheet_keeps_the_size_and_the_orientation() {
        for orientation in [Orientation::Auto, Orientation::Portrait, Orientation::Landscape] {
            let mut draft = on_a4();
            draft.orientation = orientation;
            draft.paper_overridden = false;
            draft.pending_setup_paper = Some(("Office".into(), "Setup".into()));
            let papers = draft.papers.len();
            properties(&mut draft, Some(A3), Some((60.0, 40.0)));
            assert_eq!(draft.paper_size(), A4);
            assert_eq!(draft.orientation, orientation);
            assert_eq!(draft.papers.len(), papers);
            assert!(!draft.paper_overridden);
            assert!(draft.pending_setup_paper.is_some());
        }
    }

    #[test]
    fn a_custom_size_from_properties_is_added() {
        let mut draft = on_a4();
        let before = draft.papers.len();
        properties(&mut draft, Some(A3), Some((300.0, 400.0)));
        assert_eq!(draft.paper_size(), (300.0, 400.0));
        assert_eq!(draft.papers.len(), before + 1);
    }

    #[test]
    fn a_driver_that_cannot_say_changes_nothing() {
        for (opened, returned) in [(None, Some(LETTER)), (Some(A3), None), (None, None)] {
            let mut draft = on_a4();
            properties(&mut draft, opened, returned);
            assert_eq!(draft.paper_size(), A4);
        }
    }

    #[test]
    fn label_stock_and_a_refused_dialog_keep_the_papers() {
        let mut draft = on_a4();
        draft.set_handling(Handling::Label);
        let (paper, orientation) = (draft.paper, draft.orientation);
        properties(&mut draft, Some(A3), Some((LETTER.1, LETTER.0)));
        assert_eq!((draft.paper, draft.orientation), (paper, orientation));
        let mut draft = on_a4();
        let cancelled = draft.driver_dialog_with(|_| Ok(false), None, |_| panic!("a cancelled dialog reads no paper"));
        assert_eq!(cancelled, Ok(false));
        let other = draft.driver_dialog_with(
            |job| {
                job.driver_settings = Some(settings("Other", 1));
                Ok(true)
            },
            Some(("Driver".to_string(), A3)),
            |_| panic!("settings for another printer are refused before any paper is read"),
        );
        assert!(other.is_err());
        assert_eq!(draft.paper_size(), A4);
    }
}
