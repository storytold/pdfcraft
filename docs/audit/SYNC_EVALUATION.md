# PdfCraft Android — Storage & User-Managed Sync Evaluation

**Task:** PC-001  
**Baseline Audited:** `android-port` @ `8cd630a77f63afe150b1f53cf07d1d942758f4c6`

---

## 1. Current Storage & Sync State (Verified Against Code)

**PdfCraft Android currently has zero networking, cloud SDK, or sync code.**

- **`INTERNET` permission:** **Absent** from `AndroidManifest.xml` (app is strictly offline).
- **Backup:** `android:allowBackup="false"` (`AndroidManifest.xml:21`) — disables Google Auto Backup and ADB backup.
- **Storage model:**
  - External user documents: accessed via **Android SAF** (`OPEN_DOCUMENT`, `OPEN_DOCUMENT_TREE`, `CREATE_DOCUMENT`) and **MediaStore Downloads** (`DocumentFiles.kt`). No `READ_EXTERNAL_STORAGE` / `MANAGE_EXTERNAL_STORAGE` permissions requested.
  - Working copies: `filesDir/Documents/<sha256_prefix_12>/<safeName>` (`DocumentFiles.kt:25,40-41`) — copied in atomically via `.<name>.part` + rename (`lines 42-50`).
  - Minor path defense bug: `DocumentFiles.kt:37` uses `f.canonicalPath.startsWith(context.filesDir.canonicalPath)` without appending `File.separator`.
  - App-created files: `filesDir/Created/` (`DocumentFiles.kt:31`).
  - Metadata: `RecentFiles.kt` and `UserBookmarks.kt` persist JSON atomically (`.tmp` + rename, `synchronized(lock)`).
  - Digital IDs: `filesDir/digital-ids/` + `ids.json` (`DigitalIds.kt`) — no password storage, no Keystore wrapping, no canonical path check on `ids.json` filename (`line 60`).
  - Ephemeral caches: `cacheDir/thumbs/`, `cacheDir/share/`, `cacheDir/camera/`, `cacheDir/attachments/`, `cacheDir/out-*` (print temp leak defect in `AppViewModel.kt:590`).
  - **No `WorkManager`, no WebDAV/HTTP client, no conflict resolution, no cross-device sync.**

---

## 2. User-Managed Sync Provider Options

To align with PdfCraft's privacy-first, open-source, F-Droid & Play Store principles (no vendor lock-in, no central PdfCraft cloud server), evaluate user-managed providers:

| Strategy | User Effort | Network Perm Required? | License / Library Options | E2EE Support | F-Droid Compatibility | Verdict |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **1. External Folder Sync via SAF (`OPEN_DOCUMENT_TREE`)** *(Syncthing, Nextcloud app, FolderSync, Proton/Cryptomator local provider)* | Very Low–Medium (uses user's existing sync app) | **NO** (stays 100% offline!) | Native Android SAF (`DocumentsContract`) — zero new deps | Handled by user's provider (e.g., Cryptomator) | **Excellent** (zero network perms, zero tracking, works today with improvements) | **Tier 1 Default — Ship First** |
| **2. Built-in WebDAV Client** *(Nextcloud, ownCloud, Koofr, Fastmail, Apache/Caddy, self-hosted NAS)* | Medium (server URL + app password) | **Yes** (`INTERNET`, optional flavor/toggle) | **`dav4jvm`** (MPL-2.0, Kotlin/OkHttp) or Rust `reqwest` + `quick-xml` (MIT/Apache-2.0) | Optional client-side E2EE envelope (`age`/XChaCha20-Poly1305) | **Excellent** (open standard RFC 4918, zero proprietary SDKs) | **Tier 2 Recommended Native Provider** |
| **3. S3-Compatible / Object Storage** *(MinIO, Backblaze B2, R2, Wasabi)* | High (access keys/bucket) | Yes | Pure Rust / HTTP SigV4 | Client-side E2EE required | **Good** (if pure HTTP/SigV4, no AWS proprietary SDK bloat) | Optional future plugin/provider |
| **4. Proprietary Clouds (Google Drive, Dropbox, OneDrive)** | Low for mainstream users | Yes + OAuth keys | Vendor SDKs (often Google Play Services dependent or non-free) | Requires app-level E2EE | **Poor / Disqualified for F-Droid** (proprietary SDKs/Play Services/API key registration) | **Do NOT put in core F-Droid build**; users can already mount via Android SAF DocumentsProviders where offered |
| **5. Self-Hosted PdfCraft Sync Server** | Very High | Yes | Custom | Built-in | High | **Out of scope** (maintenance/hosting burden violates lightweight local-first focus) |

---

## 3. Recommended Sync Architecture (Provider-Agnostic, Local-First)

### Core Principles
1. **Zero-permission core:** Keep the base F-Droid/core experience fully functional with **no `INTERNET` permission** via SAF external folder sync (Syncthing / Nextcloud Android / FolderSync).
2. **Optional / explicit WebDAV module** (decoupled behind a `SyncProvider` interface and Gradle flavor or opt-in module) so users who want built-in Nextcloud/NAS sync never need third-party apps.
3. **Never sync secrets by default:** Digital IDs (`.p12`/`.pfx`), passwords, and decrypted temp files (`out-*`) are **explicitly excluded** from sync and backup rules.
4. **Conflict safety over silent overwrites:** Always preserve both versions on conflict (`document (conflict YYYY-MM-DD HH-mm device).pdf`) and surface a clear merge/choose prompt.

### Sync Data Separation
| Data Category | Sync Strategy | Format |
| :--- | :--- | :--- |
| **Documents (`.pdf`, Office)** | Content-addressed hash (`SHA-256`) + remote ETag/mtime comparison; never overwrite if remote changed since last pull | Raw file (or optional client-side encrypted blob) |
| **User Bookmarks & Reading Positions** | Per-document sidecar JSON (or workspace metadata bundle) keyed by **document content hash** (not Android `content://` URI, which differs across devices!) | Small JSON with per-entry timestamps (LWW) |
| **Tool Preferences / Themes** | Optional settings export/import JSON (SAF or sync root) | Versioned JSON |
| **Digital IDs & Credentials** | **NEVER synced** unless user triggers explicit encrypted manual export | — |
| **AI Models & Thumbnails** | **NEVER synced** (device-local cache / large static blobs) | — |

---

## 4. Technical Design Requirements for `SyncEngine`

- **Change detection:** Track `(docSha256, remoteEtag, remoteLastModified, localLastModified, lastSyncedAt)` per synced file inside app-private storage (not `SharedPreferences` — use versioned JSON or Room/SQLite).
- **Atomic writes:** Always download to `.part`, verify expected size/checksum (and PDF magic header for `.pdf`), then atomic rename. Before pushing, verify remote ETag still matches (`If-Match` HTTP header on WebDAV) to prevent lost edits.
- **Background scheduling:** `WorkManager` with explicit user constraints (`NetworkType.UNMETERED` option, battery-not-low, manual "Sync now").
- **SAF robustness:** Call `takePersistableUriPermission` cleanly for selected sync folders, handle revoked permissions gracefully without losing local working copies, and resolve `DocumentsContract` child lookup safely (avoid slow `DocumentFile.fromTreeUri` linear scans on large folders — query `ContentResolver` projections directly).
- **TLS & Credential Security:** Store WebDAV app passwords encrypted via **Android Keystore** (`AES-GCM` wrapping); enforce HTTPS-only by default (explicit opt-in warning for LAN `http://` NAS).

---

## 5. Implementation Risks & Trade-Offs

- **Play vs F-Droid Permission Split:** Adding `INTERNET` solely for WebDAV changes the app's privacy badge on F-Droid ("no internet access" is a major user trust feature). Consider either documenting clearly that network calls only run when the user configures a WebDAV server, OR offering a separate `offline` / `fdroid` vs `full` flavor.
- **`dav4jvm` MPL-2.0 License:** Same weak-copyleft governance as `uniffi` — document in `deny.toml`/licenses, or write a minimal pure-Rust WebDAV client (`PROPFIND`, `GET`, `PUT`, `DELETE`, `MKCOL`, `If-Match`) using permissive MIT/Apache-2.0 crates.
- **URI-to-Document Identity:** `RecentFiles` and `UserBookmarks` currently key items by URI string — **cross-device sync requires refactoring identity to document `SHA-256` content hash** (plus optional filename fallback).
- **Offline Edits + Mobile Kill:** Ensure dirty annotations/forms are flushed atomically to working copy *before* enqueueing a `WorkManager` upload.
