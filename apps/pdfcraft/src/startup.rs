//! Native launch arguments and per-file view overrides (#1354).
use craft::pages::PageDisplay;
use pdfcraft_ui_egui::PdfCraftApp;

#[derive(Default)]
pub(super) struct Arguments {
    pub files: Vec<String>,
    pub options: Vec<(String, String)>,
    /// `--control <PORT>`: the loopback port of the control channel; `0` picks a free one.
    pub control_port: Option<String>,
    /// `--control-token <64-HEX>`; never printed.
    pub control_token: Option<String>,
    /// `--control-token-file <PATH>`: a file that holds the token.
    pub control_token_file: Option<String>,
    pub create_images: bool,
    /// `--combine`: the files go to the Combine files tab.
    pub combine: bool,
    pub new_window: bool,
    pub two_paged: bool,
    /// `--print`: File Explorer's Print verb (#1695).
    pub print: bool,
    pub version: bool,
    pub help: bool,
    /// Arguments that weren't UTF-8 and were left out, as far as their names can be shown.
    pub skipped: Vec<String>,
    /// A `--control`, `--control-token` or `--control-token-file` value that isn't UTF-8, with its
    /// flag: the launch can't give the control channel what it was asked for.
    pub control_unusable: Option<(&'static str, String)>,
}

/// A launch argument: text, or `Err` with the name of one that isn't UTF-8 (`text_arg`). The
/// failed one keeps its place, so a flag's value never shifts onto the next argument.
pub(super) trait Argument {
    fn into_text(self) -> Result<String, String>;
}

impl Argument for String {
    fn into_text(self) -> Result<String, String> {
        Ok(self)
    }
}

impl Argument for Result<String, String> {
    fn into_text(self) -> Result<String, String> {
        self
    }
}

impl Arguments {
    /// Whether the files may go to a running PdfCraft. A launch with a control port keeps its own
    /// window: the channel it was asked to open belongs to this process. A print launch never
    /// hands off: it prints and exits, or opens the files it couldn't print with the Print dialog
    /// in its own window.
    pub fn may_hand_off(&self) -> bool {
        !self.new_window
            && !self.files.is_empty()
            && self.options.is_empty()
            && self.control_port.is_none()
            && !self.create_images
            && !self.two_paged
            && !self.print
    }

    /// Launcher-provided filenames follow a delimiter, not the ordinary option parser. Direct
    /// Nightly launches still accept the normal application options before a delimiter.
    pub fn parse_for_profile(args: impl IntoIterator<Item = impl Argument>, nightly: bool) -> Self {
        if nightly { Self::parse_impl(args, true) } else { Self::parse(args) }
    }

    pub fn parse(args: impl IntoIterator<Item = impl Argument>) -> Self {
        Self::parse_impl(args, false)
    }

    fn parse_impl(args: impl IntoIterator<Item = impl Argument>, literal_separator: bool) -> Self {
        let mut parsed = Self::default();
        let mut args = args.into_iter().map(Argument::into_text);
        while let Some(a) = args.next() {
            let a = match a {
                Ok(a) => a,
                Err(name) => {
                    parsed.skipped.push(name);
                    continue;
                }
            };
            match a.as_str() {
                "--" if literal_separator => {
                    for arg in args {
                        match arg {
                            Ok(arg) => parsed.files.push(craft::platform::default_app::path_from_arg(arg)),
                            Err(name) => parsed.skipped.push(name),
                        }
                    }
                    break;
                }
                "--version" => {
                    parsed.version = true;
                    break;
                }
                "-h" | "--help" => {
                    parsed.help = true;
                    break;
                }
                "--control" => parsed.control_port = parsed.control_value("--control", args.next()),
                "--control-token" => parsed.control_token = parsed.control_value("--control-token", args.next()),
                "--control-token-file" => parsed.control_token_file = parsed.control_value("--control-token-file", args.next()),
                "--create-images" => parsed.create_images = true,
                // File Explorer's "Combine files in PdfCraft" (#585): the files go to the Combine
                // files tab, of the running PdfCraft when there is one. Every launcher puts the
                // files after it, and some pass bare names (GNOME Files runs its scripts in the
                // folder), so everything after it is a file, even a name that starts with "--".
                "--combine" => {
                    parsed.combine = true;
                    for arg in args.by_ref() {
                        match arg {
                            Ok(arg) => parsed.files.push(craft::platform::default_app::path_from_arg(arg)),
                            Err(name) => parsed.skipped.push(name),
                        }
                    }
                }
                "--new-window" => parsed.new_window = true,
                "--print" => parsed.print = true,
                "--two-paged" => parsed.two_paged = true,
                flag if flag.starts_with("--two-paged=") => {
                    // It has no value: do not consume the following filename on malformed use.
                    log::warn!("{flag}: use --two-paged without a value");
                }
                flag if flag.starts_with("--") => {
                    let value = match args.next() {
                        Some(Ok(value)) => value,
                        Some(Err(name)) => {
                            parsed.skipped.push(name);
                            String::new()
                        }
                        None => String::new(),
                    };
                    parsed.options.push((flag.trim_start_matches("--").to_string(), value));
                }
                _ => parsed.files.push(craft::platform::default_app::path_from_arg(a)),
            }
        }
        parsed
    }

