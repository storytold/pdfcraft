//! Create a PDF ▸ Portfolio: several files of any type bundled, unchanged, into one PDF portfolio
//! (ISO 32000-2 §7.11.6) with a cover sheet that indexes them, as for a case file or an exhibit
//! packet. The files are embedded as they are, never converted, so a Word draft or an email stays
//! itself inside the portfolio. Files can be put in folders, nested as deep as needed.

use pdfcraft_organize::{ExhibitStyle, PortfolioFolder, PortfolioItem, PortfolioLayout, PortfolioSpec, exhibit_label, portfolio_folder_prefix};

use super::{Arc, EditError, Session};

/// One file to put in a portfolio.
#[derive(Clone, Debug, Default)]
pub struct PortfolioFile {
    /// The file name (any folder part is dropped), which is also its name in the portfolio.
    pub name: String,
    pub bytes: Arc<Vec<u8>>,
    /// What the file is ("Signed lease", "Deposition transcript"); shown in the file list and on
    /// the cover sheet.
    pub description: Option<String>,
    /// The document's own date (signed, filed, served) as the person typed it: `2026-03-01`,
    /// `3/1/2026` or `March 1, 2026`. See [`parse_document_date`].
    pub document_date: Option<String>,
    /// The file's last modification, in Unix seconds; `None` uses the time of creation.
    pub modified: Option<i64>,
    /// The folder it goes in, as a path: `Pleadings`, or `Discovery/Depositions` for a folder
    /// inside another. `None` or blank keeps it at the top level. See [`folder_path`].
    pub folder: Option<String>,
}

/// The folder names of a folder path as the person typed it, outermost first: the parts between
/// `/`, trimmed, blank ones dropped (`" Discovery / Depositions/"` gives `Discovery`,
/// `Depositions`). Empty for the top level.
pub fn folder_path(text: &str) -> Vec<&str> {
    text.split('/').map(str::trim).filter(|p| !p.is_empty()).collect()
}

/// The folders `files` name, each once (names that differ only in case are one folder, spelt as
/// it first appears), parents before children in the order they first appear, and each file's
/// folder as an index into them.
fn portfolio_folders(files: &[PortfolioFile]) -> (Vec<PortfolioFolder>, Vec<Option<usize>>) {
    let mut folders: Vec<PortfolioFolder> = Vec::new();
    let mut index: std::collections::HashMap<(Option<usize>, String), usize> = std::collections::HashMap::new();
    let placed = files
        .iter()
        .map(|file| {
            let mut at = None;
            for name in folder_path(file.folder.as_deref().unwrap_or("")) {
                let next = *index.entry((at, name.to_lowercase())).or_insert_with(|| {
                    folders.push(PortfolioFolder { name: name.to_string(), parent: at });
                    folders.len() - 1
                });
                at = Some(next);
            }
            at
        })
        .collect();
    (folders, placed)
}

/// The folder path of folder `at`, outermost first, as the cover sheet shows it.
fn folder_label(folders: &[PortfolioFolder], at: usize) -> String {
    let mut names = Vec::new();
    let mut next = Some(at);
    // Parents come before children, so each step goes to a smaller index and the walk ends.
    while let Some((f, folder)) = next.and_then(|f| folders.get(f).map(|folder| (f, folder))) {
        names.push(folder.name.as_str());
        next = folder.parent.filter(|&p| p < f);
    }
    names.reverse();
    names.join(" / ")
}

/// How a portfolio is labelled and shown.
#[derive(Clone, Debug)]
pub struct PortfolioOptions {
    /// The cover sheet's heading and the document title ("Smith v. Jones: Trial Exhibits").
    pub title: String,
    /// Optional lines under the heading on the cover sheet (case number, court, prepared by).
    pub note: Option<String>,
    pub exhibits: ExhibitStyle,
    /// The word before each exhibit mark ("Exhibit" gives "Exhibit A").
    pub prefix: String,
    pub layout: PortfolioLayout,
    /// The file (0-based, in list order) presented first; `None` presents the cover sheet.
    pub initial: Option<usize>,
}

