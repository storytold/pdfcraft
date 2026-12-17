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
                        craft::ui::runtime::windows::WindowHost::of(&cc.egui_ctx).keep_access_tree();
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

#[cfg(any(target_arch = "wasm32", test))]
fn check_content_length(header: Option<&str>, limit: u64) -> Result<Option<usize>, String> {
    let Some(raw) = header else { return Ok(None) };
    let Ok(len) = raw.trim().parse::<u64>() else { return Ok(None) };
    if len > limit {
        return Err(format!("file is {len} bytes, over the {} MiB limit", limit >> 20));
    }
    Ok(usize::try_from(len).ok())
}

#[cfg(target_arch = "wasm32")]
async fn fetch_bytes(url: &str) -> Result<Vec<u8>, String> {
    use eframe::wasm_bindgen::{JsCast, JsValue};
    let window = web_sys::window().ok_or("no window")?;
    let resp = wasm_bindgen_futures::JsFuture::from(window.fetch_with_str(url)).await.map_err(|e| format!("{e:?}"))?;
    let resp: web_sys::Response = resp.dyn_into().map_err(|_| "not a response")?;
    if !resp.ok() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let content_length = resp.headers().get("content-length").ok().flatten();
    let declared_len = check_content_length(content_length.as_deref(), host::MAX_OPEN_BYTES)?;
    let max_bytes = usize::try_from(host::MAX_OPEN_BYTES).unwrap_or(usize::MAX);
    if let Some(body) = resp.body() {
        let reader: web_sys::ReadableStreamDefaultReader = body.get_reader().dyn_into().map_err(|_| "not a stream reader")?;
        let mut out = Vec::with_capacity(declared_len.unwrap_or(0).min(max_bytes));
        let done_key = JsValue::from_str("done");
        let value_key = JsValue::from_str("value");
        loop {
            let next = wasm_bindgen_futures::JsFuture::from(reader.read()).await.map_err(|e| format!("{e:?}"))?;
            let done = js_sys::Reflect::get(&next, &done_key).map_err(|e| format!("{e:?}"))?.as_bool().unwrap_or(false);
            if done {
                break;
            }
            let value = js_sys::Reflect::get(&next, &value_key).map_err(|e| format!("{e:?}"))?;
            let chunk: js_sys::Uint8Array = value.dyn_into().map_err(|_| "unexpected stream chunk")?;
            let chunk_len = usize::try_from(chunk.byte_length()).map_err(|_| format!("file exceeds the {} MiB limit", host::MAX_OPEN_BYTES >> 20))?;
            if out.len().saturating_add(chunk_len) > max_bytes {
                let _ = reader.cancel();
                return Err(format!("file exceeds the {} MiB limit", host::MAX_OPEN_BYTES >> 20));
            }
            let start = out.len();
            out.resize(start + chunk_len, 0);
            chunk.copy_to(&mut out[start..]);
        }
        return Ok(out);
    }
    let buf = wasm_bindgen_futures::JsFuture::from(resp.array_buffer().map_err(|e| format!("{e:?}"))?).await.map_err(|e| format!("{e:?}"))?;
    let view = js_sys::Uint8Array::new(&buf);
    if u64::from(view.byte_length()) > host::MAX_OPEN_BYTES {
        return Err(format!("file is {} bytes, over the {} MiB limit", view.byte_length(), host::MAX_OPEN_BYTES >> 20));
    }
    Ok(view.to_vec())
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

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("pdfcraft-web targets wasm32: run `trunk serve` or `trunk build --release` in apps/pdfcraft-web");
}

#[cfg(test)]
mod fetch_limit_tests {
    use super::check_content_length;

    const LIMIT: u64 = 512 << 20;

    #[test]
    fn accepts_missing_or_within_limit_content_length() {
        assert_eq!(check_content_length(None, LIMIT), Ok(None));
        assert_eq!(check_content_length(Some("not-a-number"), LIMIT), Ok(None));
        assert_eq!(check_content_length(Some("1024"), LIMIT), Ok(Some(1024)));
        assert_eq!(check_content_length(Some(&LIMIT.to_string()), LIMIT), Ok(usize::try_from(LIMIT).ok()));
    }

    #[test]
    fn rejects_content_length_above_limit() {
        let over = (LIMIT + 1).to_string();
        assert!(check_content_length(Some(&over), LIMIT).is_err());
    }
}
