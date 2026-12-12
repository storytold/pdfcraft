//! PdfCraft in the browser. Build: `cd apps/pdfcraft-web && trunk build --release`
//! (trunk generates the JS loader; no handwritten JS — plan/execution-plan.md §1).

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

// PLAN: apps/pdfcraft-web/Cargo.toml needs `craft = { workspace = true, features = ["host", "platform", "ui", "web-host"] }`; the manifest is not in this set's Files table.

#[cfg(any(target_arch = "wasm32", test))]
mod api;

#[cfg(target_arch = "wasm32")]
fn main() {
    use std::sync::Arc;

    use pdfcraft_ui_egui::{AppServices, PdfCraftApp};

    let options = eframe::WebOptions { renderer: eframe::Renderer::Glow, ..Default::default() };
    wasm_bindgen_futures::spawn_local(async move {
        let Some(canvas) = app_canvas() else { return };
        let started = eframe::WebRunner::new()
            .start(
                canvas,
                options,
                Box::new(|cc| {
                    // `settings::open()` is a store over `craft::settings::LocalStorageFiles` on wasm32, with the former PrintCraft key migrated.
                    let settings = pdfcraft_ui_egui::settings::open();
                    install_runtime(cc, startup_lang(settings.get().behavior.language.as_deref()))?;
                    let ctx = cc.egui_ctx.clone();
                    let wake = craft::host::Wake::new(move || ctx.request_repaint());
                    // Files to open: a `?file=` download, the embedding page's `pdfcraft:open`, a drop.
                    let (intake, opens) = craft::platform::open::FileIntake::new(wake.clone());
                    // Picks read the browser's files, holding at most `MAX_OPEN_BYTES` until they are taken; saves go
                    // through the browser's save picker or download.
                    let limits = craft::platform::browser_files::PickLimits {
                        pending_bytes: usize::try_from(host::MAX_OPEN_BYTES).unwrap_or(usize::MAX),
                        ..craft::platform::browser_files::PickLimits::DEFAULT
                    };
                    let file_wake = wake.clone();
                    let files = craft::platform::browser_files::BrowserFiles::new(move || file_wake.wake())
                        .limits(limits)
                        .page_saves(craft_web_host::files::page_save);
                    let app_host = craft::host::Host::builder(pdfcraft_ui_egui::APP_INFO)
                        .files(Arc::new(files))
                        .i18n(pdfcraft_ui_egui::i18n::host_catalogs())
                        .build();
                    let mut app = PdfCraftApp::with_host(Arc::new(app_host), AppServices::system(&cc.egui_ctx, intake));
                    app.session = std::mem::take(&mut app.session).with_wall_clock(
                        || (js_sys::Date::now() / 1000.0).floor() as i64,
                        // JavaScript reports minutes west of UTC; the session uses seconds east.
                        || (-js_sys::Date::new_0().get_timezone_offset() * 60.0) as i64,
                    );
                    // What the About window's Copy button reports (packaging/web/package.sh exports both).
                    app.build_commit = option_env!("PDFCRAFT_BUILD_SHA").map(str::to_owned);
                    app.build_date = option_env!("PDFCRAFT_BUILD_DATE").map(str::to_owned);
                    // The web host always draws with eframe's WebGL (glow) renderer.
                    app.renderer = Some("WebGL (glow)".to_owned());
                    app.apply_settings(&settings.get());
                    app.attach_settings(settings);
                    // `?embedded`: hide external community links when framed without `allow-popups` (#2490).
                    if query_flag("embedded") {
                        app.embedded = true;
                    }
                    // `?file=<url>` opens a PDF from a URL (same-origin or CORS-enabled).
                    if let Some(url) = query_param("file") {
                        let opens = opens.clone();
                        let ctx = cc.egui_ctx.clone();
                        wasm_bindgen_futures::spawn_local(async move {
                            let name = url.rsplit('/').next().unwrap_or("document.pdf").split('?').next().unwrap_or("document.pdf").to_string();
                            match fetch_bytes(&url).await {
                                Ok(bytes) => opens.open_bytes(name, Arc::from(bytes)),
                                Err(e) => {
                                    eframe::web_sys::console::error_1(&format!("PdfCraft: could not fetch {url}: {e}").into());
                                    // Shown in the app too, not only in the console (#173).
                                    let text = pdfcraft_ui_egui::i18n::fmt(
                                        pdfcraft_ui_egui::i18n::t("Couldn't open {name}: {e}"),
                                        &[("name", &name), ("e", &e)],
                                    );
                                    let _ = craft::ui::notices::NoticeCenter::new().post(&ctx, &craft::ui::notices::PostedNotice::new(text), &[]);
                                }
                            }
                        });
                    }
                    // Files the system hands an installed copy ("Open with", double-click), through
                    // the manifest's `file_handlers`; a no-op in browsers without File Handling.
                    launch_queue::listen(opens.clone(), cc.egui_ctx.clone());
                    // Host modes (`host` below, over `craft-web-host`): `?host=parent`, a
                    // same-origin page embedding PdfCraft in an iframe (such as the Nextcloud
                    // app), or `data-host="page"` on the canvas, a host that runs the module in
                    // its own document.
                    if let Some(bridge) = app_canvas().as_ref().and_then(host::Bridge::connect) {
                        // `?author=`: the host's name for the user signs their comments,
                        // unless they chose a name in PdfCraft (the web default is "Guest").
                        if let Some(author) = query_param("author").map(|a| a.trim().to_string()).filter(|a| !a.is_empty())
                            && app.comment_prefs.author == "Guest"
                        {
                            app.comment_prefs.author = author.chars().take(200).collect();
                        }
                        bridge.listen(opens.clone());
                        app.host_save = Some(bridge.save_fn());
                        app.host_dirty = Some(bridge.dirty_fn());
                        bridge.post_ready();
                    } else if query_param("host").as_deref() == Some("parent") {
                        eframe::web_sys::console::warn_1(
                            &"PdfCraft: ?host=parent needs a framing page on the same origin; saves download instead".into(),
                        );
                    }
                    // `?control`: `window.pdfcraft`, the page's command API (`api`). Opt-in: the control
                    // channel keeps the accessibility tree of every frame.
                    if query_param("control").is_some() {
                        let (requests, receiver) = std::sync::mpsc::channel();
                        app.attach_control(craft::automation::ControlChannel::new(receiver));
                        api::install(requests, wake);
                    }
                    Ok(Box::new(app))
                }),
            )
            .await;
        if let Err(e) = started {
            eframe::web_sys::console::error_1(&e);
            if let Some(bridge) = app_canvas().as_ref().and_then(host::Bridge::connect) {
                bridge.post_failed(&e.as_string().unwrap_or_else(|| format!("{e:?}")));
            }
        }
    });
}

