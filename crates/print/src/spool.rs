//! System print spooler supplied by craft-print. PDF composition and permission checks
//! stay in PdfCraft; these adapters retain the application's print-error surface.

pub use craft_print::rgb;
pub use craft_print::{
    AUTO_SELECT, Cancel, DriverSettings, Duplex, HANDLED_OPTIONS, HAS_DRIVER_SETTINGS_DIALOG, HAS_PRINTER_PREFERENCES, Job, Printer, PrinterOption,
    Scaling, WindowsPaperForm, apply_queue_defaults, lp_args, lpstat_command, parse_lpoptions, parse_lpstat, parse_lpstat_e, parse_ppd,
    parse_windows_printers, ppd_text, printers_parsed,
};

#[cfg(windows)]
pub use craft_print::{
    spool::{Spool, isolated::helper_main},
    submission::{JobId, Receipt},
};
/// Windows: the in-box DLLs printing draws and describes jobs with. The executables delay-load
/// them (`apps/pdfcraft{,-cli}/build.rs`, and `build.rs` for this crate's tests: the same list)
/// so a Windows installation without them still starts (#2630); a call into a missing
/// delay-loaded DLL would end the process, so printing checks for them first.
#[cfg(windows)]
pub(crate) const PRINT_DLLS: [&str; 2] = ["windows.data.pdf.dll", "prntvpt.dll"];

/// The first print DLL missing from `system32`, if any.
#[cfg(windows)]
pub(crate) fn missing_print_dll_in(system32: &std::path::Path) -> Option<&'static str> {
    PRINT_DLLS.into_iter().find(|dll| !system32.join(dll).is_file())
}

#[cfg(all(windows, test))]
thread_local! {
    /// Tests: the folder the print DLLs are looked for in, instead of the system's, so the
    /// public entry points can be checked against a Windows that lacks them.
    pub(crate) static SYSTEM32_FOR_TEST: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
    /// Tests: how many times [`printers`], [`printer_queues`] or [`two_sided`] asked the system's
    /// printer backend, so a test can tell the guard answered without relying on the machine
    /// having no printers.
    pub(crate) static PRINTER_BACKEND_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The first print DLL this Windows installation lacks. `None` when all are there, and when the
/// system folder is unknown (the loader then decides, as before).
fn missing_print_dll() -> Option<&'static str> {
    #[cfg(windows)]
    {
        #[cfg(test)]
        if let Some(dir) = SYSTEM32_FOR_TEST.with(|d| d.borrow().clone()) {
            return missing_print_dll_in(&dir);
        }
        let root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("windir"))?;
        missing_print_dll_in(&std::path::Path::new(&root).join("System32"))
    }
    #[cfg(not(windows))]
    None
}

fn unavailable(dll: &str) -> crate::PrintError {
    crate::PrintError::Spool(format!("printing needs {dll}, which this Windows installation lacks; use Save as PDF instead"))
}

/// Keeps two threads of this process out of the Windows PrintTicket provider (`PTOpenProvider`
/// and the calls on its handle) at the same time. When two threads make the process's first calls
/// together, winspool can keep a pointer to a device capabilities cache it has freed, and a later
/// call crashes the process. All entry points in this process that query driver capabilities
/// or submit jobs share this process-wide lock.
#[cfg(windows)]
static PRINT_TICKET_PROVIDER: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(windows)]
pub(crate) fn print_ticket_provider() -> std::sync::MutexGuard<'static, ()> {
    PRINT_TICKET_PROVIDER.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The system's printers; none on a Windows installation without the print DLLs.
pub fn printers() -> Vec<Printer> {
    if missing_print_dll().is_some() {
        return Vec::new();
    }
    #[cfg(all(windows, test))]
    PRINTER_BACKEND_CALLS.with(|c| c.set(c.get().saturating_add(1)));
    #[cfg(windows)]
    let _provider = print_ticket_provider();
    craft_print::printers()
}

/// The system's print queues without asking any driver, so a Print dialog's list never waits on
/// a printer (#2192); none on a Windows installation without the print DLLs, as [`printers`].
pub fn printer_queues() -> Vec<Printer> {
    if missing_print_dll().is_some() {
        return Vec::new();
    }
    #[cfg(all(windows, test))]
    PRINTER_BACKEND_CALLS.with(|c| c.set(c.get().saturating_add(1)));
    craft_print::printer_queues()
}

/// Whether `printer`'s driver renders XPS itself (Windows: v4 drivers, and v3 drivers with an XPS
/// rendering filter); `Some(false)` for a GDI driver, `None` when it can't be read, on a Windows
/// installation without the print DLLs, and on other systems. See [`gdi_driver`].
pub fn xps_driver(printer: &str) -> Option<bool> {
    if missing_print_dll().is_some() {
        return None;
    }
    #[cfg(windows)]
    let _provider = print_ticket_provider();
    craft_print::xps_driver(printer)
}

/// Whether `printer`'s driver is a GDI (v3) one, which the XPS print API reaches through Windows'
/// XPS-to-GDI conversion: a page with transparency prints there with halos, as black boxes or not
/// at all (#5838, #5940, #6155), so the copy for it has its transparent sheets flattened first
/// (`pdfcraft_engine::spooler::spooler_copy`). False when that can't be told.
pub fn gdi_driver(printer: &str) -> bool {
    xps_driver(printer) == Some(false)
}

/// Whether `printer`'s driver takes two-sided settings, read for that one printer; it can wait
/// on the device, so call it off the UI thread. Unknown on a Windows installation without the
/// print DLLs: reading it goes through them.
pub fn two_sided(printer: &str) -> Option<bool> {
    if missing_print_dll().is_some() {
        return None;
    }
    #[cfg(all(windows, test))]
    PRINTER_BACKEND_CALLS.with(|c| c.set(c.get().saturating_add(1)));
    #[cfg(windows)]
    let _provider = print_ticket_provider();
    craft_print::two_sided(printer)
}

/// The driver's job options for a printer (CUPS: its PPD, with the queue's current defaults);
/// empty when it has none or on other platforms. Reads files and runs `lpoptions`, so call it
/// when the user asks, not every frame.
pub fn printer_options(printer: &str) -> Vec<PrinterOption> {
    printer_options_in(printer, "en")
}

