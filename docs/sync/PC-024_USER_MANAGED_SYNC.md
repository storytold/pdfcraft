# PC-024: User-Managed Document Synchronization Architecture & Security

**Status:** Implemented & verified on Web companion (`src/sync/`, `src/components/SyncManagerModal.tsx`). Android Kotlin policy mirror written (`apps/pdfcraft-android/android/feature/sync/`); Gradle compilation, WorkManager background scheduling, and Android Keystore encrypted credential storage remain `NOT RUNNABLE` in this container.

---

## 1. Guiding Principles

- **No mandatory PdfCraft cloud service:** PdfCraft ships zero backend servers, zero mandatory accounts, and zero telemetry.
- **Complete local-only operation:** Sync defaults strictly to **`disabled` (`local-only`)**. Users can run PdfCraft indefinitely with zero network access or storage providers configured.
- **User-selected folders & explicit authorization:** No document leaves the device until the user configures a provider, selects a sync folder, and explicitly authorizes upload.
- **Zero AI-model or secret uploads:** AI weights (`.gguf`, `.ggml`, `.onnx`, `.rten`, `.safetensors`, `.traineddata`, `.pcocr`) and sensitive key material (`.p12`, `.pfx`, `.pem`, `.key`, `.pcvault`) are **unconditionally blocked** from sync.
- **Zero silent overwrites:** Any divergence where both local and remote changed relative to `baseHash` becomes an explicit `conflict` requiring user choice (`Keep local`, `Keep remote`, or `Keep both`).
- **Local AI remains 100% local:** Synchronization transfers documents only; inference, embeddings, OCR, and RAG never leave the device.

---

## 2. Storage Provider Evaluation Matrix

| Provider | Protocol / API | Auth Flow | Android 12+ Compatibility | Web Compatibility | License / F-Droid Fit | Maintenance & Trade-offs | Recommendation |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Local Folder (SAF / File System Access)** | Android SAF `DocumentTree` / Web `showDirectoryPicker` | OS-granted directory permission (no network tokens) | Excellent (`ACTION_OPEN_DOCUMENT_TREE`, persists via `takePersistableUriPermission`) | Desktop Chromium (`showDirectoryPicker`); fallback vault store | Pure OS API (**100% F-Droid compatible, zero `INTERNET` permission**) | Pairs cleanly with **Syncthing**, **Nextcloud Android**, **FolderSync**, or USB backup | **Primary offline-first baseline (Implemented)** |
| **WebDAV / Nextcloud / ownCloud** | RFC 4918 (`PROPFIND`, `GET`, `PUT`, `MKCOL`, `If-Match`, `DELETE`) | HTTPS Basic App-Password, Bearer token, or Nextcloud Login Flow v2 | Excellent (`OkHttp` + `AndroidKeystore` token storage) | Good when server sends CORS headers; blocked otherwise | Open standard, zero proprietary SDK (**100% F-Droid compatible**) | Mature self-hosted servers; requires strict XXE blocking on `PROPFIND` XML & HTTPS enforcement | **Primary self-hosted network provider (Implemented)** |
| **Google Drive** | REST v3 (`drive.file` app-scoped) | OAuth 2.0 Authorization Code + **PKCE (S256)** | Good (Custom Tabs + App Links; needs Play/cloud project OAuth client ID) | Good with user/build-supplied public client ID | Proprietary service; open REST protocol (Google-optional) | Requires user-supplied Client ID (no PdfCraft backend); `drive.file` minimizes access scope | **Adapter contract + PKCE builder (Opt-in, no bundled secret)** |
| **Dropbox** | HTTP API v2 | OAuth 2.0 Authorization Code + **PKCE (S256)** | Good (Custom Tabs + PKCE) | Good with CORS + public client ID | Proprietary service; open REST protocol | Requires user-supplied App Key; short-lived tokens + refresh flow | **Adapter contract + PKCE builder (Opt-in, no bundled secret)** |
| **OneDrive** | Microsoft Graph v1.0 (`Files.ReadWrite.AppFolder`) | OAuth 2.0 Authorization Code + **PKCE (S256)** | Good (Custom Tabs + PKCE) | Good with CORS + public client ID | Proprietary service; open REST protocol | Requires user-supplied Azure App Client ID; AppFolder isolates files | **Adapter contract + PKCE builder (Opt-in, no bundled secret)** |
| **S3-Compatible (MinIO / R2 / B2)** | AWS SigV4 REST | Access Key + Secret Key in Keystore | Good (SigV4 signing library needed) | High CORS friction | Open protocol; extra crypto surface | Deferred to avoid key-handling complexity until requested | **Deferred** |

---