/// The language the interface starts in: the saved preference, else the browser's.
#[cfg(target_arch = "wasm32")]
fn startup_lang(saved: Option<&str>) -> pdfcraft_ui_egui::i18n::Lang {
    use pdfcraft_ui_egui::i18n::{AUTO, Lang, normalize_pref};
    Lang::from_pref(saved.and_then(normalize_pref).unwrap_or(AUTO))
}

/// Installs the framework runtime on eframe's context, with the interface fonts of `lang`. Once
/// per context, before the app is built. The browser draws the page's frame and opens no OS
/// windows, so the spec names no frame and no app id.
#[cfg(target_arch = "wasm32")]
fn install_runtime(cc: &eframe::CreationContext<'_>, lang: pdfcraft_ui_egui::i18n::Lang) -> Result<(), String> {
    use craft::host::target::ShellInfo;
    use craft::ui::InstallSpec;
    let ctx = cc.egui_ctx.clone();
    let system = craft::ui::runtime::env::SystemReader::start(move || ctx.request_repaint());
    let spec = InstallSpec::new(ShellInfo::default(), std::sync::Arc::new(craft::window::system::SystemWindows)).system(system);
    craft::ui::shell::embed::install(&cc.egui_ctx, spec, &pdfcraft_ui_egui::fonts::ui_fonts(lang))
        .map(drop)
        .map_err(|error| format!("the runtime could not be installed: {error}"))
}