/// [`printer_options`] with the driver's own names in `lang` (a UI language code such as `bg`,
/// `pt-br` or `zh-hans`) where its PPD has them (`*bg.Translation`, `*bg.InputSlot Tray2/…`);
/// the driver's default names otherwise.
pub fn printer_options_in(printer: &str, lang: &str) -> Vec<PrinterOption> {
    #[cfg(all(unix, not(target_arch = "wasm32")))]
    {
        printer_options_via_within(printer, std::path::Path::new("/etc/cups/ppd"), std::process::Command::new("lpoptions"), LPOPTIONS_LIMIT, lang)
    }
    #[cfg(not(all(unix, not(target_arch = "wasm32"))))]
    {
        let _ = lang;
        craft_print::printer_options(printer)
    }
}

/// How long `lpoptions` may take: a CUPS that has stopped answering must not hold whoever asked
/// (#1818). After this the PPD's own defaults stand.
#[cfg(all(unix, not(target_arch = "wasm32")))]
const LPOPTIONS_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The most of a command's output that is kept (`lpoptions -l` is a few kilobytes).
#[cfg(any(test, all(unix, not(target_arch = "wasm32"))))]
const OUTPUT_CAP: u64 = 4 << 20;

/// Run `command` and collect its standard output, giving it `limit`: a command still running
/// then is killed and reaped, and the error is `TimedOut`. Standard input and error are not
/// connected. The exit status is not checked, as `Command::output` leaves it to the caller.
/// Only CUPS runs a command today; the tests cover every desktop platform.
#[cfg(any(test, all(unix, not(target_arch = "wasm32"))))]
pub(crate) fn output_within(command: &mut std::process::Command, limit: std::time::Duration) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    use std::process::Stdio;
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let stop = |child: &mut std::process::Child| {
        let _ = child.kill();
        let _ = child.wait();
    };
    let Some(mut stdout) = child.stdout.take() else {
        stop(&mut child);
        return Err(std::io::Error::other("the command's output could not be read"));
    };
    // Read on a thread of its own, so a full pipe never holds the command while the deadline is
    // kept here. Past the cap the rest is drained and dropped, so the command still finishes.
    // The output comes back over a channel rather than through `join`: a process the command
    // started can keep the pipe open after the command itself has exited or been killed, and
    // the wait for the output must end at the deadline too. Such a reader is left to finish on
    // its own when that process closes the pipe.
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::Builder::new().name("command output".into()).spawn(move || {
        let mut out = Vec::new();
        let read = (&mut stdout).take(OUTPUT_CAP).read_to_end(&mut out);
        let _ = std::io::copy(&mut stdout, &mut std::io::sink());
        let _ = tx.send(read.map(|_| out));
    });
    if let Err(e) = reader {
        stop(&mut child);
        return Err(e);
    }
    let timed_out = || std::io::Error::new(std::io::ErrorKind::TimedOut, format!("the command did not answer within {limit:?}"));
    let deadline = std::time::Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                // A moment's grace, so output written just before an exit at the deadline counts.
                let left = deadline.saturating_duration_since(std::time::Instant::now()).max(std::time::Duration::from_millis(100));
                return match rx.recv_timeout(left) {
                    Ok(read) => read,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(timed_out()),
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(std::io::Error::other("the command's output was lost")),
                };
            }
            Ok(None) if std::time::Instant::now() >= deadline => {
                stop(&mut child);
                return Err(timed_out());
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(10)),
            Err(e) => {
                stop(&mut child);
                return Err(e);
            }
        }
    }
}

/// The queue of a CUPS destination (`queue` or `queue/instance`); `None` when either part is not
/// a plain name. Neither part is a path: dot components, backslashes and any further separator
/// are refused before I/O. A leading `-` is refused too: `lpoptions` parses its argv with getopt,
/// so `-p -E -l` would read `-E` as an option rather than as the destination, and `--` cannot
/// help because it ends option parsing before the `-p` that names the queue.
#[cfg(all(unix, not(target_arch = "wasm32")))]
fn queue_of(printer: &str) -> Option<&str> {
    let (queue, instance) = printer.split_once('/').map_or((printer, None), |(q, i)| (q, Some(i)));
    let valid = |name: &str| {
        !name.is_empty()
            && name.len() <= 64
            && !name.starts_with('-')
            && !matches!(name, "." | "..")
            && name.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'/' | b'\\' | b':' | b'=' | b'"'))
    };
    (valid(queue) && instance.is_none_or(valid)).then_some(queue)
}

