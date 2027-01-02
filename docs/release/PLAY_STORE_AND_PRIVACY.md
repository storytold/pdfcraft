# Google Play Store Listing, Permissions & Privacy / Data Safety Draft

> **Draft for review before submission.** Do not publish or submit without explicit owner approval and a verified public Privacy Policy URL.

---

## 1. Store Listing Copy

- **App Name (max 30 chars):** `PdfCraft`
- **Short Description (max 80 chars):** `Offline-first PDF reader, editor, scanner, Office converter, and local AI toolkit.`
- **Category:** Productivity
- **Content Rating Target:** Everyone
- **Pricing / Ads / IAP:** Free, no ads, no mandatory account, no mandatory cloud subscription.
- **Full Description (summary):**
  PdfCraft is a private, offline-first document suite built for reading, editing, annotating, signing, scanning, converting, and organizing your files directly on your device.
  - **PDF Reader & Editor:** Fast viewing, two-page spread, dark reading mode, bookmarks, page organize/merge/split/crop, watermarks, page numbers, metadata cleanup, and verified irreversible redaction.
  - **Forms & Signatures:** Fill standard AcroForms, draw signatures, manage local Digital IDs, and verify PAdES-B-B/PKCS#7 signatures with tamper detection.
  - **Office & Document Formats:** Native DOCX, XLSX (with 41 formulas), and PPTX editing plus support for CSV, TSV, Markdown, HTML, RTF, ODT/ODS/ODP, EPUB, XML, and JSON.
  - **Scanner & Offline OCR:** Capture documents with edge detection, perspective correction, shadow removal, and on-device OCR.
  - **Optional On-Device AI:** Import local `.gguf` models manually (or opt in to downloading compatible open-source models) for private summaries, Q&A, study notes, and redaction suggestions — zero cloud AI.
  - **User-Managed Sync & Encrypted Backups:** Local-only by default. Optionally connect your own WebDAV/Nextcloud folder or create encrypted `.pcbak` local backups.

---

## 2. Permissions Review & Justification

| Permission | `foss` (F-Droid) | `play` / `full` | Justification |
| :--- | :--- | :--- | :--- |
| `android.permission.CAMERA` | Optional (runtime) | Optional (runtime) | Only requested when the user opens Document Scanner. |
| `android.permission.FOREGROUND_SERVICE` / `FOREGROUND_SERVICE_MEDIA_PLAYBACK` | Optional | Optional | Read-aloud TTS playback controls while backgrounded. |
| `android.permission.POST_NOTIFICATIONS` *(Android 13+, `SEC-03`)* | Pending addition | Pending addition | Needed to display foreground Read-Aloud playback notification cleanly. |
| `android.permission.INTERNET` | **OMITTED** | Optional (user-controlled) | Off by default in app settings. Used **only** if user explicitly enables AI Model Hub downloads or connects their own WebDAV/Nextcloud/OAuth sync provider. |
| `MANAGE_EXTERNAL_STORAGE` / broad media permissions | **NOT USED** | **NOT USED** | Replaced strictly by Android Storage Access Framework (`OpenDocument` / `OpenDocumentTree`). |

---

## 3. Google Play Data Safety Declaration Draft

- **Does the app collect or share any user data with the developer or third parties?** **No.** PdfCraft operates no developer-operated cloud servers, analytics, telemetry, crash-reporting SDKs, or ad networks.
- **Data processed locally on device (never sent to developer):**
  - User-selected documents (PDF, Office, scans) and metadata/annotations/search index stored strictly inside app-private storage or user-selected SAF folders.
  - Optional Digital IDs / signing keys protected in Android Keystore (StrongBox/TEE where supported).
  - Optional user-imported AI `.gguf` model weights stored in `noBackupFilesDir/ai_models/`.
- **Optional user-initiated network transfers:**
  - If the user enables **AI Model Hub**, the app downloads public `.gguf` model files over HTTPS port `443` directly from user-approved hosts (`huggingface.co`, `cdn-lfs.huggingface.co`, `github.com`, `objects.githubusercontent.com`). Zero document content is sent.
  - If the user configures **User-Managed Sync**, documents are synced strictly between the user's device and the user's own storage provider (e.g., WebDAV/Nextcloud/Drive/Dropbox/OneDrive). AI models, OCR packs, keys, and `.pcvault` files are unconditionally blocked.
- **Data Encryption:**
  - Optional `.pcvault` PDF protection and `.pcbak` backups use `PBKDF2-SHA256` (`200,000` iterations) + `AES-256-GCM`.
  - Network transfers enforce HTTPS (`TLS`) with redirects blocked (LAN HTTP only if user explicitly opts in for trusted home WebDAV).
- **Data Deletion:** Users can delete any document, model, backup, Digital ID, or clear app storage at any time directly inside the app or Android Settings.

---

## 4. Store Graphics Checklist

- [x] `512×512` PNG app icon (`public/pdfcraft-icon-512.png`, `144,523 B` verified)
- [ ] Play Store `1024×500` feature graphic (PNG/JPEG, no alpha)
- [ ] Adaptive foreground/background/monochrome Android icon resources (`mipmap-anydpi-v26`)
- [ ] Phone screenshots (`2–8`, `16:9` or `9:16`): Library, Reader (dark mode), Editor/Redaction, Scanner, Office Workspace, Offline AI / Privacy controls
- [ ] Tablet screenshots (`7-inch` and `10-inch`) verifying two-pane / adaptive layout
- [ ] Verified public Privacy Policy URL hosted in repository/site