#[cfg(target_arch = "wasm32")]
fn query_param(key: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    web_sys::UrlSearchParams::new_with_str(&search).ok()?.get(key)
}

#[cfg(target_arch = "wasm32")]
fn query_flag(key: &str) -> bool {
    let Some(search) = web_sys::window().and_then(|w| w.location().search().ok()) else { return false };
    let Ok(params) = web_sys::UrlSearchParams::new_with_str(&search) else { return false };
    params.has(key) && params.get(key).as_deref() != Some("0") && params.get(key).as_deref() != Some("false")
}

#[cfg(target_arch = "wasm32")]
async fn fetch_bytes(url: &str) -> Result<Vec<u8>, String> {
    use eframe::wasm_bindgen::JsCast;
    let window = web_sys::window().ok_or("no window")?;
    let resp = wasm_bindgen_futures::JsFuture::from(window.fetch_with_str(url)).await.map_err(|e| format!("{e:?}"))?;
    let resp: web_sys::Response = resp.dyn_into().map_err(|_| "not a response")?;
    if !resp.ok() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let buf = wasm_bindgen_futures::JsFuture::from(resp.array_buffer().map_err(|e| format!("{e:?}"))?).await.map_err(|e| format!("{e:?}"))?;
    Ok(js_sys::Uint8Array::new(&buf).to_vec())
}

/// The app's canvas: the one element `index.html` and every embedding page must provide, with
/// the id the app looks up.
#[cfg(target_arch = "wasm32")]
fn app_canvas() -> Option<web_sys::HtmlCanvasElement> {
    use eframe::wasm_bindgen::JsCast;
    web_sys::window()?.document()?.get_element_by_id("pdfcraft").and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
}

/// Host modes: how the page embedding PdfCraft passes files in and takes saves back. The messages
/// and the two transports are `craft-web-host`'s (storytold/craft-libs), the same contract as the
/// other Craft apps' bridges, with the `pdfcraft:` prefix. This module is PdfCraft's part of it.
///
/// - `?host=parent` is the `postMessage` bridge for a same-origin page that embeds PdfCraft in an
///   iframe (such as the Nextcloud app). With a parent on another origin there is no bridge: the
///   app runs as if unframed and saves download (#2167). `data-host="page"` on the app's canvas
///   is for a host that loads the module into its own document, with no iframe: the same messages
///   travel as DOM `CustomEvent`s on that canvas. `?host=parent` wins when both are present.
/// - `pdfcraft:ready` once the app is listening; send files now. PdfCraft reads bytes, so it
///   says `file: false` and a host sends `bytes`.
/// - `pdfcraft:open` (from the host): `{ name, bytes }` holding a PDF. It opens in a tab, like a
///   `?file=` URL; a file over [`host::MAX_OPEN_BYTES`] is refused before it is copied.
/// - `pdfcraft:save` (to the host): `{ name, saveAs, bytes }` when the user saves through the
///   connected bridge. The host stores the file and reports its own errors.
/// - `pdfcraft:dirty` whenever unsaved work appears or goes away, `pdfcraft:failed` when the app
///   couldn't start.
#[cfg(target_arch = "wasm32")]
mod host {
    use std::rc::Rc;
    use std::sync::Arc;

    use craft::platform::open::IntakeSender;
    use craft_web_host::web::{FileData, Host, Message};

    /// The app id in the host messages (`pdfcraft:ready`).
    const APP: &str = "pdfcraft";

    /// The name a file gets when the host sent none (the crate says `document` for a blank name).
    const DEFAULT_NAME: &str = "document.pdf";

    /// The largest file the host may hand over to open, checked before it is copied (the app's own readers have their own limits).
    pub(super) const MAX_OPEN_BYTES: u64 = 512 << 20;

    #[derive(Clone)]
    pub struct Bridge {
        host: Rc<Host>,
    }

    impl Bridge {
        /// The bridge for this page, or `None` when PdfCraft isn't hosted: no `?host=parent` and
        /// no `data-host="page"` on the canvas, an unframed `?host=parent` page, or a parent on
        /// another origin (messages only go to this origin, so the browser would drop every save
        /// without an error while the document showed as saved, #2167).
        pub fn connect(canvas: &web_sys::HtmlCanvasElement) -> Option<Self> {
            Some(Self { host: Rc::new(Host::connect(APP, canvas)?) })
        }