/// The queue's PPD in `ppd_dir`, at most 16 MiB of it; `None` when the queue has none.
#[cfg(all(unix, not(target_arch = "wasm32")))]
fn read_ppd(ppd_dir: &std::path::Path, queue: &str) -> Option<Vec<u8>> {
    use std::io::Read as _;
    const PPD_CAP: u64 = 16 << 20;
    let file = std::fs::File::open(ppd_dir.join(format!("{queue}.ppd"))).ok()?;
    let mut bytes = Vec::new();
    file.take(PPD_CAP).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// Read a destination's options with the PPD directory and command supplied, so tests need
/// neither a system queue nor a physical printer. CUPS instances share their queue's PPD but
/// have their own defaults, queried with the complete `queue/instance` destination. `limit` is
/// how long the command may take before the PPD's defaults stand on their own.
#[cfg(all(unix, not(target_arch = "wasm32")))]
pub(crate) fn printer_options_via_within(
    printer: &str,
    ppd_dir: &std::path::Path,
    mut lpoptions: std::process::Command,
    limit: std::time::Duration,
    lang: &str,
) -> Vec<PrinterOption> {
    let Some(queue) = queue_of(printer) else { return Vec::new() };
    let ppd = read_ppd(ppd_dir, queue);
    let mut options = ppd.as_deref().map(|b| parse_ppd(&ppd_text(b))).unwrap_or_default();
    let lpoptions_out = output_within(lpoptions.args(["-p", printer, "-l"]), limit).ok();
    let current = lpoptions_out.as_deref().map(|out| parse_lpoptions(&String::from_utf8_lossy(out))).unwrap_or_default();
    if options.is_empty() {
        // The PPD is missing or unreadable (#4699). The same `lpoptions -l` listing carries every
        // option with its choices and default; build a fallback list from it.
        if let Some(out) = &lpoptions_out {
            options = parse_lpoptions_list(&String::from_utf8_lossy(out));
        }
    }
    // After the fallback: a readable PPD whose `*OpenUI` blocks yielded nothing still supplies the
    // translations, and `localize` leaves options it cannot translate untouched.
    if let Some(b) = &ppd {
        localize(&mut options, b, lang);
    }
    // The queue's current choices become the defaults (names matched as CUPS matches them). On
    // macOS the paper tray also starts on Auto Select, which is what a job naming no tray asks
    // for, so the printer isn't held on an empty default tray (#3752, storytold/craft-libs#232).
    apply_queue_defaults(&mut options, &current);
    options
}

/// Caps that match [`craft_print::parse_ppd`]: a malformed spooler answer is not allowed to
/// dominate memory or the dialog.
#[cfg(all(unix, not(target_arch = "wasm32")))]
const MAX_LPOPTIONS_OPTIONS: usize = 400;
#[cfg(all(unix, not(target_arch = "wasm32")))]
const MAX_LPOPTIONS_CHOICES: usize = 400;
#[cfg(all(unix, not(target_arch = "wasm32")))]
const MAX_LPOPTIONS_LABEL: usize = 256;

/// A PPD keyword: printable ASCII without spaces, `/`, `:`, `=` or `"`.
#[cfg(all(unix, not(target_arch = "wasm32")))]
// The three name helpers below mirror `is_ppd_keyword`, `name_label` and `ppd_label` in craft-print,
// which are private there: keep them in step with that crate, or they will accept in one reader what
// the other refuses.
fn is_lpoptions_keyword(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'/' | b':' | b'=' | b'"'))
}

/// `Name/Label` → (`Name`, `Label`), the label falling back to the name.
#[cfg(all(unix, not(target_arch = "wasm32")))]
fn lpoptions_name_label(s: &str) -> (&str, &str) {
    match s.split_once('/') {
        Some((n, l)) if !l.trim().is_empty() => (n.trim(), l.trim()),
        Some((n, _)) => (n.trim(), n.trim()),
        None => (s.trim(), s.trim()),
    }
}

/// `label`, cut to [`MAX_LPOPTIONS_LABEL`] characters.
#[cfg(all(unix, not(target_arch = "wasm32")))]
fn lpoptions_label(label: &str) -> String {
    label.chars().take(MAX_LPOPTIONS_LABEL).collect()
}

/// Whether `choice` is a custom-value template. For a choice the user has to type, `lpoptions -l`
/// prints `Custom`, `Custom.<TYPE>` (`Custom.PASSCODE`, `Custom.STRING`, …) or `Custom.WIDTHxHEIGHT`
/// in place of the choices, and the value is not something Craft can collect: it would be sent to
/// the driver as the literal text. The prefix is reserved by CUPS, case-insensitively.
#[cfg(all(unix, not(target_arch = "wasm32")))]
fn is_lpoptions_custom_template(choice: &str) -> bool {
    match choice.split_once('.') {
        Some((name, _)) => name.eq_ignore_ascii_case("Custom"),
        None => choice.eq_ignore_ascii_case("Custom"),
    }
}

/// Build [`PrinterOption`]s from the `lpoptions -p NAME -l` listing (`Key/Label: a *b c`). This is
/// the fallback when the PPD cannot be read, so there is no group information: every option lands in
/// one unnamed group, and the listing cannot say which options sit under `InstallableOptions`, so an
/// optional-hardware entry that [`parse_ppd`] drops may appear here. The starred choice is the
/// driver's default. Options Craft handles itself ([`HANDLED_OPTIONS`]) and custom-value templates
/// ([`is_lpoptions_custom_template`]) are skipped.
///
/// The line is split at its **last** colon, not its first: `list_group()` prints the option as
/// `"%s/%s:"` from the PPD's keyword and translated text, then every choice as a bare `" %s"`, so
/// text such as `Supporto: Tipo` carries colons while a choice keyword cannot. Splitting at the
/// first colon would turn the rest of the label into invented choices.
#[cfg(all(unix, not(target_arch = "wasm32")))]
fn parse_lpoptions_list(out: &str) -> Vec<PrinterOption> {
    let mut options = Vec::new();
    for line in out.lines() {
        let line = line.trim_end_matches('\r');
        let Some((head, choices)) = line.rsplit_once(':') else {
            continue;
        };
        let (key, label) = lpoptions_name_label(head);
        if !is_lpoptions_keyword(key) || HANDLED_OPTIONS.contains(&key) {
            continue;
        }
        let mut choice_list = Vec::new();
        let mut default = String::new();
        // Set when the choice CUPS marks is a template the dialog cannot collect. The printer keeps
        // that value, so standing in the first retained choice would show a default the job does not
        // use: only options changed away from the default are submitted.
        let mut marked_template = false;
        for token in choices.split_whitespace() {
            let starred = token.starts_with('*');
            let (choice_key, choice_label) = lpoptions_name_label(token.strip_prefix('*').unwrap_or(token));
            if !is_lpoptions_keyword(choice_key) || is_lpoptions_custom_template(choice_key) {
                marked_template |= starred && is_lpoptions_custom_template(choice_key);
                continue;
            }
            if starred {
                default = choice_key.to_string();
            }
            if choice_list.len() < MAX_LPOPTIONS_CHOICES && choice_list.iter().all(|(c, _)| c != choice_key) {
                choice_list.push((choice_key.to_string(), lpoptions_label(choice_label)));
            }
        }
        if choice_list.is_empty() || options.len() >= MAX_LPOPTIONS_OPTIONS {
            continue;
        }
        if default.is_empty() && !marked_template {
            // No choice marked at all: the dialog needs something selected, and the listing has
            // nothing better than the first one to offer.
            default = choice_list.first().map(|(c, _)| c.clone()).unwrap_or_default();
        }
        options.push(PrinterOption { key: key.to_string(), label: lpoptions_label(label), group: String::new(), choices: choice_list, default });
    }
    options
}

/// The keys the macOS print dialog names a job's title and owner under.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const JOB_NAME_KEY: &str = "com.apple.print.JobInfo.PMJobName";
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const JOB_OWNER_KEY: &str = "com.apple.print.JobInfo.PMJobOwner";