impl Default for PortfolioOptions {
    fn default() -> Self {
        Self {
            title: "PDF Portfolio".into(),
            note: None,
            exhibits: ExhibitStyle::Letters,
            prefix: "Exhibit".into(),
            layout: PortfolioLayout::Details,
            initial: None,
        }
    }
}

/// A document date the person typed, as a calendar day: ISO (`2026-03-01`), US numeric
/// (`3/1/2026`, `03-01-2026`) or written out (`March 1, 2026`, `Mar 1 2026`, `1 March 2026`).
/// `Ok(None)` for blank, and an error naming the text for anything else.
pub fn parse_document_date(text: &str) -> Result<Option<chrono::NaiveDate>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    const FORMATS: [&str; 9] = ["%Y-%m-%d", "%m/%d/%Y", "%m-%d-%Y", "%B %d, %Y", "%B %d %Y", "%b %d, %Y", "%b %d %Y", "%d %B %Y", "%d %b %Y"];
    FORMATS
        .iter()
        .find_map(|f| chrono::NaiveDate::parse_from_str(text, f).ok())
        .map(Some)
        .ok_or_else(|| format!("{text:?} is not a date; write it like 2026-03-01, 3/1/2026 or March 1, 2026"))
}

impl Session {
    /// A new PDF portfolio of `files`, in order: a cover sheet titled and indexed by `options`,
    /// with each file embedded unchanged and listed with its exhibit label, description and
    /// dates. A viewer that shows portfolios presents the file list; any other viewer shows the
    /// cover sheet and the files in its Attachments panel.
    pub fn create_portfolio(&self, files: &[PortfolioFile], options: &PortfolioOptions) -> Result<Arc<Vec<u8>>, EditError> {
        if files.is_empty() {
            return Err(EditError::Source("a portfolio needs at least one file".into()));
        }
        if files.len() > pdfcraft_organize::MAX_PORTFOLIO_FILES {
            return Err(EditError::Source(format!("a portfolio holds at most {} files", pdfcraft_organize::MAX_PORTFOLIO_FILES)));
        }
        if let Some(i) = options.initial
            && i >= files.len()
        {
            return Err(EditError::Source(format!("there is no file {} to open first", i.saturating_add(1))));
        }
        let dates = files
            .iter()
            .map(|f| parse_document_date(f.document_date.as_deref().unwrap_or("")).map_err(|e| EditError::Source(format!("{}: {e}", f.name))))
            .collect::<Result<Vec<_>, _>>()?;
        let title = options.title.trim();
        let title = if title.is_empty() { "PDF Portfolio" } else { title };
        let labels: Vec<Option<String>> = (0..files.len()).map(|i| exhibit_label(options.exhibits, &options.prefix, i)).collect();

        // Each file's name in the portfolio, settled before the cover sheet indexes it: two files
        // with the same name in one folder become "report.pdf" and "report.pdf (2)" on the cover
        // as in the file list. A file in a folder has its folder's prefix in its key only.
        let (folders, placed) = portfolio_folders(files);
        let prefixes: Vec<String> = placed.iter().map(|f| f.map(portfolio_folder_prefix).unwrap_or_default()).collect();
        let names: Vec<(&str, &str)> = prefixes.iter().zip(files).map(|(p, f)| (p.as_str(), f.name.as_str())).collect();
        let keys = pdfcraft_organize::unique_prefixed_attachment_keys(&[], &names)?;
        let shown: Vec<&str> = keys.iter().zip(&prefixes).map(|(k, p)| k.strip_prefix(p.as_str()).unwrap_or(k)).collect();
        let index = CoverIndex { files, names: &shown, labels: &labels, dates: &dates, folders: &folders, placed: &placed };
        let (mut doc, _escaped) =
            pdfcraft_create::from_text_escaped(title, &cover_sheet(title, options.note.as_deref(), &index), pdfcraft_create::LETTER, 11.0)?;

        let now = self.now();
        let modified: Vec<Option<String>> = files.iter().map(|f| f.modified.or(now).map(pdfcraft_cos::pdf_date)).collect();
        let new: Vec<pdfcraft_organize::NewAttachment<'_>> = files
            .iter()
            .zip(&shown)
            .zip(&prefixes)
            .zip(&modified)
            .map(|(((file, name), prefix), modified)| pdfcraft_organize::NewAttachment {
                name,
                bytes: &file.bytes,
                description: file.description.as_deref(),
                mime: pdfcraft_organize::mime_for_name(&file.name),
                date: modified.as_deref(),
                prefix,
            })
            .collect();
        // The cover sheet holds no attachments, so these are the keys it already names.
        let added = pdfcraft_organize::add_attachments(&mut doc, &new)?;
        let items: Vec<PortfolioItem> = added
            .into_iter()
            .zip(labels)
            .zip(&dates)
            .zip(&placed)
            .map(|(((key, exhibit), date), folder)| PortfolioItem {
                key,
                exhibit,
                document_date: date.map(|d| d.format("D:%Y%m%d").to_string()),
                folder: *folder,
            })
            .collect();
        let initial = options.initial.and_then(|i| items.get(i)).map(|item| item.key.clone());
        let spec = PortfolioSpec { items, folders, root_name: title.to_string(), layout: options.layout, initial };
        pdfcraft_organize::set_portfolio(&mut doc, &spec)?;
        self.write_new(&doc)
    }
}