        pub fn post_ready(&self) {
            let _ = self.host.post_ready(env!("CARGO_PKG_VERSION"), false);
        }

        /// The app couldn't start (no WebGL, for example): let the host say so.
        pub fn post_failed(&self, error: &str) {
            let _ = self.host.post_failed(error, None);
        }

        /// Hear `pdfcraft:open` and hand the file to the app's intake, like a `?file=` download.
        pub fn listen(&self, opens: IntakeSender) {
            self.host.listen(move |message| {
                if let Message::Open { name, data } = message {
                    queue_open(&name, &data, &opens);
                }
            });
        }

        pub fn save_fn(&self) -> pdfcraft_ui_egui::HostSaveFn {
            let host = self.host.clone();
            Box::new(move |name, bytes, save_as| host.post_save(name, bytes, None, save_as))
        }

        pub fn dirty_fn(&self) -> pdfcraft_ui_egui::HostDirtyFn {
            let host = self.host.clone();
            // A host starts out clean: the first report is a change only when it is dirty.
            let mut last = false;
            Box::new(move |dirty: bool| {
                if dirty != last {
                    last = dirty;
                    host.post_dirty(dirty);
                }
            })
        }
    }

    /// The `pdfcraft:open` payload, `{ name, bytes }` where `bytes` holds a PDF: hand it to the
    /// intake, which wakes the app. The crate has cleaned the name (and cut it to 255
    /// characters); a blank one comes as `document` and becomes `document.pdf`.
    fn queue_open(name: &str, data: &FileData, opens: &IntakeSender) {
        let name = if name == "document" { DEFAULT_NAME } else { name }.to_string();
        let FileData::Bytes(view) = data else {
            eframe::web_sys::console::warn_1(&format!("PdfCraft: host file {name} came as a File; PdfCraft reads bytes only; not opened").into());
            return;
        };
        // A file from the host is untrusted input: refuse an oversized one before copying it into the app's memory.
        if data.size() > MAX_OPEN_BYTES as f64 {
            eframe::web_sys::console::warn_1(
                &format!("PdfCraft: host file is {} bytes, over the {} MiB host open limit; not opened", data.size(), MAX_OPEN_BYTES >> 20).into(),
            );
            return;
        }
        opens.open_bytes(name, Arc::from(view.to_vec()));
    }
}

/// The name a file opened from the system shows under: the first name the browser gave that isn't
/// blank (the file's own name, then the handle's), or `document.pdf` when there is none.
#[cfg(any(target_arch = "wasm32", test))]
fn file_name(names: impl IntoIterator<Item = Option<String>>) -> String {
    names.into_iter().flatten().find(|n| !n.trim().is_empty()).unwrap_or_else(|| "document.pdf".to_string())
}

/// Refuse a file from the system that is over `limit` bytes before it is read into memory. The size
/// comes from the browser: a size that is not a number is refused too.
#[cfg(any(target_arch = "wasm32", test))]
fn check_size(size: f64, limit: u64) -> Result<(), String> {
    // `!(a <= b)` and not `a > b`: NaN compares false both ways and must be refused.
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    if !(size <= limit as f64) {
        return Err(format!("{size} bytes, over the {} MiB limit", limit >> 20));
    }
    Ok(())
}

/// File Handling: an installed copy of the page (a PWA) is registered by `manifest.webmanifest`'s
/// `file_handlers` as a PDF handler, so the system can open PDFs with it. The browser passes the
/// files through `window.launchQueue` as `FileSystemFileHandle`s; each opens in a tab, like a
/// `?file=` download. `web-sys` has no stable binding for the queue, so it is reached through
/// `Reflect`. Browsers without the API (Firefox, Safari, an uninstalled tab) have no
/// `launchQueue`, and then this does nothing.
#[cfg(target_arch = "wasm32")]
mod launch_queue {
    use std::sync::Arc;