/// `text` as a job option's value: `lp_args` passes on only printable ASCII, up to 64 bytes,
/// without `/ : = "`, and CUPS would take `'` and `\` as quoting and `{` as the start of a
/// collection, so all of these become `_`. Text with nothing left of it, such as a title in
/// another script, takes `fallback`: the job must still name something. So does a bare `true` or
/// `false`, which CUPS would send as a boolean, not the name a filter reads.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn job_option_value(text: &str, fallback: &str) -> String {
    let kept = |c: char| c.is_ascii_graphic() && !matches!(c, '/' | ':' | '=' | '"' | '\'' | '\\' | '{');
    let value: String = text.chars().take(64).map(|c| if kept(c) { c } else { '_' }).collect();
    if !text.chars().any(kept) || value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("false") {
        return fallback.to_string();
    }
    value
}

/// `job` naming its title and `owner` as a job from the macOS print dialog does. `lp` sends
/// neither, and a driver's filter can depend on them: Kyocera's crashes without them, so nothing
/// prints, while the same file sent with both does (#5743). A value the caller set stands: the
/// last of a repeated option wins in CUPS, which compares their names without case.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn with_job_info(job: &Job, owner: Option<&str>) -> Job {
    let mut named = job.clone();
    for (key, value) in [(JOB_NAME_KEY, job.title.as_str()), (JOB_OWNER_KEY, owner.unwrap_or_default())] {
        if !job.options.iter().any(|(k, _)| k.eq_ignore_ascii_case(key)) {
            named.options.push((key.to_string(), job_option_value(value, "PdfCraft")));
        }
    }
    named
}

/// The job as the system spooler takes it.
fn spooled(job: &Job) -> Job {
    #[cfg(all(unix, not(target_arch = "wasm32")))]
    let job = &with_ppd_media(job, queue_papers);
    #[cfg(target_os = "macos")]
    {
        with_job_info(job, std::env::var("USER").ok().as_deref())
    }
    #[cfg(not(target_os = "macos"))]
    {
        job.clone()
    }
}

/// Submit a PDF to the system print spooler for the configured `job`.
pub fn submit(pdf: &[u8], job: &Job) -> Result<String, crate::PrintError> {
    submit_form_with_progress(pdf, job, None, &mut |_, _| {})
}

/// Submit an automation job through a host that dispatches the private Windows helper.
/// The app still prepares the same font and duplex choices before the shared worker takes over.
#[cfg(windows)]
pub fn submit_isolated(spool: &Spool, pdf: Vec<u8>, job: &Job) -> Result<Receipt, crate::PrintError> {
    if let Some(dll) = missing_print_dll() {
        return Err(unavailable(dll));
    }
    let job = job.clone();
    let pdf = match spooled_pdf(&pdf, crate::font_names::RENAME_FOR_SPOOLER) {
        std::borrow::Cow::Owned(rewritten) => rewritten,
        std::borrow::Cow::Borrowed(_) => pdf,
    };
    spool
        .submit_with_receipt(pdf, job)
        .recv()
        .map_err(|_| crate::PrintError::Spool("The print worker stopped without a reply. Check the printer's queue before printing again.".into()))?
        .map_err(|error| crate::PrintError::Spool(error.to_string()))
}

/// [`submit`], told `(sent, sheets)` as each sheet reaches the spooler (Windows; CUPS takes the
/// whole PDF at once and reports nothing).
pub fn submit_with_progress(pdf: &[u8], job: &Job, progress: &mut dyn FnMut(usize, usize)) -> Result<String, crate::PrintError> {
    submit_form_cancellable(pdf, job, None, progress, &Cancel::new())
}

/// Submit with the same driver preparation and progress, allowing cancellation before the spooler takes the job.
pub fn submit_cancellable(pdf: &[u8], job: &Job, progress: &mut dyn FnMut(usize, usize), cancel: &Cancel) -> Result<String, crate::PrintError> {
    submit_form_cancellable(pdf, job, None, progress, cancel)
}

/// Submit through the guarded spooler, optionally with a named Windows form from this queue.
pub fn submit_form_with_progress(
    pdf: &[u8],
    job: &Job,
    form: Option<&WindowsPaperForm>,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<String, crate::PrintError> {
    submit_form_cancellable(pdf, job, form, progress, &Cancel::new())
}

/// [`submit_form_with_progress`], allowing cancellation before the spooler takes the job.
pub fn submit_form_cancellable(
    pdf: &[u8],
    job: &Job,
    form: Option<&WindowsPaperForm>,
    progress: &mut dyn FnMut(usize, usize),
    cancel: &Cancel,
) -> Result<String, crate::PrintError> {
    if let Some(dll) = missing_print_dll() {
        return Err(unavailable(dll));
    }
    #[cfg(windows)]
    let _provider = print_ticket_provider();
    let pdf = spooled_pdf(pdf, crate::font_names::RENAME_FOR_SPOOLER);
    let job = spooled(job);
    let submitted = match form {
        Some(form) => craft_print::submit_to_windows_form_cancellable(&pdf, &job, form, progress, cancel),
        None => craft_print::submit_cancellable(&pdf, &job, progress, cancel),
    };
    submitted.map_err(|e| crate::PrintError::Spool(e.to_string()))
}

/// The PDF as the system spooler takes it: with `rename` (Windows), its embedded TrueType and
/// OpenType programs renamed, so Windows can't draw a subset's glyph numbers with an installed
/// font of the same name (#3132, [`crate::font_names`]). A PDF that can't be read back goes as it
/// is: the renaming only protects the text from Windows, and the job shouldn't fail over it.
pub(crate) fn spooled_pdf(pdf: &[u8], rename: bool) -> std::borrow::Cow<'_, [u8]> {
    if !rename {
        return std::borrow::Cow::Borrowed(pdf);
    }
    match crate::font_names::distinct(pdf) {
        Ok(Some(renamed)) => std::borrow::Cow::Owned(renamed),
        Ok(None) | Err(_) => std::borrow::Cow::Borrowed(pdf),
    }
}