/// What the cover sheet indexes: each file with its name in the portfolio, exhibit label, date
/// and folder.
struct CoverIndex<'a> {
    files: &'a [PortfolioFile],
    names: &'a [&'a str],
    labels: &'a [Option<String>],
    dates: &'a [Option<chrono::NaiveDate>],
    folders: &'a [PortfolioFolder],
    placed: &'a [Option<usize>],
}

/// The cover sheet's text: the title and note, a line on what a portfolio is, and the index, in
/// list order. With folders, a heading names the folder wherever the next file is in another
/// one than the file before it.
fn cover_sheet(title: &str, note: Option<&str>, index: &CoverIndex<'_>) -> String {
    let files = index.files;
    let mut text = format!("{title}\n");
    if let Some(note) = note.map(str::trim).filter(|n| !n.is_empty()) {
        text.push_str(note);
        text.push('\n');
    }
    let count = if files.len() == 1 { "1 document".to_string() } else { format!("{} documents", files.len()) };
    text.push_str(&format!(
        "\nThis PDF portfolio holds {count}. Each one is attached to this file unchanged: open it in a PDF \
         reader that shows portfolios, or open the Attachments panel, to read them.\n\nIndex\n"
    ));
    // The folder whose heading was written last; `None` before any file.
    let mut heading: Option<Option<usize>> = None;
    for (i, file) in files.iter().enumerate() {
        let folder = index.placed.get(i).copied().flatten();
        // Files at the top level need a heading only after a folder's files.
        if heading != Some(folder) && (folder.is_some() || heading.is_some()) {
            let name = folder.map_or_else(|| "Not in a folder".to_string(), |f| folder_label(index.folders, f));
            text.push_str(&format!("\nFolder: {name}\n"));
        }
        heading = Some(folder);
        // The name the file has in the portfolio, as its Attachments panel lists it.
        let name = index.names.get(i).copied().unwrap_or(file.name.as_str());
        let head = match index.labels.get(i).cloned().flatten() {
            Some(label) => format!("{label}: {name}"),
            None => format!("{}. {name}", i.saturating_add(1)),
        };
        text.push('\n');
        text.push_str(&head);
        text.push('\n');
        let mut detail = Vec::new();
        if let Some(d) = file.description.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
            detail.push(d.to_string());
        }
        if let Some(date) = index.dates.get(i).copied().flatten() {
            detail.push(date.format("%B %-d, %Y").to_string());
        }
        if !detail.is_empty() {
            text.push_str("    ");
            text.push_str(&detail.join(" - "));
            text.push('\n');
        }
    }
    text
}