    /// The value of a control flag. One that isn't UTF-8 is kept as `control_unusable`, to stop the
    /// launch once `--version` and `--help` have had their say.
    fn control_value(&mut self, flag: &'static str, value: Option<Result<String, String>>) -> Option<String> {
        match value {
            Some(Ok(value)) => Some(value),
            Some(Err(name)) => {
                self.control_unusable.get_or_insert((flag, name));
                None
            }
            None => None,
        }
    }
}

/// Open the requested documents and apply their options before the first window frame.
pub(super) fn open_requested(app: &mut PdfCraftApp, ctx: &egui::Context, args: Arguments) {
    let Arguments { files, mut options, create_images, combine, two_paged, skipped, .. } = args;
    let defer_layout = !files.is_empty() && !create_images && (!combine || two_paged);
    if create_images {
        // As for an image that can't be read: the import stops, rather than making a PDF
        // without the image.
        if !skipped.is_empty() {
            app.notify_fmt("Couldn't read {name}: {e}", &[("name", &skipped.join(", ")), ("e", "the name is not UTF-8")]);
        } else if let Err(e) = app.begin_image_import_paths(ctx, &files) {
            app.notify(e);
        }
    } else if combine {
        app.reopen_last_files(&[]);
        app.combine_paths(ctx, &files);
    } else {
        // With the preference on, last session's files come back first; files named on
        // the command line open after them, in front (#442).
        app.reopen_last_files(&files);
        open_files(app, &files, two_paged, &mut options);
    }
    // An update that failed after the last session closed (#5546). Only the Windows update
    // helper records one, and only Windows builds take craft-update. After the files open, so
    // a file error shows with it instead of replacing it.
    #[cfg(windows)]
    if let Ok(paths) = craft_update::Paths::for_app(&pdfcraft_ui_egui::UPDATE_APP) {
        crate::notify_failed_update(app, &paths);
    }
    for (k, v) in options {
        let result = if defer_layout && k == "layout" { app.set_launch_layout(&v) } else { app.set_option(ctx, &k, &v) };
        if let Err(e) = result {
            log::warn!("--{k} {v}: {e}");
        }
    }
    if !create_images && !skipped.is_empty() {
        app.notify_fmt("Left out because the name is not UTF-8, so PdfCraft can't use it: {names}", &[("names", &skipped.join(", "))]);
    }
}

pub(super) fn open_files(app: &mut PdfCraftApp, files: &[String], two_paged: bool, options: &mut Vec<(String, String)>) {
    if files.is_empty() {
        return;
    }
    // The views do not exist yet. Keep --zoom with the launch, not a restored tab or a saved default.
    let mut zoom = None;
    options.retain(|(key, value)| {
        if key != "zoom" {
            return true;
        }
        if let Some(factor) = pdfcraft_ui_egui::DocView::parse_zoom_percent(value) {
            zoom = Some(factor);
        } else {
            log::warn!("--zoom {value}: zoom must be a percentage above 0");
        }
        false
    });
    let display = two_paged.then_some((PageDisplay::TwoUp, false));
    let has_layout = options.iter().any(|(key, value)| key == "layout" && craft::pages::parse_display_token(value).is_some());
    for path in files {
        if has_layout {
            app.open_launch_path_for_layout(path, display, zoom);
        } else {
            app.open_launch_path(path, display, zoom);
        }
    }
}

/// An app on an in-memory host whose jobs run inline, so an open has finished when it returns.
#[cfg(test)]
pub(crate) fn test_app() -> PdfCraftApp {
    use craft::host::{AppInfo, Host, InlineJobs, Wake};
    use craft::platform::clipboard::{Clipboard, SystemClipboard};
    use craft::platform::open::FileIntake;
    use craft::platform::watch::FileWatch;
    let host = Host::builder(AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).jobs(std::sync::Arc::new(InlineJobs)).build();
    let clipboard = Clipboard::new(SystemClipboard::new());
    let services = pdfcraft_ui_egui::AppServices::new(
        Wake::none(),
        clipboard,
        None,
        None,
        FileIntake::new(Wake::none()).0,
        FileWatch::new(Wake::none()).inline(),
    );
    PdfCraftApp::with_host(std::sync::Arc::new(host), services)
}

/// `app` in a window: an open it starts finishes on the window's next frame, as at launch.
#[cfg(test)]
pub(crate) fn shown(app: PdfCraftApp) -> egui_kittest::Harness<'static, PdfCraftApp> {
    egui_kittest::Harness::builder().build_eframe(move |cc| {
        crate::tests::install_runtime(&cc.egui_ctx);
        app
    })
}

