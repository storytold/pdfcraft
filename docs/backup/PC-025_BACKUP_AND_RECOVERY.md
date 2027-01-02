# PC-025: PdfCraft Backup & Recovery — Architecture & Security

**Status:** Web companion implemented; Android Kotlin policy mirror provided (`feature/backup/BackupRecoveryPolicy.kt`, Gradle/device execution `NOT RUNNABLE` in this container).  
**Cloud Independence:** Zero PdfCraft-operated servers, zero telemetry, zero silent uploads, zero automatic downloads.

---

## 1. Goals & Guarantees

1. **User-selected destination:** Users choose where backups are written — SAF directory (`OPEN_DOCUMENT_TREE` on Android 12+; `showDirectoryPicker` / `.pcbak` download / local vault fallback on Web).
2. **Granular scopes:**
   - Documents (PDF, Office, PC-018 formats)
   - Document metadata (library fields, annotations, collections, tags, history events, search index metadata)
   - User settings (`AppPreferences`, excluding ephemeral session tokens)
   - Model metadata (user-selected PC-022 registry entries only; default **off**)
   - Optional model files (`.gguf`/`.rten`/`.traineddata`/`.pcocr` weights; **strictly off unless explicitly requested**)
3. **Strong authenticated encryption:** Default-on **PBKDF2-SHA256 (200,000 iterations, 16-byte CSPRNG salt)** + **AES-256-GCM (12-byte CSPRNG IV)**. Metadata (`schemaVersion`, `backupId`, `versionNumber`, `iterations`, `createdAt`, `encrypted`) is bound into GCM AAD and cross-checked with `aadSha256Hex`. Passwords are never stored or logged.
4. **Defense-in-depth integrity checks:**
   - Outer envelope SHA-256 (`archiveSha256`, constant-time verification)
   - ZIP CRC-32 validation + bounded entry/size/compression-ratio inflation (`src/docx/opcZip.ts`)
   - Per-entry `checksums.json` SHA-256 map **plus** manifest-bound SHA-256 hashes for `metadata/docs.json`, `metadata/history.json`, `metadata/search-index.json`, `settings/preferences.json`, `models/metadata.json`, and per-document annotations (survives missing or tampered `checksums.json`)
   - Prototype-pollution key stripping (`__proto__`/`constructor`/`prototype`) on parsed backup JSON and `models/` prefix + traversal validation on restored model storage keys
5. **Non-destructive restore:** Conflicts default strictly to **`keep-both`** (collision-safe ID + `(restored YYYY-MM-DD)` filename) or **`skip`**. Replacing an existing document, setting, or model file requires explicit per-item choice **and** a separate confirmation checkbox (`explicitOverwriteConfirmed === true`).
6. **Interrupted-operation recovery:** Write-ahead journal (`BackupJournalEntry`) records every phase and completed item checkpoint. On cancellation or crash, untouched library data remains intact and interrupted jobs appear in the Recovery banner for retry/resume or dismissal. Evicted archive versions are purged from IndexedDB when `maxVersionsRetained` is exceeded.

---

## 2. `.pcbak` Container Format (`pdfcraft-backup-v1`)

```
PDFCRAFT_BAK_V1\n
{
  "format": "pdfcraft-backup-v1",
  "schemaVersion": 1,
  "backupId": "<uuid>",
  "versionNumber": 1,
  "parentBackupId": "<optional previous backupId>",
  "createdAt": "2027-01-02T08:15:00.000Z",
  "encrypted": true,
  "cipher": "AES-256-GCM",
  "kdf": "PBKDF2-SHA256",
  "iterations": 200000,
  "saltBase64": "...",
  "ivBase64": "...",
  "aadSha256Hex": "...",
  "archiveSha256Hex": "...",
  "payloadBase64": "<ciphertext or raw zip when unencrypted>"
}
```

### Archive Layout Inside ZIP
```
manifest.json
checksums.json
documents/<docId>/<safeFilename>
metadata/docs.json
metadata/annotations/<docId>.json
metadata/history.json
metadata/search-index.json
settings/preferences.json
models/metadata.json                 (opt-in)
models/files/<modelId><ext>          (explicit opt-in only)
```

---

## 3. Threat Model & Mitigations

| Threat | Mitigation |
| :--- | :--- |
| Unauthorized reading of backup on shared drive / USB | Default-on AES-256-GCM + PBKDF2-SHA256 (200k iterations, random salt/IV); password never saved. |
| Tampered envelope metadata (e.g., downgrade iterations or swap ID) | GCM AAD + `aadSha256Hex` verification; KDF iteration count strictly bounded to `10,000..600,000`. |
| Single-bit corruption / truncated backup | Outer `archiveSha256Hex` (constant-time), AES-GCM authentication tag, ZIP CRC-32, and per-entry `checksums.json`. |
| Archive ZIP-bomb or path traversal (`../`, `C:\`, NUL) | Reuses hardened `readOpcZip()` streaming inflation budgets & `validateBackupEntryPath()`. |
| Accidental leakage of private signing keys / executables | Hard blocklist excludes `.p12`, `.pfx`, `.pem`, `.key`, `.jks`, `.keystore`, `.pcvault`, `.exe`, `.dll`, `.so`, `.sh`, `.bat`, `.apk`. |
| Silent data loss during restore | Default conflict action is `keep-both`; `replace` rejected unless `explicitOverwriteConfirmed === true`. |
| Revoked SAF folder permissions (Android 12+ / Web) | Explicit `permissionState` checks (`granted`, `revoked`, `needs_regrant`, `unavailable`) before writing; actionable UI guidance. |
| Cloud / telemetry exfiltration | Zero network calls (`fetchCalls === 0`); backups stay strictly in user-chosen local destinations. |

---

## 4. Android 12+ (API 31+) Integration Notes

- Use `ACTION_OPEN_DOCUMENT_TREE` + `contentResolver.takePersistableUriPermission(uri, FLAG_GRANT_READ_URI_PERMISSION or FLAG_GRANT_WRITE_URI_PERMISSION)`.
- Always verify `persistedUriPermissions` before starting backup; transition state to `needs_regrant` if revoked instead of crashing or silently falling back to another path.
- Use `android:allowBackup="false"` / `dataExtractionRules` so backups created by users are never swept into unencrypted OS cloud backups.
- Stream large multi-GB AI model files directly via `ContentResolver.openOutputStream()` in Android native code (the Web companion caps IndexedDB vault blobs safely at 256 MB).
- Native keystore-wrapped backup encryption options and `WorkManager` recovery jobs follow `apps/pdfcraft-android/android/feature/backup/BackupRecoveryPolicy.kt`.
