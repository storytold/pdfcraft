# Hosting FreakReader for the web

`freakreader-web-<version>.zip` (from the GitHub release, or `packaging/web/package.sh`) holds a
static site in `freakreader-web-<version>/`:

| File | What it is |
|---|---|
| `index.html` | The page. It loads everything through relative URLs. |
| `freakreader-web-<hash>.js` | wasm-bindgen glue (generated, ES module) |
| `freakreader-web-<hash>_bg.wasm` | The app, about 13 MB, or 5 MB with compression |
| `freakreader-ocr-worker-<hash>.js`, `_bg.wasm`, `_loader.js` | The text recognition worker (about 3 MB), started only when OCR runs |
| `_headers`, `.htaccess` | Sample header rules for Netlify/Cloudflare Pages and Apache |
| `models/` | The text recognition (OCR) models, about 12 MB, with their licences (CC-BY-SA-4.0) |

There is no server-side code. Upload the folder's contents anywhere that serves static files.

## Any path works

All URLs in `index.html` are relative (`public_url = "./"` in `apps/freakreader-web/Trunk.toml`),
so the site works at a domain root (`https://example.com/`), under a prefix
(`https://example.com/tools/freakreader/`) and from a CDN bucket. The asset names carry a content
hash, so they can be cached forever. Only `index.html` needs revalidation.

Add `?file=<URL-encoded document URL>` to open a PDF on startup. The document must be served
from the same origin or allow the app's origin through CORS. If the user starts working before
the download finishes, the downloaded file opens in a background tab; the current document,
workspace and Save target stay selected. Click the downloaded file's tab to switch to it.

## Required server settings

- **MIME type:** serve `.wasm` as `application/wasm`. Browsers refuse to stream-compile it under
  any other type, and the app then loads slowly or not at all. Serve `.js` as `text/javascript`.
  Most hosts already do both. For nginx, check that `mime.types` has `application/wasm wasm;`.
- **Compression:** turn on gzip or Brotli for `.wasm`, `.js` and `.html`. That takes the
  download from about 13 MB to about 5 MB. You can also precompress (`brotli -k *.wasm`) and let
  the server send `Content-Encoding: br`.
- **Caching:** `Cache-Control: public, max-age=31536000, immutable` on the hashed `.wasm` and
  `.js` files, and `no-cache` on `index.html`.
- **HTTPS:** WebGPU (and the clipboard) only work in a secure context, which means `https://`
  or `http://localhost`. Over plain HTTP elsewhere, the app falls back to WebGL2.
- **No special isolation headers:** FreakReader doesn't use `SharedArrayBuffer`, so it doesn't
  need `Cross-Origin-Opener-Policy` or `Cross-Origin-Embedder-Policy`. If your site already sends
  COEP `require-corp`, also send `Cross-Origin-Resource-Policy: same-origin` (or `cross-origin`
  when the files live on a CDN) on the app's files.

nginx example:

```nginx
location /freakreader/ {
    types { application/wasm wasm; text/javascript js; text/html html; }
    gzip on;
    gzip_types application/wasm text/javascript text/html;
    location ~* \.(wasm|js)$ { add_header Cache-Control "public, max-age=31536000, immutable"; }
    location ~* index\.html$ { add_header Cache-Control "no-cache"; }
}
```

Local test: `python3 -m http.server 8765` inside the folder, then open http://localhost:8765/.

## Text recognition (OCR)

Scan & OCR ▸ Recognize Text downloads `models/PP-OCRv5_mobile_det.onnx`,
`models/latin_PP-OCRv5_mobile_rec.onnx` and `models/latin_PP-OCRv5_mobile_rec.yml` (about 13 MB),
relative to the page, the first time it is opened in a visit. The browser reads English and the
accented Latin alphabets; the Greek, Chinese and Japanese recognisers are for the desktop app.
Keep `models/` beside `index.html`. The app loads only the files whose SHA-256 matches
`ATTRIBUTION.toml`, so a wrong file fails like a missing one. Their file names carry no content
hash, so the app asks the server before using a cached copy (`no-cache`): the server must answer
that check correctly (an ETag, or a `Last-Modified` that changes whenever the file does). Without
the models, everything else works and the Recognize Text dialog says the download failed.