/// Opens `files` as a launch does, then runs the frames that take the opened documents.
#[cfg(test)]
pub(crate) fn launch(h: &mut egui_kittest::Harness<'static, PdfCraftApp>, files: &[String], two_paged: bool) {
    open_files(h.state_mut(), files, two_paged, &mut Vec::new());
    h.run_steps(2);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The display the saved settings name as the default: what a restart would open with.
    fn saved_display(app: &PdfCraftApp) -> PageDisplay {
        let token = app.settings_snapshot().layout.default_layout;
        token.as_deref().and_then(craft::pages::parse_display_token).map(|(display, _)| display).unwrap_or_default()
    }

    fn parse(args: &[&str]) -> Arguments {
        Arguments::parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn nightly_delimiter_keeps_launcher_file_names_literal() {
        let parsed = Arguments::parse_for_profile(["--", "--two-paged", "document.pdf"].map(str::to_owned), true);
        assert_eq!(parsed.files, ["--two-paged", "document.pdf"]);
        assert!(!parsed.two_paged);
        assert!(parsed.options.is_empty());
        let direct = Arguments::parse_for_profile(["--two-paged", "document.pdf"].map(str::to_owned), true);
        assert!(direct.two_paged);
        assert_eq!(direct.files, ["document.pdf"]);
    }

    #[test]
    fn standalone_flag_keeps_files_in_either_position() {
        for args in
            [["--two-paged", "first.pdf", "second.pdf"], ["first.pdf", "--two-paged", "second.pdf"], ["first.pdf", "second.pdf", "--two-paged"]]
        {
            let parsed = parse(&args);
            assert!(parsed.two_paged);
            assert_eq!(parsed.files, ["first.pdf", "second.pdf"]);
            assert!(parsed.options.is_empty());
            assert!(!parsed.may_hand_off());
        }
        let empty = parse(&["--two-paged"]);
        assert!(empty.two_paged && empty.files.is_empty());
        let normal = parse(&["first.pdf", "second.pdf"]);
        assert!(!normal.two_paged);
        assert!(normal.may_hand_off());
        for args in [
            &["--new-window", "first.pdf"][..],
            &["--layout", "two-page", "first.pdf"],
            &["--control", "0", "first.pdf"],
            &["--create-images", "first.png"],
            &["--print", "first.pdf"],
        ] {
            assert!(!parse(args).may_hand_off());
        }
        let print = parse(&["--print", "first.pdf", "second.pdf"]);
        assert!(print.print && print.options.is_empty());
        assert_eq!(print.files, ["first.pdf", "second.pdf"]);
    }

    #[test]
    fn existing_layout_options_are_preserved_in_either_order() {
        for args in [["--two-paged", "--layout", "single", "file.pdf"], ["--layout", "single", "--two-paged", "file.pdf"]] {
            let parsed = parse(&args);
            assert!(parsed.two_paged);
            assert_eq!(parsed.files, ["file.pdf"]);
            assert_eq!(parsed.options, [("layout".into(), "single".into())]);
        }
        let parsed = parse(&["--two-paged", "--default-layout", "two-up", "file.pdf"]);
        assert_eq!(parsed.options, [("default-layout".into(), "two-up".into())]);
    }

    #[test]
    fn newer_options_and_version_are_preserved() {
        let parsed = parse(&["--two-paged", "--new-window", "--grid-zoom", "150", "--default-mode", "read", "file:///tmp/a%20b.pdf"]);
        assert!(parsed.two_paged && parsed.new_window);
        assert_eq!(parsed.files, ["/tmp/a b.pdf"]);
        assert_eq!(parsed.options, [("grid-zoom".into(), "150".into()), ("default-mode".into(), "read".into())]);
        assert!(!parsed.may_hand_off());
        let version = parse(&["--two-paged", "--version", "ignored.pdf"]);
        assert!(version.version && version.files.is_empty());
    }

    #[test]
    fn help_keeps_the_headless_early_exit() {
        for flag in ["-h", "--help"] {
            let args = parse(&["--two-paged", flag, "ignored.pdf"]);
            assert!(args.help && args.files.is_empty());
        }
    }

    #[test]
    fn everything_after_combine_is_a_file() {
        // GNOME Files passes bare names: one that looks like an option must not take the next.
        let args = parse(&["--new-window", "--combine", "a.pdf", "--x.pdf", "b.pdf", "--version", "-h", "file:///tmp/c%20d.pdf"]);
        assert!(args.combine && args.new_window && !args.version && !args.help);
        assert_eq!(args.files, ["a.pdf", "--x.pdf", "b.pdf", "--version", "-h", "/tmp/c d.pdf"]);
        assert!(args.options.is_empty());
        let empty = parse(&["--combine"]);
        assert!(empty.combine && empty.files.is_empty());
    }

    #[test]
    fn malformed_boolean_does_not_eat_a_file_or_option() {
        let args = parse(&["--two-paged=false", "first.pdf", "--layout", "single", "second.pdf"]);
        assert!(!args.two_paged);
        assert_eq!(args.files, ["first.pdf", "second.pdf"]);
        assert_eq!(args.options, [("layout".into(), "single".into())]);
    }

    #[test]
    fn launch_zoom_waits_for_the_requested_file() {
        let path = std::env::temp_dir().join(format!("pdfcraft-launch-zoom-{}.pdf", std::process::id()));
        std::fs::write(&path, include_bytes!("../../../crates/ui-egui/tests/data/form.pdf")).unwrap();
        let mut args = parse(&["--zoom", "100", path.to_str().unwrap()]);
        let mut app = test_app();
        open_files(&mut app, &args.files, args.two_paged, &mut args.options);
        assert!(app.views.is_empty(), "the document is still being prepared");
        for (key, value) in args.options {
            app.set_option(&egui::Context::default(), &key, &value).unwrap();
        }
        let mut h = shown(app);
        h.run_steps(2);
        let view = &h.state().views[0];
        assert_eq!(view.fit(), craft::pages::Fit::None);
        assert_eq!(view.zoom(), 1.0);
        std::fs::remove_file(path).unwrap();
    }

    /// Our two blank pages, with a real cross-reference table and an optional opening destination.
    fn launch_pdf(action: &str) -> String {
        let mut pdf = String::from("%PDF-1.7\n");
        let mut entries = String::new();
        let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 1200 1600] /Resources << >> >>";
        let catalog = format!("<< /Type /Catalog /Pages 2 0 R {action} >>");
        let pages = "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>";
        for (i, object) in [catalog.as_str(), pages, page, page].iter().enumerate() {
            entries.push_str(&format!("{:010} 00000 n \n", pdf.len()));
            pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", i + 1));
        }
        let xref = pdf.len();
        format!("{pdf}xref\n0 5\n0000000000 65535 f \n{entries}trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n")
    }

    #[test]
    fn launch_zoom_keeps_the_opening_rectangle_centred() {
        use craft::pages::Fit;
        let path = std::env::temp_dir().join(format!("pdfcraft-launch-fitr-{}.pdf", std::process::id()));
        for (fitr, defaults) in [(false, false), (true, true), (true, false)] {
            let action = if fitr { "/OpenAction [4 0 R /FitR 650 420 850 620]" } else { "" };
            std::fs::write(&path, launch_pdf(action)).unwrap();
            for explicit in [false, true] {
                let file = path.to_str().unwrap();
                let mut args = if explicit { parse(&["--zoom", "100", file]) } else { parse(&[file]) };
                let mut app = test_app();
                app.always_default_view = defaults;
                open_files(&mut app, &args.files, args.two_paged, &mut args.options);
                assert!(args.options.is_empty());
                let mut h = shown(app);
                h.run_steps(4);
                let view = &h.state().views[0];
                let page = usize::from(fitr);
                assert_eq!(view.current(), page);
                let rect = view.page_screen_rect(page).expect("opening page on screen");
                let window = view.viewport_rect();
                // The rectangle's centre is (750, 520) in PDF user space, measured from the bottom.
                let centre = rect.min + egui::vec2(rect.width() * 750.0 / 1200.0, rect.height() * 1080.0 / 1600.0);
                if fitr && !defaults {
                    assert!(centre.distance(window.center()) < 2.0, "{centre:?} vs {window:?}");
                    if !explicit {
                        assert!(view.zoom() > 1.0, "the opening rectangle is fitted");
                    }
                } else {
                    assert!(window.y_range().contains(rect.top()), "page top visible: {rect:?} vs {window:?}");
                    if !explicit {
                        assert_eq!(view.fit(), Fit::Width);
                    }
                }
                if explicit {
                    assert_eq!((view.fit(), view.zoom()), (Fit::None, 1.0));
                }
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    /// A file of the last session named at launch opens once, after the restored ones and in front, however the launch
    /// spells it (#442, #3425).
    #[test]
    fn a_named_launch_file_keeps_its_saved_group_across_sessions() {
        use pdfcraft_ui_egui::TabGroupColor;
        let dir = std::env::temp_dir().join(format!("pdfcraft-launch-group-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files = ["a.pdf", "b.pdf", "c.pdf"].map(|name| {
            let path = dir.join(name);
            std::fs::write(&path, launch_pdf("/Names << /Dests << /Names [(chapter) [4 0 R /Fit]] >> >>")).unwrap();
            path.to_str().unwrap().to_owned()
        });
        for other_member in [false, true] {
            let mut app = test_app();
            app.reopen_last_session = true;
            app.restore_last_view = true;
            for file in &files {
                app.open_path(file);
            }
            let mut h = shown(app);
            h.run_steps(4);
            let app = h.state_mut();
            let group = app.create_tab_group("Research".into(), TabGroupColor::Cyan);
            app.add_tab_to_group(0, group);
            if other_member {
                app.add_tab_to_group(1, group);
            }
            app.toggle_group_collapsed(group);
            let saved = app.settings_snapshot();
            for flags in [&[][..], &["--zoom", "125"][..], &["--layout", "single"][..], &["--two-paged", "--zoom", "125"][..]] {
                for parameter in ["page=2", "nameddest=chapter"] {
                    let named = format!("{}#{parameter}", files[0]);
                    let args = Arguments::parse(flags.iter().copied().chain([named.as_str()]).map(str::to_owned));
                    let ctx = egui::Context::default();
                    let mut app = test_app();
                    app.apply_settings(&saved);
                    open_requested(&mut app, &ctx, args);
                    let mut h = shown(app);
                    h.run_steps(4);
                    let app = h.state();
                    assert_eq!(app.views.len(), files.len(), "the named file opens once");
                    let names: Vec<_> = app.views.iter().map(|v| app.session.get(v.id).unwrap().name.as_str()).collect();
                    assert_eq!(names.iter().filter(|name| **name == "a.pdf").count(), 1);
                    let active = names.iter().position(|name| *name == "a.pdf").unwrap();
                    assert_eq!(app.active, Some(active), "the launch file remains in front");
                    assert_eq!(app.views[active].current(), 1, "the launch destination is retained");
                    if flags.contains(&"--zoom") {
                        assert_eq!(app.views[active].zoom(), 1.25);
                    }
                    for round_trip in [false, true] {
                        let restored;
                        let app = if round_trip {
                            let mut app = test_app();
                            app.apply_settings(&h.state().settings_snapshot());
                            app.reopen_last_files(&[]);
                            let mut next = shown(app);
                            next.run_steps(4);
                            restored = next;
                            restored.state()
                        } else {
                            h.state()
                        };
                        assert_eq!(app.views.len(), files.len());
                        let index = app.views.iter().position(|v| app.session.get(v.id).unwrap().name == "a.pdf").unwrap();
                        let group = app.group_for_tab(index).expect("the named launch file retains its saved group");
                        assert_eq!(group.title, "Research");
                        assert_eq!(group.color, TabGroupColor::Cyan);
                        assert!(group.collapsed);
                        let sibling = app.views.iter().position(|v| app.session.get(v.id).unwrap().name == "b.pdf").unwrap();
                        assert_eq!(app.views[sibling].group, other_member.then_some(group.id));
                        let unrelated = app.views.iter().position(|v| app.session.get(v.id).unwrap().name == "c.pdf").unwrap();
                        assert!(app.group_for_tab(unrelated).is_none());
                        assert_eq!(app.active, Some(index));
                        if flags.contains(&"--zoom") {
                            assert_eq!(app.views[index].zoom(), 1.25, "ordinary last-view persistence is unchanged");
                        }
                    }
                }
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_restored_file_named_at_launch_opens_last_and_in_front() {
        use craft::platform::session::{Session, SessionDocument};
        let dir = std::env::temp_dir().join(format!("pdfcraft-launch-restored-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files = ["a.pdf", "b.pdf", "c.pdf"].map(|name| {
            let path = dir.join(name);
            std::fs::write(&path, launch_pdf("")).unwrap();
            path.to_str().unwrap().to_owned()
        });
        let named = &files[0];
        let dotted = dir.join(".").join("a.pdf").to_str().unwrap().to_owned();
        // A local file URI has three slashes before a Windows drive letter and no backslashes.
        let uri = if cfg!(windows) { format!("file:///{}", named.replace('\\', "/")) } else { format!("file://{named}") };
        let spellings =
            [(named.clone(), 0), (format!("{named}#page=2"), 1), (dotted.clone(), 0), (format!("{dotted}#page=2"), 1), (format!("{uri}#page=2"), 1)];
        // The launch file was a background tab, or the one in front.
        for front in [2, 0] {
            for (spelling, page) in &spellings {
                let mut args = parse(&["--two-paged", "--zoom", "100", spelling]);
                let mut app = test_app();
                app.reopen_last_session = true;
                let documents = files.iter().map(|path| SessionDocument { path: path.clone(), ..Default::default() }).collect();
                app.last_session = Session { documents, active: Some(files[front].clone()) };
                app.reopen_last_files(&args.files);
                open_files(&mut app, &args.files, args.two_paged, &mut args.options);
                let mut h = shown(app);
                h.run_steps(4);
                let app = h.state();
                let names: Vec<_> = app.views.iter().map(|v| app.session.get(v.id).unwrap().name.as_str()).collect();
                assert_eq!(names, ["b.pdf", "c.pdf", "a.pdf"], "{spelling}, front {front}");
                assert_eq!(app.active, Some(2), "{spelling}, front {front}: the launch file is in front");
                let view = &app.views[2];
                assert_eq!((view.current(), view.zoom(), view.view.display), (*page, 1.0, PageDisplay::TwoUp), "{spelling}, front {front}");
                for view in &app.views[..2] {
                    assert_eq!(view.view.display, PageDisplay::Single, "{spelling}, front {front}: restored tabs keep their display");
                    assert_eq!(view.fit(), craft::pages::Fit::Width, "{spelling}, front {front}: restored tabs keep their fit");
                }
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A file that is open already and named with a destination that has a zoom of its own: the launch zoom is the one
    /// that stays, whichever of the two is settled first.
    #[test]
    fn launch_zoom_follows_a_named_destination_of_an_open_file() {
        let path = std::env::temp_dir().join(format!("pdfcraft-launch-named-{}.pdf", std::process::id()));
        std::fs::write(&path, launch_pdf("/Names << /Dests << /Names [(chap) [4 0 R /XYZ 0 800 2]] >> >>")).unwrap();
        let file = path.to_str().unwrap();
        let mut args = parse(&["--zoom", "100", &format!("{file}#nameddest=chap")]);
        let mut h = shown(test_app());
        h.state_mut().open_path(file);
        h.run_steps(3);
        assert_eq!(h.state().views.len(), 1);
        open_files(h.state_mut(), &args.files, args.two_paged, &mut args.options);
        h.run_steps(4);
        let view = &h.state().views[0];
        assert_eq!(view.current(), 1, "the named destination is shown");
        assert_eq!((view.fit(), view.zoom()), (craft::pages::Fit::None, 1.0));
        // The destination's point (800 up the page) is still at the top of the window, at the launch zoom.
        let rect = view.page_screen_rect(1).expect("the destination page on screen");
        let point = rect.top() + rect.height() * 0.5;
        assert!((point - view.viewport_rect().top()).abs() < 2.0, "{rect:?} vs {:?}", view.viewport_rect());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn launch_zoom_changes_every_launch_file_and_no_restored_one() {
        let path = std::env::temp_dir().join(format!("pdfcraft-multi-zoom-{}.pdf", std::process::id()));
        let second = path.with_extension("second.pdf");
        let bytes = include_bytes!("../../../crates/ui-egui/tests/data/form.pdf");
        std::fs::write(&path, bytes).unwrap();
        std::fs::write(&second, bytes).unwrap();
        let mut args = parse(&["--two-paged", path.to_str().unwrap(), "--zoom", "125%", second.to_str().unwrap()]);
        let mut app = test_app();
        let ctx = egui::Context::default();
        app.open_bytes(&ctx, "restored.pdf", None, bytes.to_vec()).unwrap();
        app.set_option(&ctx, "zoom", "75").unwrap();
        open_files(&mut app, &args.files, args.two_paged, &mut args.options);
        assert!(args.options.is_empty());
        let mut h = shown(app);
        h.run_steps(2);
        let app = h.state();
        assert_eq!(app.views[0].zoom(), 0.75);
        assert_eq!(app.views[1].zoom(), 1.25);
        assert_eq!(app.views[2].view.display, PageDisplay::TwoUp);
        assert_eq!(app.views[2].zoom(), 1.25);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(second).unwrap();
    }

    #[test]
    fn startup_override_is_per_file_and_does_not_persist() {
        use std::io::Write as _;
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("pdfcraft-two-paged-{}-{nonce}.pdf", std::process::id()));
        let mut file = std::fs::OpenOptions::new().create_new(true).write(true).open(&path).unwrap();
        file.write_all(include_bytes!("../../../crates/ui-egui/tests/data/form.pdf")).unwrap();
        drop(file);
        let second_path = path.with_extension("second.pdf");
        std::fs::copy(&path, &second_path).unwrap();
        let text = path.to_str().unwrap();
        let second = second_path.to_str().unwrap();
        for enabled in [false, true] {
            let mut app = test_app();
            app.set_option(&egui::Context::default(), "default-layout", "single").unwrap();
            app.open_bytes(&egui::Context::default(), "restored.pdf", None, include_bytes!("../../../crates/ui-egui/tests/data/form.pdf").to_vec())
                .unwrap();
            let restored = app.views[0].id;
            let mut h = shown(app);
            launch(&mut h, &[text.into(), second.into()], enabled);
            let app = h.state_mut();
            assert_eq!(app.views.len(), 3);
            assert_eq!(app.views[0].id, restored);
            assert_eq!(app.views[0].view.display, PageDisplay::Single);
            for view in app.views.iter().skip(1) {
                assert_eq!(view.view.display, if enabled { PageDisplay::TwoUp } else { PageDisplay::Single });
                assert!(!view.view.continuous);
            }
            // The launch override never reaches the saved settings.
            assert_eq!(saved_display(app), PageDisplay::Single);
            // Existing --layout applies after the flag to the active document only.
            if enabled {
                app.set_launch_layout("continuous").unwrap();
            } else {
                app.set_option(&egui::Context::default(), "layout", "continuous").unwrap();
            }
            assert_eq!(app.views[2].view.display, PageDisplay::Single);
            assert!(app.views[2].view.continuous);
            app.set_option(&egui::Context::default(), "default-layout", "two-up").unwrap();
            assert_eq!(app.view_defaults.display, PageDisplay::TwoUp);
            assert!(app.view_defaults.continuous);
            assert_eq!(saved_display(app), PageDisplay::TwoUp);
            launch(&mut h, &[], enabled);
            assert_eq!(h.state().views.len(), 3);
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(second_path).unwrap();
    }

    #[test]
    fn explicit_layout_at_startup_reaches_named_files_without_two_paged() {
        let path = std::env::temp_dir().join(format!("pdfcraft-startup-layout-{}.pdf", std::process::id()));
        std::fs::write(&path, include_bytes!("../../../crates/ui-egui/tests/data/form.pdf")).unwrap();
        let second_path = path.with_extension("second.pdf");
        std::fs::copy(&path, &second_path).unwrap();
        let names = [path.to_str().unwrap(), second_path.to_str().unwrap()];
        for prefix in [&["--layout", "single"][..], &["--two-paged", "--layout", "single"][..], &["--layout", "single", "--two-paged"][..]] {
            for (count, restored, launch_zoom) in [(1, false, false), (2, true, false), (2, true, true)] {
                let zoom = if launch_zoom { &["--zoom", "125"][..] } else { &[][..] };
                let args =
                    Arguments::parse(prefix.iter().copied().chain(zoom.iter().copied()).chain(names.iter().take(count).copied()).map(str::to_owned));
                let two_paged = args.two_paged;
                let ctx = egui::Context::default();
                let mut app = test_app();
                app.reopen_last_session = false;
                app.set_option(&ctx, "default-layout", "continuous").unwrap();
                if restored {
                    app.open_bytes(&ctx, "restored.pdf", None, include_bytes!("../../../crates/ui-egui/tests/data/form.pdf").to_vec()).unwrap();
                    app.set_option(&ctx, "zoom", "75").unwrap();
                }
                // This is the entry app_creator calls, while the named files are still queued.
                open_requested(&mut app, &ctx, args);
                let mut h = shown(app);
                h.run_steps(2);
                let app = h.state();
                let first = usize::from(restored);
                let last = first + count - 1;
                assert_eq!(app.views.len(), count + first);
                assert_eq!(app.active, Some(last));
                assert_eq!(app.views[last].view.display, PageDisplay::Single);
                assert!(!app.views[last].view.continuous, "{prefix:?}, {count} files: explicit layout reaches the last launch file");
                if restored {
                    assert!(app.views[0].view.continuous);
                    assert_eq!(app.views[0].zoom(), 0.75);
                }
                for view in app.views.iter().skip(first).take(count - 1) {
                    assert_eq!(view.view.display, if two_paged { PageDisplay::TwoUp } else { PageDisplay::Single });
                    assert_eq!(view.view.continuous, !two_paged);
                }
                if launch_zoom {
                    for view in app.views.iter().skip(first) {
                        assert_eq!(view.zoom(), 1.25);
                    }
                }
                assert_eq!(saved_display(app), PageDisplay::Single);
                assert!(app.view_defaults.continuous);
            }
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(second_path).unwrap();
    }

    #[test]
    fn image_and_combine_startup_do_not_defer_layout_to_a_later_pdf() {
        let path = std::env::temp_dir().join(format!("pdfcraft-startup-non-document-{}.pdf", std::process::id()));
        std::fs::write(&path, include_bytes!("../../../crates/ui-egui/tests/data/form.pdf")).unwrap();
        for create_images in [true, false] {
            let ctx = egui::Context::default();
            let mut app = test_app();
            app.reopen_last_session = false;
            app.set_option(&ctx, "default-layout", "continuous").unwrap();
            app.open_bytes(&ctx, "existing.pdf", None, include_bytes!("../../../crates/ui-egui/tests/data/form.pdf").to_vec()).unwrap();
            open_requested(
                &mut app,
                &ctx,
                Arguments {
                    files: vec![path.to_str().unwrap().into()],
                    options: vec![("layout".into(), "single".into())],
                    create_images,
                    combine: !create_images,
                    // An unreadable image name must stop the import before any PDF is made.
                    skipped: if create_images { vec!["unreadable image".into()] } else { Vec::new() },
                    ..Default::default()
                },
            );
            assert_eq!(app.views.len(), 1);
            if create_images {
                assert!(!app.views[0].view.continuous, "image import keeps immediate view-option handling");
            } else {
                assert!(app.combine_showing());
                assert!(app.views[0].view.continuous);
            }
            app.open_launch_path(path.to_str().unwrap(), None, Some(1.25));
            let mut h = shown(app);
            h.run_steps(2);
            assert_eq!(h.state().views.len(), 2);
            assert!(h.state().views[1].view.continuous, "a later PDF must not inherit the tool launch's layout");
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn explicit_launch_layout_preserves_argument_order_and_active_file() {
        let path = std::env::temp_dir().join(format!("pdfcraft-explicit-layout-{}.pdf", std::process::id()));
        std::fs::write(&path, include_bytes!("../../../crates/ui-egui/tests/data/form.pdf")).unwrap();
        let second_path = path.with_extension("second.pdf");
        std::fs::copy(&path, &second_path).unwrap();
        let names = [path.to_str().unwrap(), second_path.to_str().unwrap()];
        for prefix in [["--two-paged", "--layout", "single"], ["--layout", "single", "--two-paged"]] {
            for count in [1, 2] {
                let args = Arguments::parse(prefix.into_iter().chain(names.iter().take(count).copied()).map(str::to_owned));
                let mut app = test_app();
                app.set_option(&egui::Context::default(), "default-layout", "continuous").unwrap();
                app.open_bytes(
                    &egui::Context::default(),
                    "restored.pdf",
                    None,
                    include_bytes!("../../../crates/ui-egui/tests/data/form.pdf").to_vec(),
                )
                .unwrap();
                let mut h = shown(app);
                launch(&mut h, &args.files, args.two_paged);
                let app = h.state_mut();
                for (key, value) in args.options {
                    assert_eq!(key, "layout");
                    app.set_launch_layout(&value).unwrap();
                }
                assert_eq!(app.active, Some(count));
                assert!(app.views[0].view.continuous);
                for view in app.views.iter().skip(1).take(count - 1) {
                    assert_eq!(view.view.display, PageDisplay::TwoUp);
                }
                assert_eq!(app.views[count].view.display, PageDisplay::Single);
                assert!(!app.views[count].view.continuous);
                assert!(app.view_defaults.continuous);
            }
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(second_path).unwrap();
    }
}

#[cfg(test)]
mod repeated_file_tests {
    use super::*;

    #[test]
    fn a_repeated_file_reuses_its_tab_and_receives_the_launch_override() {
        let path = std::env::temp_dir().join(format!("pdfcraft-repeated-startup-{}.pdf", std::process::id()));
        std::fs::write(&path, include_bytes!("../../../crates/ui-egui/tests/data/form.pdf")).unwrap();
        let name = path.to_str().unwrap().to_string();
        let mut app = test_app();
        app.set_option(&egui::Context::default(), "default-layout", "continuous").unwrap();
        let mut h = shown(app);
        launch(&mut h, std::slice::from_ref(&name), false);
        let original = h.state().views[0].id;
        launch(&mut h, &[name.clone(), name], true);
        let app = h.state_mut();
        assert_eq!(app.views.len(), 1);
        assert_eq!(app.views[0].id, original);
        assert_eq!(app.views[0].view.display, PageDisplay::TwoUp);
        assert!(!app.views[0].view.continuous);
        app.set_launch_layout("single").unwrap();
        assert_eq!(app.views[0].view.display, PageDisplay::Single);
        assert!(app.view_defaults.continuous);
        std::fs::remove_file(path).unwrap();
    }
}