    use craft::platform::open::IntakeSender;
    use eframe::wasm_bindgen::{JsCast, JsValue, closure::Closure};

    pub fn listen(opens: IntakeSender, ctx: egui::Context) {
        let Some(window) = web_sys::window() else { return };
        let Ok(queue) = js_sys::Reflect::get(&window, &JsValue::from_str("launchQueue")) else { return };
        if queue.is_undefined() || queue.is_null() {
            return;
        }
        let Some(set_consumer) =
            js_sys::Reflect::get(&queue, &JsValue::from_str("setConsumer")).ok().and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        else {
            return;
        };
        let consumer = Closure::<dyn FnMut(JsValue)>::new(move |params: JsValue| {
            let Ok(files) = js_sys::Reflect::get(&params, &JsValue::from_str("files")) else { return };
            if !js_sys::Array::is_array(&files) {
                return;
            }
            // Read the files of one launch one after another, in the order the system gave them,
            // and hand each to the app's intake as soon as it is read: their tabs open in that
            // order, and the first appears without waiting for the rest.
            let handles: Vec<JsValue> = js_sys::Array::from(&files).iter().collect();
            let (opens, ctx) = (opens.clone(), ctx.clone());
            wasm_bindgen_futures::spawn_local(async move {
                for handle in &handles {
                    match read(handle).await {
                        Ok((name, bytes)) => opens.open_bytes(name, Arc::from(bytes)),
                        Err((name, e)) => {
                            eframe::web_sys::console::error_1(&format!("PdfCraft: could not open {name}: {e}").into());
                            // Shown in the app too, like a `?file=` download that fails.
                            let text =
                                pdfcraft_ui_egui::i18n::fmt(pdfcraft_ui_egui::i18n::t("Couldn't open {name}: {e}"), &[("name", &name), ("e", &e)]);
                            let _ = craft::ui::notices::NoticeCenter::new().post(&ctx, &craft::ui::notices::PostedNotice::new(text), &[]);
                        }
                    }
                }
            });
        });
        // The queue holds launches made before a consumer was set and delivers them now; the
        // consumer lives as long as the page.
        match set_consumer.call1(&queue, consumer.as_ref()) {
            Ok(_) => consumer.forget(),
            Err(e) => eframe::web_sys::console::error_1(&format!("PdfCraft: could not receive files opened from the system: {e:?}").into()),
        }
    }