Pages are read in Web Workers (`freakreader-ocr-worker-<hash>_loader.js`, a module worker), so the
app keeps responding, and two pages are read at once on a machine with three or more cores. Each
worker needs about 600 MB while it reads; idle workers close after a minute. The workers need no
special headers, but a `Content-Security-Policy` must allow them (`worker-src 'self'`, or
`script-src 'self'`). Where they can't start, the app reads the pages itself, a page at a time,
and doesn't respond while each page is read.

From a source build, `trunk build --release` doesn't fetch the models. Add them with
`cargo xtask models dist/web/models` (after the build, which replaces `dist/web`).

## Embedding in a page (iframe)

```html
<iframe
  src="https://example.com/freakreader/"
  title="FreakReader PDF workbench"
  style="width: 100%; height: 720px; border: 0;"
  allow="fullscreen; clipboard-read; clipboard-write"
  allowfullscreen>
</iframe>
```

- The app fills the iframe and follows its size, so size the iframe and not the app.
- Keyboard shortcuts go to the iframe after the user clicks into it, as with any embedded app.
- **Cross-origin embeds** work. Preferences are kept in the iframe's `localStorage`. Browsers
  that partition or block third-party storage may forget them between visits, and the app
  then starts with defaults.
- **Sandboxed iframes** need at least
  `sandbox="allow-scripts allow-same-origin allow-downloads allow-popups"`. Without
  `allow-same-origin` there's no storage. Without `allow-downloads`, Save and Export (browser
  downloads) are blocked.
- Don't send `X-Frame-Options: DENY` or a `frame-ancestors` CSP that excludes the embedding page.

## Same-document host mode (no iframe)

A host application can also run FreakReader from its own document: it loads the wasm-bindgen module
itself and gives FreakReader one of its own canvases, so there is no iframe and no `?host=parent`.
It opts in with `data-host="page"` on that canvas — the exact value `page` — and the canvas
keeps the id the app looks up (`id="freakreader"`).

The page and the app then talk with DOM `CustomEvent`s on the canvas instead of `postMessage`.
The app dispatches the same messages it would post to a parent — `freakreader:ready`,
`freakreader:save`, `freakreader:dirty`, `freakreader:failed` — with the message fields (without the
`type`) as the event's `detail`, and it opens a file when the page dispatches a `freakreader:open`
event with `detail: { name, bytes }`. Events do not bubble, so listen on the canvas itself.

Add the listeners before `init`: the app announces itself with `freakreader:ready` while `init` is
still running, and a file sent in reply would otherwise be missed.

```js
import init from "./freakreader-web-<hash>.js"; // the wasm-bindgen glue shipped with the app

const canvas = document.getElementById("freakreader");
canvas.dataset.host = "page";             // or <canvas id="freakreader" data-host="page">

canvas.addEventListener("freakreader:ready", () => {
  // The app is listening; hand it a document now, if you have one.
  canvas.dispatchEvent(new CustomEvent("freakreader:open", {
    detail: { name: "handout.pdf", bytes: pdfBytes },   // ArrayBuffer or Uint8Array
  }));
});
canvas.addEventListener("freakreader:save", (event) => {
  const { name, saveAs, bytes } = event.detail;         // bytes is an ArrayBuffer
  // Store the file under `name`; `saveAs` is true for Save As. Report your own errors.
});
canvas.addEventListener("freakreader:dirty", (event) => {
  unsaved = event.detail.dirty;                         // warn before leaving, as you like
});
canvas.addEventListener("freakreader:failed", (event) => {
  showError(event.detail.error);                        // the app couldn't start
});

await init({ module_or_path: "./freakreader-web-<hash>_bg.wasm" });
```

- Saves are not downloads in this mode: the `bytes` in `freakreader:save` hold the saved PDF, and
  the host decides where the file goes.
- `?author=<name>` still signs the user's comments, as with `?host=parent`.
- An unframed page that uses `?host=parent` keeps the normal app with downloads.
  `data-host="page"` turns this mode on only when `?host=parent` is absent: if `?host=parent` is
  present it takes precedence, so a same-origin framed page uses the parent bridge, while an
  unframed or cross-origin page gets no bridge and keeps normal downloads.