/// Opens the printer driver's native Printing Preferences window (Windows `printui.dll`).
pub fn open_printer_preferences(printer: &str) -> Result<(), crate::PrintError> {
    craft_print::open_printer_preferences(printer).map_err(|e| crate::PrintError::Spool(e.to_string()))
}

/// Open the driver's per-job dialog under the same DLL and provider guards as submission.
pub fn driver_settings_dialog(job: &mut Job, parent: Option<isize>) -> Result<bool, crate::PrintError> {
    if let Some(dll) = missing_print_dll() {
        return Err(unavailable(dll));
    }
    #[cfg(windows)]
    let _provider = print_ticket_provider();
    craft_print::driver_settings_dialog(job, parent).map_err(|e| crate::PrintError::Spool(e.to_string()))
}

/// A named paper with dimensions in points `(width, height)`.
pub type Paper = (String, (f64, f64));

/// A single printer query, including the native media keyword used to feed each named CUPS form.
#[derive(Clone, Debug, Default)]
pub struct PrinterPaperCatalog {
    /// Names and dimensions in feed order, in points.
    pub papers: Vec<Paper>,
    /// Effective default paper for this queue or instance.
    pub default: Option<Paper>,
    /// Exact choice keyword for each CUPS display name.
    pub media_keys: std::collections::BTreeMap<String, String>,
    /// Opaque Windows form choices by the corresponding unique picker label.
    pub windows_forms: std::collections::BTreeMap<String, WindowsPaperForm>,
    /// The driver confirmed this qualified form as the queue's default.
    pub default_windows_form: Option<String>,
}

/// Query both the display list and the driver keys on the same worker.
pub fn printer_paper_catalog(printer: &str) -> PrinterPaperCatalog {
    #[cfg(all(unix, not(target_arch = "wasm32")))]
    {
        let entries = queue_papers(printer);
        let media_keys = entries.iter().map(|p| (p.label.clone(), p.key.clone())).collect();
        let (papers, default) = paper_info(entries);
        PrinterPaperCatalog { papers, default, media_keys, ..Default::default() }
    }
    #[cfg(windows)]
    return windows_catalog_with_legacy(printer).0;
    #[cfg(not(any(windows, all(unix, not(target_arch = "wasm32")))))]
    {
        let (papers, default) = printer_paper_info(printer);
        PrinterPaperCatalog { papers, default, ..Default::default() }
    }
}

/// Read the Windows picker and the legacy automation list from the same driver response.
#[cfg(windows)]
pub fn windows_catalog_with_legacy(printer: &str) -> (PrinterPaperCatalog, Vec<Paper>, Option<Paper>) {
    let mut catalog = PrinterPaperCatalog::default();
    if missing_print_dll().is_some() {
        return (catalog, Vec::new(), None);
    }
    let _provider = print_ticket_provider();
    let choices = craft_print::windows_paper_choices(printer);
    let settings = craft_print::rgb::default_settings(printer).ok().map(|settings| DriverSettings::new(printer, settings));
    let page = settings.as_ref().and_then(|settings| craft_print::rgb::page(printer, Some(settings.dev_mode())).ok());
    let preferred = settings.as_ref().and_then(|settings| craft_print::windows_form_for_settings(settings, &choices)).map(WindowsPaperForm::id);
    let mut used: std::collections::BTreeSet<_> = crate::PAPERS.iter().map(|(name, _)| name.to_ascii_lowercase()).collect();
    let mut legacy: Vec<Paper> = Vec::new();
    for choice in choices {
        let size = (choice.paper.width, choice.paper.height);
        if !legacy.iter().any(|(label, (width, height))| label == &choice.paper.name && (width - size.0).abs() < 0.1 && (height - size.1).abs() < 0.1)
        {
            legacy.push((choice.paper.name.clone(), size));
        }
        let mut label = choice.paper.name.clone();
        let mut sequence = 1;
        while !used.insert(label.to_ascii_lowercase()) {
            label = format!("{} ({sequence})", choice.paper.name);
            sequence += 1;
        }
        if let Some(form) = choice.form {
            if preferred.as_ref().is_some_and(|id| id == &form.id()) {
                catalog.default = Some((label.clone(), size));
            }
            catalog.windows_forms.insert(label.clone(), form);
        }
        catalog.papers.push((label, size));
    }
    let default = page.as_ref().map(|page| resolve_paper_name(&legacy, page.paper));
    if catalog.default.is_some() {
        catalog.default_windows_form = preferred;
    } else {
        // A DEVMODE size alone cannot identify one of several named equal-size forms.
        catalog.default = page.map(|page| resolve_paper_name(&[], page.paper));
    }
    (catalog, legacy, default)
}

/// Exact form margins in points, measured with the job's accepted per-job Properties.
pub fn windows_form_margins(form: &WindowsPaperForm, job: &Job, oriented_sheet: (f64, f64)) -> Option<[f64; 4]> {
    if missing_print_dll().is_some() {
        return None;
    }
    #[cfg(windows)]
    let _provider = print_ticket_provider();
    form.exact_margins_mm(job, oriented_sheet).map(|edges| edges.map(|mm| mm * (72.0 / 25.4)))
}

/// The selected driver's unprintable margins in points, ordered left, bottom, right, top.
/// Call off the GUI thread. Unresolved geometry is returned as `None`.
pub fn printer_margins(printer: &str, media: &str, size: (f64, f64)) -> Option<[f64; 4]> {
    #[cfg(all(unix, not(target_arch = "wasm32")))]
    {
        craft_print::cups::paper_margins(printer, media, size.0, size.1)
    }
    #[cfg(windows)]
    {
        let _ = media;
        if missing_print_dll().is_some() {
            return None;
        }
        let catalog = craft_print::windows_paper_catalog(printer)?;
        windows_paper_margins(&catalog.papers, size)
    }
    #[cfg(not(any(windows, all(unix, not(target_arch = "wasm32")))))]
    {
        let _ = (printer, media, size);
        None
    }
}