    /// The file behind one handle, `(name, bytes)`, or `(name, error)`. A file from the system is
    /// untrusted input: an oversized one is refused before it is read into memory.
    async fn read(handle: &JsValue) -> Result<(String, Vec<u8>), (String, String)> {
        // The handle's name is known before `getFile()` runs, so errors on the way still name the
        // file the user opened (the file's own name, read later, is normally the same).
        let handle_name = super::file_name([js_sys::Reflect::get(handle, &JsValue::from_str("name")).ok().and_then(|n| n.as_string())]);
        let named = |e: &str| (handle_name.clone(), e.to_string());
        let get_file = js_sys::Reflect::get(handle, &JsValue::from_str("getFile"))
            .ok()
            .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
            .ok_or_else(|| named("not a file (a folder?)"))?;
        let promise = get_file
            .call0(handle)
            .ok()
            .and_then(|p| p.dyn_into::<js_sys::Promise>().ok())
            .ok_or_else(|| named("the browser did not return the file"))?;
        let file: web_sys::File = wasm_bindgen_futures::JsFuture::from(promise)
            .await
            .ok()
            .and_then(|f| f.dyn_into().ok())
            .ok_or_else(|| named("the file could not be read (moved, or no permission?)"))?;
        let name = super::file_name([Some(file.name()), Some(handle_name.clone())]);
        super::check_size(file.size(), super::host::MAX_OPEN_BYTES).map_err(|e| (name.clone(), e))?;
        let buf =
            wasm_bindgen_futures::JsFuture::from(file.array_buffer()).await.map_err(|e| (name.clone(), format!("could not read the file: {e:?}")))?;
        Ok((name, js_sys::Uint8Array::new(&buf).to_vec()))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("pdfcraft-web targets wasm32: run `trunk serve` or `trunk build --release` in apps/pdfcraft-web");
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    fn read(rel: &str) -> String {
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
    }

    /// The attributes of every `<link>` element in `html`, outside comments: a tag that is only
    /// mentioned in a comment, or commented out, is not on the page.
    fn links(html: &str) -> Vec<std::collections::BTreeMap<String, String>> {
        let mut page = String::new();
        let mut rest = html;
        while let Some(start) = rest.find("<!--") {
            page.push_str(&rest[..start]);
            rest = rest[start..].find("-->").map_or("", |end| &rest[start + end + 3..]);
        }
        page.push_str(rest);
        page.split("<link").skip(1).filter_map(|tag| tag.split('>').next()).map(attributes).collect()
    }

    /// The attributes of one tag's text (after `<link`, before `>`), the way HTML reads them:
    /// spaces may surround `=`, a value may be double-quoted, single-quoted or bare, and a name
    /// with no `=` (`data-trunk`) has the value "". Every step consumes at least one character,
    /// so malformed text ends the loop instead of spinning on it.
    fn attributes(tag: &str) -> std::collections::BTreeMap<String, String> {
        let mut attrs = std::collections::BTreeMap::new();
        let mut chars = tag.chars().peekable();
        let skip_space = |chars: &mut std::iter::Peekable<std::str::Chars<'_>>| {
            while chars.next_if(|c| c.is_whitespace() || *c == '/').is_some() {}
        };
        loop {
            skip_space(&mut chars);
            let mut name = String::new();
            while let Some(c) = chars.next_if(|c| !c.is_whitespace() && *c != '=' && *c != '/') {
                name.push(c);
            }
            skip_space(&mut chars);
            let mut value = String::new();
            if chars.next_if_eq(&'=').is_some() {
                // Only whitespace here: `/` after `=` starts an unquoted value (`href=/a.json`).
                while chars.next_if(|c| c.is_whitespace()).is_some() {}
                match chars.next_if(|c| *c == '"' || *c == '\'') {
                    Some(quote) => value.extend(chars.by_ref().take_while(|c| *c != quote)),
                    None => {
                        while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
                            value.push(c);
                        }
                    }
                }
            }
            if name.is_empty() {
                // A stray `=` or quote with no name before it: drop it and go on; at the end, stop.
                if chars.next().is_none() {
                    return attrs;
                }
                continue;
            }
            attrs.insert(name, value);
        }
    }

    /// Whether `html` has a `<link>` with every one of `want`'s attributes and values.
    fn has_link(html: &str, want: &[(&str, &str)]) -> bool {
        links(html).iter().any(|attrs| want.iter().all(|(k, v)| attrs.get(*k).map(String::as_str) == Some(*v)))
    }

    #[test]
    fn links_ignore_comments() {
        let live = r#"<link data-trunk rel="copy-file" href="a.json" />"#;
        assert!(has_link(live, &[("data-trunk", ""), ("rel", "copy-file"), ("href", "a.json")]));
        assert!(!has_link(&format!("<!-- {live} -->"), &[("rel", "copy-file")]), "a commented-out link is not on the page");
        assert!(!has_link(r#"<link rel="icon" href="a.json" />"#, &[("rel", "copy-file")]), "every attribute must match");
        // HTML allows spaces around `=`, single quotes and bare values.
        assert!(has_link(r#"<link rel = "manifest" href = 'm.json' >"#, &[("rel", "manifest"), ("href", "m.json")]));
        assert!(has_link("<link rel=manifest href=m.json>", &[("rel", "manifest"), ("href", "m.json")]));
        // A bare value keeps its leading slash, as in HTML: `/m.json` is not `m.json`.
        let rooted = "<link rel=manifest href=/manifest.webmanifest>";
        assert!(has_link(rooted, &[("href", "/manifest.webmanifest")]));
        assert!(!has_link(rooted, &[("href", "manifest.webmanifest")]), "the slash is part of the value");
        // Malformed text ends instead of looping: a stray `=`, an unclosed quote, a lone name.
        for tag in [r#"<link = "x" rel="icon">"#, r#"<link rel="icon"#, "<link rel=", "<link ="] {
            let _ = links(tag);
        }
        assert!(has_link(r#"<link = "x" rel="icon">"#, &[("rel", "icon")]));
    }

    /// The installed app is offered for PDFs only if the page links a manifest that Trunk copies
    /// into the site, and that manifest declares a PDF file handler inside the app's scope.
    #[test]
    fn manifest_registers_pdf_file_handler() {
        let html = read("index.html");
        assert!(has_link(&html, &[("rel", "manifest"), ("href", "manifest.webmanifest")]), "index.html must link the manifest");
        assert!(has_link(&html, &[("data-trunk", ""), ("rel", "copy-file"), ("href", "manifest.webmanifest")]), "Trunk must copy the manifest");

        let m: serde_json::Value = serde_json::from_str(&read("manifest.webmanifest")).expect("manifest is JSON");
        assert_eq!(m["scope"], "./");
        let handlers = m["file_handlers"].as_array().expect("file_handlers");
        let pdf = handlers.iter().find(|h| h["accept"]["application/pdf"].is_array()).expect("a handler for application/pdf");
        assert!(pdf["accept"]["application/pdf"].as_array().into_iter().flatten().any(|e| e == ".pdf"));
        // Relative to the manifest, so the site works under any path (packaging/web/package.sh).
        assert_eq!(pdf["action"], "./", "the action must stay inside the scope");
        // Installability: a name, a start URL inside the scope and an app window.
        assert_eq!(m["name"], "PdfCraft");
        assert_eq!(m["start_url"], "./");
        assert_eq!(m["display"], "standalone");
        // A second PDF opens as a tab in the window already open, not in a new window.
        let modes = m["launch_handler"]["client_mode"].as_array().expect("launch_handler.client_mode");
        assert_eq!(modes.first().and_then(|v| v.as_str()), Some("focus-existing"));
    }

    /// Every manifest icon is a file the `copy-dir` of `assets/app-icon/hicolor` into `icons/`
    /// puts in the site; a missing icon makes the browser refuse to install the app.
    #[test]
    fn manifest_icons_exist() {
        let html = read("index.html");
        assert!(
            has_link(&html, &[("data-trunk", ""), ("rel", "copy-dir"), ("href", "../../assets/app-icon/hicolor"), ("data-target-path", "icons")]),
            "Trunk must copy the app icons into icons/"
        );
        let m: serde_json::Value = serde_json::from_str(&read("manifest.webmanifest")).expect("manifest is JSON");
        let icons = m["icons"].as_array().expect("icons");
        assert!(icons.iter().any(|i| i["sizes"] == "512x512"), "browsers want a 512 px icon to install");
        for icon in icons {
            let src = icon["src"].as_str().expect("icon src");
            let rel = src.strip_prefix("icons/").expect("icons live under icons/");
            let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/app-icon/hicolor").join(rel);
            assert!(file.is_file(), "{src}: no {}", file.display());
        }
    }

    #[test]
    fn launched_file_keeps_its_name() {
        assert_eq!(super::file_name([Some("Invoice 42.pdf".into())]), "Invoice 42.pdf");
        assert_eq!(super::file_name([Some("   ".into())]), "document.pdf");
        assert_eq!(super::file_name([None]), "document.pdf");
        // The file's own name first, the handle's when the file's is blank.
        assert_eq!(super::file_name([Some("a.pdf".into()), Some("b.pdf".into())]), "a.pdf");
        assert_eq!(super::file_name([Some(String::new()), Some("b.pdf".into())]), "b.pdf");
    }

    #[test]
    fn launched_file_size_limit() {
        let limit = 512u64 << 20;
        assert!(super::check_size(0.0, limit).is_ok());
        assert!(super::check_size(limit as f64, limit).is_ok(), "exactly at the limit opens");
        let over = super::check_size(limit as f64 + 1.0, limit).expect_err("over the limit is refused");
        assert!(over.contains("512 MiB"), "{over}");
        assert!(super::check_size(f64::NAN, limit).is_err(), "a size that is not a number is refused");
        assert!(super::check_size(f64::INFINITY, limit).is_err());
    }
}