The messages and both transports are the shared contract of [`craft-web-host`](https://github.com/storytold/craft-libs/tree/main/crates/web-host) (storytold/craft-libs#420), the same for every Craft app: its README lists every message, including `saved`, with the compatibility notes. In `freakreader:ready`, `version` is the contract's (`"1"`) and `appVersion` is this app's release. FreakReader reads bytes, so a host sends `bytes`, not a `File`.

### Trust and limits

- **Who is trusted.** In page host mode the page and FreakReader share one document, so any script on the page can drive the app: open files in it and receive what it saves. Use this mode only for a page you control. The iframe mode (`?host=parent`) answers only the parent window, on the page's own origin.
- **Files from the host are untrusted input.** An opened file goes through the same reading as one picked with File ▸ Open or dropped on the window, with the same format limits; before it is copied into the app's memory, its size is checked against the host open limit (512 MiB) and a larger file is refused, and a name is cut to 255 characters.
- **The event and message names are the interface.** `freakreader:ready`, `freakreader:open`, `freakreader:save`, `freakreader:dirty` and `freakreader:failed`, and the fields they carry (the same as the `?host=parent` messages), stay stable; changing one is a breaking change.

### Driving it from the page (`window.freakreader`)

`?control` on the page's URL puts `window.freakreader` on the page, from [`craft-web-api`](https://github.com/storytold/craft-libs/tree/main/crates/web-api) (storytold/craft-libs#413), the same shape in every Craft app (`index.html?control`, which can be combined with other flags). It is opt-in because the control channel keeps the accessibility tree of every frame. The browser already exposes FreakReader's canvas (`id="freakreader"`) as `window.freakreader`, so the functions are added to that element. `freakreader.request(method, params)` calls any method of the UI control channel the desktop app serves with `--control` (`ui.state`, `ui.inspect`, `ui.click`, `ui.key`, `ui.set`…; `ui.open` needs a file system, so on the web it answers with an error and a file is dropped on the page instead), and `execute(command, params)` (`ui.command`: a registry command id), `commands()` (`ui.commands`), `docInspect(params)` (`ui.state`), `uiInspect(params)` (`ui.inspect`) and `screenshot(params)` are shortcuts for the common ones. Each returns a Promise that resolves with the method's result and rejects with an `Error`; a call the app does not answer within 30 seconds rejects, and the app may still reach it later and run it (or reject it), as it does for a desktop client that timed out, so a timed-out call is not guaranteed to have been skipped. The API is installed after `freakreader:ready` is posted, and `window.freakreader` is the canvas element before that, so wait for a function rather than for the name: `await new Promise(r => { const t = setInterval(() => typeof freakreader.request === "function" && (clearInterval(t), r()), 50); })`.

```js
const state = await freakreader.docInspect();               // open documents, page, zoom, panels, dialog
await freakreader.request("ui.set", { key: "show_page_edge_shadows", value: "false" });
const { data } = await freakreader.screenshot();           // the window as PNG (base64)
```

Opening a PDF, handing a saved or exported file to the page, the file name and the unsaved flag stay with the host messages above.

## Renderer selection and fallback flags

FreakReader renders with wgpu. It uses **WebGPU** when the browser has it and falls back to
**WebGL2** on its own. URL query flags override this, and they work on the iframe `src` too:

| Flag | Effect |
|---|---|
| *(none)* | WebGPU if available, otherwise WebGL2 |
| `?webgl` | Force the WebGL2 backend (useful when a WebGPU driver misbehaves) |
| `?cpu` | Force the CPU canvas path (slowest, most compatible) |

For example: `<iframe src="https://example.com/freakreader/?webgl" ...>`.

A browser with neither WebGPU nor WebGL2 gets a message in place of the app.

The build uses WebAssembly SIMD (`.cargo/config.toml`), which reads a scanned page about 2.4
times faster. Every current browser has it (Chrome and Edge 91, Firefox 89, Safari 16.4 and
later). Older browsers can't load the app.