#[cfg(windows)]
fn windows_paper_margins(papers: &[craft_print::WindowsPaper], (width, height): (f64, f64)) -> Option<[f64; 4]> {
    // The Windows exact spooler chooses the driver form by size, with a quarter-millimetre
    // tolerance. Several sizes can match (for example a borderless variant). Only display
    // geometry if all matching forms agree and have the expected feed axes.
    const POINTS_PER_MM: f64 = 72.0 / 25.4;
    const TOLERANCE: f64 = 250.0;
    let (width, height) = (1000.0 * width / POINTS_PER_MM, 1000.0 * height / POINTS_PER_MM);
    let same = |paper: &craft_print::WindowsPaper, w: f64, h: f64| {
        (f64::from(paper.width) - w).abs() <= TOLERANCE && (f64::from(paper.height) - h).abs() <= TOLERANCE
    };
    let mut matching = papers.iter().filter(|form| same(form, width, height) || same(form, height, width));
    let first = matching.next()?;
    let margins = first.margins?;
    (same(first, width, height) && matching.all(|form| same(form, width, height) && form.margins == Some(margins)))
        .then(|| margins.map(|mm| mm * POINTS_PER_MM))
}

#[cfg(all(test, windows))]
#[test]
fn imageable_windows_forms_need_a_measured_unambiguous_match() {
    let letter = (612.0, 792.0);
    let plain = craft_print::WindowsPaper {
        key: "Letter".into(),
        name: "Letter".into(),
        width: 215_900,
        height: 279_400,
        margins: Some([1.0, 2.0, 3.0, 4.0]),
    };
    let same = craft_print::WindowsPaper { key: "Labels".into(), ..plain.clone() };
    assert_eq!(windows_paper_margins(&[plain.clone(), same], letter), Some([1.0, 2.0, 3.0, 4.0].map(|mm| mm * (72.0 / 25.4))));
    for margins in [None, Some([0.0; 4])] {
        let other = craft_print::WindowsPaper { key: "Custom".into(), margins, ..plain.clone() };
        assert_eq!(windows_paper_margins(&[plain.clone(), other], letter), None);
    }
    assert_eq!(windows_paper_margins(&[plain], (595.0, 842.0)), None);
}

/// The paper sizes supported by `printer` as reported by the system / printer driver.
/// Empty when the printer reports none or on platforms where driver capabilities are not queried.
#[cfg(windows)]
pub fn printer_papers(printer: &str) -> Vec<Paper> {
    // A call into a missing delay-loaded PrintTicket DLL would terminate the process (#2630).
    if missing_print_dll().is_some() {
        return Vec::new();
    }
    let _provider = print_ticket_provider();
    printer_papers_internal(printer)
}

#[cfg(windows)]
fn printer_papers_internal(printer: &str) -> Vec<Paper> {
    #[cfg(test)]
    PRINTER_BACKEND_CALLS.with(|c| c.set(c.get().saturating_add(1)));
    craft_print::printer_papers(printer).into_iter().map(|paper| (paper.name, (paper.width, paper.height))).collect()
}

/// The paper sizes supported by the selected CUPS queue or queue instance.
#[cfg(not(windows))]
pub fn printer_papers(printer: &str) -> Vec<Paper> {
    cups_paper_info(printer).0
}

/// The selected destination's paper labels and default in the print dialog.
#[cfg(not(windows))]
fn cups_paper_info(printer: &str) -> (Vec<Paper>, Option<Paper>) {
    #[cfg(all(unix, not(target_arch = "wasm32")))]
    {
        paper_info(queue_papers(printer))
    }
    #[cfg(not(all(unix, not(target_arch = "wasm32"))))]
    {
        let _ = printer;
        (Vec::new(), None)
    }
}

#[cfg(all(unix, not(target_arch = "wasm32")))]
pub(crate) fn paper_info(papers: Vec<PpdPaper>) -> (Vec<Paper>, Option<Paper>) {
    let default = papers.iter().find(|p| p.default).map(|p| (p.label.clone(), p.size));
    (papers.into_iter().map(|p| (p.label, p.size)).collect(), default)
}

/// A named paper for the selected destination.
#[cfg(any(test, all(unix, not(target_arch = "wasm32"))))]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PpdPaper {
    /// The driver's keyword for it (`Letter`, `w288h432`), which a job's `media` names.
    pub key: String,
    /// What the driver calls it (`US Letter`); the keyword when it gives no name.
    pub label: String,
    /// Width and height in points as the driver feeds it: a label's width is across the feed,
    /// so a 2.25 × 1.25 in label and a 1.25 × 2.25 in one are different stock.
    pub size: (f64, f64),
    /// Whether it is the effective default for this destination.
    pub default: bool,
}

/// Keep the CUPS instance for user defaults while the shared catalog finds the queue's forms.
#[cfg(all(unix, not(target_arch = "wasm32")))]
fn queue_papers(printer: &str) -> Vec<PpdPaper> {
    if queue_of(printer).is_none() {
        return Vec::new();
    }
    catalog_papers(craft_print::cups::media_catalog(printer))
}

#[cfg(all(any(unix, test), not(target_arch = "wasm32")))]
pub(crate) fn catalog_papers(catalog: craft_print::cups::MediaCatalog) -> Vec<PpdPaper> {
    // PdfCraft can address pages between one point and 200 inches per side.
    let sides = 1.0..=14_400.0;
    let mut papers: Vec<_> = catalog
        .sizes
        .into_iter()
        .filter_map(|paper| {
            if !sides.contains(&paper.width) || !sides.contains(&paper.height) || matches!(paper.key.as_str(), "Custom" | "Custom.WIDTHxHEIGHT") {
                return None;
            }
            let default = catalog.default.as_deref() == Some(paper.key.as_str());
            Some(PpdPaper { key: paper.key, label: paper.label, size: (paper.width, paper.height), default })
        })
        .collect();
    // Vendors can use the same label for different choices. Give each such choice a stable name
    // for the print dialog and saved setups, including when both forms have the same dimensions.
    let mut counts = std::collections::BTreeMap::new();
    for paper in &papers {
        *counts.entry(paper.label.clone()).or_insert(0) += 1;
    }
    for paper in &mut papers {
        let conflicts_with_preset = crate::PAPERS
            .iter()
            .any(|(label, size)| *label == paper.label && ((size.0 - paper.size.0).abs() > 0.5 || (size.1 - paper.size.1).abs() > 0.5));
        if conflicts_with_preset || counts.get(&paper.label).is_some_and(|count| *count > 1) {
            paper.label = format!("{} ({})", paper.label, paper.key);
        }
    }
    papers
}