## 3. Sync State Machine, Conflict Semantics & Crash Recovery

1. **Three-way comparison (`planSyncOperations`):** Uses `(localSha256, remoteSha256, baseSha256)`:
   - `local === remote` → `noop`
   - Remote missing, local present → `upload`
   - Local missing, remote present → `download`
   - `local !== base && remote === base` → `upload`
   - `remote !== base && local === base` → `download`
   - `local !== base && remote !== base && local !== remote` → **`conflict`** (never overwrites!)
   - No `base` hash and `local !== remote` → **`conflict`** (safe conservative rule!)
2. **Write-ahead journal (`SyncJournalEntry`):** Before every `upload`/`download`, the engine writes a `pending` journal entry containing `(opId, docKey, direction, targetPath, expectedHash, startedAt)`. On restart after a crash/network drop, unfinished entries surface in a **Resume Interrupted Sync** recovery banner so transfers are cleanly retried or cleared without corrupting documents.
3. **Integrity verification:**
   - Every downloaded payload is hashed via **SHA-256** and compared in constant time against expected metadata before replacing local bytes.
   - Uploads send `If-Match: "<etag>"` on WebDAV to detect concurrent remote edits (`412 Precondition Failed` escalates to a safe `conflict` instead of overwriting!).
   - Before replacing local bytes on download or `keep-remote`, PdfCraft saves a capped snapshot (`MAX_VERSIONS_PER_FILE = 10`) in version history.
4. **Conflict resolution options:**
   - `keep-local` — explicitly uploads local bytes to remote (recording previous remote hash).
   - `keep-remote` — saves local version snapshot first, then downloads remote bytes after SHA-256 verification.
   - `keep-both` — downloads remote bytes under a collision-safe sibling filename (`report (conflict 2027-01-02).pdf`) so **neither** edit is lost.

---

## 4. Security Threat Model & Mitigations

| Threat | Mitigation |
| :--- | :--- |
| **Silent upload of documents or AI weights** | `enabled` defaults to `false`; uploads require `explicitAuthorization === true`; `isForbiddenForSync()` hard-blocks `.gguf`, `.onnx`, `.rten`, `.traineddata`, `.pcocr`, `.p12`, `.pfx`, `.pem`, `.key`, `.pcvault`, `*.tmp`. |
| **Cleartext HTTP / credential sniffing** | `validateRemoteEndpointUrl()` enforces `https://` for remote WebDAV/Nextcloud servers (plain `http://` blocked unless user explicitly enables `allowSelfHostedLan` for local/LAN testing). |
| **SSRF against cloud metadata / internal services** | Blocks `169.254.169.254`, `metadata.google.internal`, `file://`, `javascript:`, `data:`, embedded `user:pass@` URLs, and loopback/private IPs by default. |
| **Path traversal (`../`) from malicious server listing** | `sanitizeSyncRelativePath()` rejects `..`, backslashes, null bytes, control chars, leading slashes, and reserved OS filenames before touching local storage or remote paths. |
| **XXE / billion-laughs in WebDAV `PROPFIND` XML** | Rejects `<!DOCTYPE`, `<!ENTITY`, `SYSTEM`, and `PUBLIC` declarations before parsing XML responses; bounds response size and node count. |
| **Token / password leakage in logs or UI** | `redactAuthHeader()` strips credentials from activity logs, errors, and exports. Android stores credentials exclusively in `AndroidKeystore`-backed EncryptedSharedPreferences / Vault (never plain prefs or auto-backup). |
| **Corrupt / truncated download overwriting good file** | SHA-256 integrity verification runs on downloaded bytes **before** local storage commit; failures keep the existing local file intact and record a retryable error. |
| **Concurrent multi-device overwrite race** | WebDAV `PUT` sends `If-Match`; HTTP `412` converts automatically to a user-visible conflict. |

---

## 5. Android Integration Notes (API 31+ / Android 12+)

- Kotlin policy mirror lives in `apps/pdfcraft-android/android/feature/sync/SyncEnginePolicy.kt` (pure Kotlin stdlib, zero API 33+ calls).
- Production Android wiring uses:
  - **SAF (`OpenDocumentTree`)** for `local-folder` (works offline with Syncthing / Nextcloud Android with zero `INTERNET` permission in `foss` builds).
  - **WorkManager (`PeriodicWorkRequestBuilder`)** with `NetworkType.UNMETERED` when `wifiOnly = true` and `ExistingPeriodicWorkPolicy.UPDATE` for optional scheduled sync.
  - **Custom Tabs + PKCE (`S256`)** for opt-in Google Drive / Dropbox / OneDrive providers without bundling private client secrets.