/// The paper of `papers` of this size, within half a point a side: the one fed that way round
/// first (a label's width is its width across the feed), else the one fed the other way round.
#[cfg(any(test, all(unix, not(target_arch = "wasm32"))))]
pub(crate) fn ppd_paper_of_size(papers: &[PpdPaper], (w, h): (f64, f64)) -> Option<&PpdPaper> {
    let same = |p: &&PpdPaper, (w, h): (f64, f64)| (p.size.0 - w).abs() <= 0.5 && (p.size.1 - h).abs() <= 0.5;
    papers.iter().find(|p| same(p, (w, h))).or_else(|| papers.iter().find(|p| same(p, (h, w))))
}

/// How far a side of a PPD paper may be from a standard name's nominal size and still be that
/// paper: Adobe's 5 points, which CUPS also uses to find the PPD size for a media name. A driver
/// may measure a stock in millimetres (a "4 × 6 in" label of 102 × 152 mm is 1.1 pt off), and
/// neighbouring label sizes differ by more.
#[cfg(any(test, all(unix, not(target_arch = "wasm32"))))]
const NOMINAL_SIZE_EPSILON: f64 = 5.0;

/// The paper of `papers` nearest a nominal size, within [`NOMINAL_SIZE_EPSILON`] a side, fed
/// either way round; on a tie the one fed that way round, then the first.
#[cfg(any(test, all(unix, not(target_arch = "wasm32"))))]
pub(crate) fn ppd_paper_near_size(papers: &[PpdPaper], (w, h): (f64, f64)) -> Option<&PpdPaper> {
    let off = |p: &PpdPaper, (w, h): (f64, f64)| {
        let (dw, dh) = ((p.size.0 - w).abs(), (p.size.1 - h).abs());
        (dw <= NOMINAL_SIZE_EPSILON && dh <= NOMINAL_SIZE_EPSILON).then_some(dw + dh)
    };
    let fed_as_is = papers.iter().filter_map(|p| Some((off(p, (w, h))?, 0, p)));
    let turned = papers.iter().filter_map(|p| Some((off(p, (h, w))?, 1, p)));
    fed_as_is.chain(turned).min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))).map(|(_, _, p)| p)
}

/// The size in points that a standard media name stands for: one of [`crate::cups_media`]'s
/// names, a PPD-style `w<width>h<height>` in points, or a PWG 5101.1 self-describing name
/// (`na_index-4x6_4x6in`, `iso_a6_105x148mm`). `None` for any other name.
#[cfg(any(test, all(unix, not(target_arch = "wasm32"))))]
pub(crate) fn nominal_media_size(media: &str) -> Option<(f64, f64)> {
    let sides = |s: &str, x: char, scale: f64| {
        let (w, h) = s.split_once(x)?;
        let (w, h) = (w.parse::<f64>().ok()? * scale, h.parse::<f64>().ok()? * scale);
        (w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0).then_some((w, h))
    };
    if let Some(index) = (0..crate::PAPERS.len()).find(|&i| crate::cups_media(i).is_some_and(|m| m.eq_ignore_ascii_case(media))) {
        return crate::PAPERS.get(index).map(|(_, size)| *size);
    }
    if let Some(size) = media.strip_prefix('w').and_then(|s| sides(s, 'h', 1.0)) {
        return Some(size);
    }
    let (class_name, dims) = media.rsplit_once('_')?;
    if !class_name.contains('_') {
        return None;
    }
    if let Some(dims) = dims.strip_suffix("in") {
        return sides(dims, 'x', 72.0);
    }
    sides(dims.strip_suffix("mm")?, 'x', 72.0 / 25.4)
}

/// CUPS: the job with its `media` named by the printer's own PPD keyword when it names one of
/// the PPD's papers by its label (as [`printer_papers`] lists them), as `Custom.<w>x<h>` points
/// of one of their sizes ([`crate::custom_media`]), or by a standard name of one of their sizes
/// ([`nominal_media_size`], such as the `w288h432` of PdfCraft's 4 × 6 in label). Fed under the
/// PPD's keyword, the paper is the driver's own: a driver may take no custom sizes, and a label
/// printer's stock is set up under its keyword. A keyword the PPD has, any other value, a job
/// without `media` and one for the default destination go as they are.
#[cfg(any(test, all(unix, not(target_arch = "wasm32"))))]
pub(crate) fn with_ppd_media(job: &Job, papers: impl FnOnce(&str) -> Vec<PpdPaper>) -> Job {
    let mut job = job.clone();
    let Some(printer) = job.printer.clone() else { return job };
    let Some(media) = job.options.iter_mut().rev().find(|(k, _)| k.eq_ignore_ascii_case("media")) else { return job };
    let papers = papers(&printer);
    if papers.iter().any(|p| p.key == media.1) {
        return job;
    }
    let custom =
        media.1.strip_prefix("Custom.").and_then(|s| s.split_once('x')).and_then(|(w, h)| Some((w.parse::<f64>().ok()?, h.parse::<f64>().ok()?)));
    let paper = papers
        .iter()
        .find(|p| p.label == media.1)
        .or_else(|| custom.and_then(|size| ppd_paper_of_size(&papers, size)))
        .or_else(|| nominal_media_size(&media.1).and_then(|size| ppd_paper_near_size(&papers, size)));
    if let Some(paper) = paper {
        media.1 = paper.key.clone();
    }
    job
}

/// Match `paper_pts` against detected driver `papers` within a 1.0 pt tolerance.
#[cfg(windows)]
fn resolve_paper_name(papers: &[Paper], paper_pts: (f64, f64)) -> Paper {
    let w_pts = (paper_pts.0 * 100.0).round() / 100.0;
    let h_pts = (paper_pts.1 * 100.0).round() / 100.0;
    let name = papers
        .iter()
        .find(|(_, (w, h))| ((*w - w_pts).abs() <= 1.0 && (*h - h_pts).abs() <= 1.0) || ((*w - h_pts).abs() <= 1.0 && (*h - w_pts).abs() <= 1.0))
        .map(|(n, _)| n.clone())
        .or_else(|| crate::matching_paper(paper_pts).and_then(|idx| crate::PAPERS.get(idx).map(|(n, _)| n.to_string())))
        .unwrap_or_default();
    (name, (w_pts, h_pts))
}

/// The default paper size configured for `printer` in the printer properties / DEVMODE.
/// Returns `Some((name, (width, height)))` if readable.
pub fn printer_default_paper(printer: &str) -> Option<Paper> {
    printer_paper_info(printer).1
}

/// Reads the supported paper sizes and the default paper size configured for `printer`.
pub fn printer_paper_info(printer: &str) -> (Vec<Paper>, Option<Paper>) {
    if missing_print_dll().is_some() {
        return (Vec::new(), None);
    }
    #[cfg(windows)]
    let _provider = print_ticket_provider();
    #[cfg(windows)]
    let papers = printer_papers_internal(printer);
    #[cfg(not(windows))]
    let (papers, cups_default) = cups_paper_info(printer);
    #[cfg(windows)]
    let default_paper = {
        let settings = craft_print::rgb::default_settings(printer).ok();
        let page = settings.as_ref().and_then(|s| craft_print::rgb::page(printer, Some(s)).ok());
        page.map(|p| resolve_paper_name(&papers, p.paper))
    };
    #[cfg(not(windows))]
    let default_paper = cups_default;
    (papers, default_paper)
}

/// Shows the printer driver's Page Setup / DocumentProperties dialog (Windows).
///
/// Returns the paper size and orientation selected by the user. Other per-job driver
/// settings (such as tray or quality) are not captured; general driver settings should
/// be configured through [`open_printer_preferences`] (Properties…).
pub fn show_printer_properties(printer: &str, parent: Option<isize>) -> Result<Option<Paper>, crate::PrintError> {
    if let Some(dll) = missing_print_dll() {
        return Err(unavailable(dll));
    }
    #[cfg(windows)]
    {
        let devmode = match craft_print::rgb::settings_dialog(printer, None, parent) {
            Ok(Some(dm)) => dm,
            Ok(None) => return Ok(None),
            Err(_) => {
                open_printer_preferences(printer)?;
                return Ok(None);
            }
        };
        let page = craft_print::rgb::page(printer, Some(&devmode)).map_err(|e| crate::PrintError::Spool(e.to_string()))?;
        let papers = printer_papers(printer);
        Ok(Some(resolve_paper_name(&papers, page.paper)))
    }
    #[cfg(not(windows))]
    {
        let _ = (printer, parent);
        Ok(None)
    }
}

/// The PPD language codes (`*cupsLanguages`, the `ll` of `*ll.Translation`) to try for a UI
/// language code, most specific first: `pt-br` → `pt_BR`, `pt`; `zh-hans` → `zh_CN`, `zh`.
// Read only by the CUPS path; the tests exercise it everywhere.
#[cfg_attr(not(all(unix, not(target_arch = "wasm32"))), allow(dead_code))]
fn ppd_languages(lang: &str) -> Vec<String> {
    let lang = lang.to_ascii_lowercase();
    let mut parts = lang.split(['-', '_']).filter(|p| !p.is_empty());
    let Some(primary) = parts.next() else {
        return Vec::new();
    };
    let region = match (primary, parts.next()) {
        ("zh", Some("hans")) => Some("CN".to_string()),
        ("zh", Some("hant")) => Some("TW".to_string()),
        (_, Some(r)) if r.len() == 2 => Some(r.to_ascii_uppercase()),
        _ => None,
    };
    region.map(|r| format!("{primary}_{r}")).into_iter().chain(std::iter::once(primary.to_string())).collect()
}

/// Give `options` the driver's own names in `lang` from the PPD's localization lines
/// (`*ll.Translation Key/Label: ""` for options and groups, `*ll.Key choice/Label: ""` for
/// choices). Each line is read as UTF-8 on its own: drivers write them so in files whose other
/// text is Latin-1. Names with no translation, or an empty one, stay as they are.
// Read only by the CUPS path; the tests exercise it everywhere.
#[cfg_attr(not(all(unix, not(target_arch = "wasm32"))), allow(dead_code))]
pub(crate) fn localize(options: &mut [PrinterOption], ppd: &[u8], lang: &str) {
    use std::collections::HashMap;
    let Some(code) = ppd_languages(lang).into_iter().find(|code| {
        let prefix = format!("*{code}.");
        ppd.split(|b| *b == b'\n').any(|l| l.starts_with(prefix.as_bytes()))
    }) else {
        return;
    };
    if code == "en" {
        return;
    }
    let prefix = format!("*{code}.");
    let mut names: HashMap<String, String> = HashMap::new();
    let mut choices: HashMap<(String, String), String> = HashMap::new();
    let mut groups: HashMap<String, String> = HashMap::new();
    for line in ppd.split(|b| *b == b'\n') {
        let Some(text) = std::str::from_utf8(line).ok() else {
            continue;
        };
        let text = text.trim_end_matches('\r');
        if let Some(rest) = text.strip_prefix("*OpenGroup:") {
            // Group label → keyword, since options carry their group's label.
            let rest = rest.trim();
            if let Some((key, label)) = rest.split_once('/') {
                groups.insert(label.trim().to_string(), key.trim().to_string());
            }
            continue;
        }
        let Some(rest) = text.strip_prefix(prefix.as_str()) else {
            continue;
        };
        let Some((head, _)) = rest.split_once(':') else {
            continue;
        };
        let Some((main, spec)) = head.split_once(' ') else {
            continue;
        };
        let Some((key, label)) = spec.split_once('/') else {
            continue;
        };
        let label = label.trim();
        if label.is_empty() {
            continue;
        }
        if main == "Translation" {
            names.insert(key.trim().to_string(), label.to_string());
        } else {
            choices.insert((main.to_string(), key.trim().to_string()), label.to_string());
        }
    }
    for o in options.iter_mut() {
        if let Some(label) = names.get(&o.key) {
            o.label = label.clone();
        }
        if let Some(label) = groups.get(&o.group).and_then(|key| names.get(key)) {
            o.group = label.clone();
        }
        for (choice, label) in o.choices.iter_mut() {
            if let Some(t) = choices.get(&(o.key.clone(), choice.clone())) {
                *label = t.clone();
            }
        }
    }
}
