/**
 * PC-025: Hardened Backup Archive Codec, Encryption, Verification & Selective Restore Engine.
 *
 * Zero external dependencies — reuses:
 * - `src/docx/opcZip.ts` (CRC-32, streaming ZIP-bomb guard, path traversal guard, base64)
 * - `src/sync/syncSecurity.ts` (SHA-256, constant-time hex comparison)
 * - Web Crypto API (`PBKDF2-SHA256` 200k iterations + `AES-256-GCM`)
 */

import {
  base64ToBytes,
  bytesToBase64,
  decodeUtf8,
  encodeUtf8,
  readOpcZip,
  writeOpcZip,
} from '../docx/opcZip.ts';
import { computeSha256Hex, constantTimeHexEqual } from '../sync/syncSecurity.ts';
import {
  BACKUP_FORMAT_ID,
  BACKUP_MAGIC,
  BACKUP_SCHEMA_VERSION,
  DEFAULT_PBKDF2_ITERATIONS,
  MIN_BACKUP_PASSWORD_LENGTH,
  type BackupDestinationRecord,
  type BackupDocumentEntry,
  type BackupEnvelopeHeader,
  type BackupInspectionResult,
  type BackupJournalEntry,
  type BackupManifest,
  type BackupModelEntry,
  type BackupVersionRecord,
  type CreateBackupParams,
  type CreateBackupResult,
  type ExecuteRestoreResult,
  type RestoreConflictAction,
  type RestorePreviewItem,
  type RestorePreviewReport,
  type SelectiveRestorePlanItem,
} from './backupTypes.ts';
import type { AIInstalledModelRecord } from '../ai/aiModelTypes.ts';
import type { AppPreferences, DocAnnotations, DocHistoryEvent, StoredDocMeta } from '../types.ts';
import type { LocalSearchIndex } from '../library/localLibrary.ts';

export const BACKUP_LIMITS = {
  maxEntries: 1000,
  maxEntryBytes: 128 * 1024 * 1024, // 128 MiB per entry
  maxTotalBytes: 512 * 1024 * 1024, // 512 MiB total uncompressed
  maxCompressionRatio: 150,
  minIterations: 10_000,
  maxIterations: 600_000,
} as const;

const BLOCKED_SECRET_OR_EXEC_EXTENSIONS = new Set([
  '.p12',
  '.pfx',
  '.pem',
  '.key',
  '.jks',
  '.keystore',
  '.pcvault',
  '.exe',
  '.dll',
  '.so',
  '.dylib',
  '.apk',
  '.dex',
  '.sh',
  '.bat',
  '.ps1',
  '.cmd',
  '.js',
  '.mjs',
]);

const ALLOWED_MODEL_FILE_EXTENSIONS = new Set([
  '.gguf',
  '.ggml',
  '.rten',
  '.traineddata',
  '.pcocr',
  '.onnx',
  '.bin',
]);

function makeUuid(): string {
  if (typeof globalThis.crypto?.randomUUID === 'function') {
    return globalThis.crypto.randomUUID();
  }
  return `bak-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

function getSubtle(): SubtleCrypto {
  const s = globalThis.crypto?.subtle;
  if (!s) {
    throw new Error('Web Crypto API is unavailable in this environment.');
  }
  return s;
}

function getExtLower(name: string): string {
  const base = name.split('/').pop() ?? name;
  const idx = base.lastIndexOf('.');
  return idx >= 0 ? base.slice(idx).toLowerCase() : '';
}

export function isBlockedFromBackup(fileName: string): { blocked: boolean; reason?: string } {
  const ext = getExtLower(fileName);
  if (BLOCKED_SECRET_OR_EXEC_EXTENSIONS.has(ext)) {
    return {
      blocked: true,
      reason: `File "${fileName}" (${ext}) is excluded from backups for security (keys, vaults, or executables).`,
    };
  }
  return { blocked: false };
}

export function isAllowedModelFileExt(fileName: string): boolean {
  return ALLOWED_MODEL_FILE_EXTENSIONS.has(getExtLower(fileName));
}

export function isValidModelStorageKey(storageKey: string): boolean {
  if (!storageKey || typeof storageKey !== 'string') return false;
  if (/[\u0000-\u001f\u007f]/.test(storageKey)) return false;
  if (storageKey.startsWith('/') || storageKey.endsWith('/') || storageKey.includes('\\')) return false;
  if (/^[A-Za-z]:/.test(storageKey)) return false;
  if (!storageKey.startsWith('models/')) return false;
  const segments = storageKey.split('/');
  if (segments.length < 2) return false;
  return segments.every((seg) => seg.length > 0 && seg !== '.' && seg !== '..');
}

const UNSAFE_JSON_KEYS = new Set(['__proto__', 'constructor', 'prototype']);

export function sanitizeJsonObject<T>(value: T): T {
  if (Array.isArray(value)) {
    return value.map((item) => sanitizeJsonObject(item)) as unknown as T;
  }
  if (value && typeof value === 'object') {
    const clean: Record<string, unknown> = Object.create(null);
    for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
      if (UNSAFE_JSON_KEYS.has(k)) continue;
      clean[k] = sanitizeJsonObject(v);
    }
    return { ...clean } as T;
  }
  return value;
}

export function sanitizeBackupSegment(raw: string, fallback: string): string {
  const cleaned = String(raw || '')
    .replace(/[\u0000-\u001f\u007f]/g, '')
    .replace(/[\\/:"*?<>|]/g, '_')
    .replace(/^\.+/, '')
    .trim()
    .slice(0, 120);
  if (!cleaned || cleaned === '.' || cleaned === '..') return fallback;
  return cleaned;
}

export function validateBackupEntryPath(path: string): string {
  if (!path || typeof path !== 'string') {
    throw new Error('Empty backup entry path.');
  }
  if (path.includes('\0') || /[\u0000-\u001f\u007f]/.test(path)) {
    throw new Error(`Unsafe control character in backup entry path "${path}".`);
  }
  if (path.startsWith('/') || path.endsWith('/') || path.includes('\\') || /^[A-Za-z]:/.test(path)) {
    throw new Error(`Unsafe absolute or Windows path in backup entry "${path}".`);
  }
  if (path.split('/').some((seg) => !seg || seg === '.' || seg === '..')) {
    throw new Error(`Path traversal segment rejected in backup entry "${path}".`);
  }
  return path;
}

export function assertDestinationWritable(dest: BackupDestinationRecord): void {
  if (dest.permissionState !== 'granted') {
    throw new Error(
      `Backup destination "${dest.label}" permission is ${dest.permissionState}. Please re-select or grant folder permission before continuing.`
    );
  }
}

export function buildBackupFileName(label: string, versionNumber: number, createdAtIso: string): string {
  const datePart = createdAtIso.slice(0, 10).replace(/[^0-9-]/g, '');
  const slug = sanitizeBackupSegment(label.toLowerCase().replace(/\s+/g, '-'), 'pdfcraft-backup')
    .replace(/[^a-z0-9_-]/g, '')
    .slice(0, 48) || 'pdfcraft-backup';
  return `${slug}-v${versionNumber}-${datePart}.pcbak`;
}

export function buildRestoredSiblingName(originalName: string, timestampMs: number): string {
  const dateStr = new Date(timestampMs).toISOString().slice(0, 10);
  const safe = sanitizeBackupSegment(originalName, 'document.pdf');
  const dot = safe.lastIndexOf('.');
  if (dot > 0) {
    return `${safe.slice(0, dot)} (restored ${dateStr})${safe.slice(dot)}`;
  }
  return `${safe} (restored ${dateStr})`;
}

export function resolveUniqueDocName(
  desiredName: string,
  existingNames: ReadonlySet<string>,
  timestampMs: number
): string {
  if (!existingNames.has(desiredName.toLowerCase())) return desiredName;
  const baseRestored = buildRestoredSiblingName(desiredName, timestampMs);
  if (!existingNames.has(baseRestored.toLowerCase())) return baseRestored;
  const dot = baseRestored.lastIndexOf('.');
  for (let i = 2; i < 1000; i++) {
    const candidate =
      dot > 0
        ? `${baseRestored.slice(0, dot)} ${i}${baseRestored.slice(dot)}`
        : `${baseRestored} ${i}`;
    if (!existingNames.has(candidate.toLowerCase())) return candidate;
  }
  return `${makeUuid().slice(0, 8)}-${baseRestored}`;
}

function buildAadString(parts: {
  schemaVersion: number;
  backupId: string;
  versionNumber: number;
  iterations: number;
  createdAt: string;
  encrypted: boolean;
}): string {
  return [
    BACKUP_FORMAT_ID,
    parts.schemaVersion,
    parts.backupId,
    parts.versionNumber,
    parts.iterations,
    parts.createdAt,
    parts.encrypted ? 'enc' : 'plain',
  ].join('|');
}

function stripSensitivePrefs(prefs: AppPreferences): AppPreferences {
  // Never store ephemeral runtime secrets; preserve user reading/library preferences cleanly
  return {
    theme: prefs.theme,
    author: prefs.author,
    nightModePdf: Boolean(prefs.nightModePdf),
    continuousScroll: Boolean(prefs.continuousScroll),
    showHitCount: Boolean(prefs.showHitCount),
    gridView: Boolean(prefs.gridView),
    recentSearches: Array.isArray(prefs.recentSearches) ? prefs.recentSearches.slice(0, 30) : [],
    savedSignatureDataUrl: prefs.savedSignatureDataUrl ?? null,
    savedInitials: prefs.savedInitials ?? '',
    collections: Array.isArray(prefs.collections) ? [...prefs.collections] : [],
    tags: Array.isArray(prefs.tags) ? [...prefs.tags] : [],
    localFolders: Array.isArray(prefs.localFolders) ? [...prefs.localFolders] : [],
    trashRetentionDays:
      typeof prefs.trashRetentionDays === 'number' && Number.isFinite(prefs.trashRetentionDays)
        ? prefs.trashRetentionDays
        : 30,
    searchPrivacy: { ...prefs.searchPrivacy },
  };
}

function checkAborted(signal?: AbortSignal): void {
  if (signal?.aborted) {
    throw new Error('Operation cancelled by user.');
  }
}

/**
 * Creates a self-contained, integrity-verified `.pcbak` archive (encrypted by default).
 * Never communicates with any network service.
 */
export async function createBackupArchive(params: CreateBackupParams): Promise<CreateBackupResult> {
  assertDestinationWritable(params.destination);

  if (params.encrypted) {
    if (!params.password || params.password.length < MIN_BACKUP_PASSWORD_LENGTH) {
      throw new Error(`Backup password must be at least ${MIN_BACKUP_PASSWORD_LENGTH} characters.`);
    }
  }

  const backupId = makeUuid();
  const createdAt = new Date().toISOString();
  const versionNumber = params.previousVersion ? params.previousVersion.versionNumber + 1 : 1;
  const label = sanitizeBackupSegment(params.label || 'Library Backup', 'Library Backup');
  const iterations = params.encrypted
    ? Math.max(BACKUP_LIMITS.minIterations, Math.min(params.iterations ?? DEFAULT_PBKDF2_ITERATIONS, BACKUP_LIMITS.maxIterations))
    : 0;

  const selectedDocSet = params.scopes.selectedDocIds ? new Set(params.scopes.selectedDocIds) : null;
  const docsToBackup = params.scopes.includeDocuments
    ? params.documents.filter((d) => !d.meta.deletedAt && (!selectedDocSet || selectedDocSet.has(d.meta.id)))
    : [];

  const selectedModelSet = params.scopes.selectedModelIds ? new Set(params.scopes.selectedModelIds) : null;
  const modelsToBackup = params.scopes.includeModelMetadata
    ? (params.models ?? []).filter((m) => !selectedModelSet || selectedModelSet.has(m.record.id))
    : [];

  const totalSteps =
    docsToBackup.length +
    (params.scopes.includeDocumentMetadata ? 1 : 0) +
    (params.scopes.includeSettings && params.preferences ? 1 : 0) +
    modelsToBackup.length +
    2; // finalize zip + encrypt/seal

  let completedCount = 0;
  const journal: BackupJournalEntry = {
    id: makeUuid(),
    operation: 'backup',
    startedAt: Date.now(),
    updatedAt: Date.now(),
    status: 'in_progress',
    completedSteps: [],
    totalSteps,
    targetName: params.destination.label,
    backupId,
    resumable: true,
  };

  const checkpoint = async (step?: string) => {
    if (step) journal.completedSteps.push(step);
    journal.updatedAt = Date.now();
    await params.onJournalCheckpoint?.({ ...journal, completedSteps: [...journal.completedSteps] });
  };

  try {
    await checkpoint();
    params.onProgress?.({ phase: 'preparing', current: 0, total: totalSteps, message: 'Preparing backup manifest…' });

    const entries = new Map<string, Uint8Array>();
    const checksums: Record<string, string> = {};
    const warnings: string[] = [];
    const docEntries: BackupDocumentEntry[] = [];
    const modelEntries: BackupModelEntry[] = [];
    let totalUncompressedBytes = 0;

    const addEntry = async (rawPath: string, data: Uint8Array) => {
      const safePath = validateBackupEntryPath(rawPath);
      if (data.byteLength > BACKUP_LIMITS.maxEntryBytes) {
        throw new Error(`Entry "${safePath}" exceeds maximum single-entry backup limit.`);
      }
      totalUncompressedBytes += data.byteLength;
      if (totalUncompressedBytes > BACKUP_LIMITS.maxTotalBytes) {
        throw new Error('Backup exceeds maximum browser archive size limit (512 MiB).');
      }
      entries.set(safePath, data);
      checksums[safePath] = await computeSha256Hex(data);
    };

    // 1. Documents + per-document annotations
    for (const doc of docsToBackup) {
      checkAborted(params.signal);
      const blocked = isBlockedFromBackup(doc.meta.name);
      if (blocked.blocked) {
        warnings.push(blocked.reason!);
        completedCount++;
        continue;
      }

      const safeDocId = sanitizeBackupSegment(doc.meta.id, `doc-${docEntries.length + 1}`);
      const safeName = sanitizeBackupSegment(doc.meta.name, 'document.pdf');
      const archivePath = `documents/${safeDocId}/${safeName}`;
      await addEntry(archivePath, doc.bytes);

      let hasAnnotations = false;
      let annotationsArchivePath: string | undefined;
      let annotationsSha256: string | undefined;
      if (params.scopes.includeDocumentMetadata && doc.annotations) {
        const annotBytes = encodeUtf8(JSON.stringify(doc.annotations));
        annotationsArchivePath = `metadata/annotations/${safeDocId}.json`;
        await addEntry(annotationsArchivePath, annotBytes);
        annotationsSha256 = checksums[annotationsArchivePath];
        hasAnnotations = true;
      }

      docEntries.push({
        docId: doc.meta.id,
        name: doc.meta.name,
        format: doc.meta.format ?? (getExtLower(doc.meta.name).replace('.', '') || 'pdf'),
        size: doc.bytes.byteLength,
        pageCount: doc.meta.pageCount || 1,
        updatedAt: doc.meta.updatedAt || Date.now(),
        sha256: checksums[archivePath]!,
        archivePath,
        hasAnnotations,
        annotationsArchivePath,
        annotationsSha256,
      });

      completedCount++;
      await checkpoint(`doc:${doc.meta.id}`);
      params.onProgress?.({
        phase: 'archiving',
        current: completedCount,
        total: totalSteps,
        message: `Backed up ${doc.meta.name}`,
      });
    }

    // 2. Document metadata bundle (library list, history, search index)
    let hasDocsMeta = false;
    let hasHistory = false;
    let hasSearchIndex = false;
    if (params.scopes.includeDocumentMetadata) {
      checkAborted(params.signal);
      const docsMeta = params.allDocsMeta ?? docsToBackup.map((d) => d.meta);
      await addEntry('metadata/docs.json', encodeUtf8(JSON.stringify(docsMeta)));
      hasDocsMeta = true;
      if (params.history) {
        await addEntry('metadata/history.json', encodeUtf8(JSON.stringify(params.history.slice(0, 250))));
        hasHistory = true;
      }
      if (params.searchIndex) {
        await addEntry('metadata/search-index.json', encodeUtf8(JSON.stringify(params.searchIndex)));
        hasSearchIndex = true;
      }
      completedCount++;
      await checkpoint('metadata');
    }

    // 3. User settings
    let hasSettings = false;
    if (params.scopes.includeSettings && params.preferences) {
      checkAborted(params.signal);
      const cleanPrefs = stripSensitivePrefs(params.preferences);
      await addEntry('settings/preferences.json', encodeUtf8(JSON.stringify(cleanPrefs)));
      hasSettings = true;
      completedCount++;
      await checkpoint('settings');
    }

    // 4. User-selected AI model metadata & optional explicit model files
    if (modelsToBackup.length > 0) {
      const metadataList: AIInstalledModelRecord[] = [];
      for (const m of modelsToBackup) {
        checkAborted(params.signal);
        metadataList.push(m.record);
        const safeModelId = sanitizeBackupSegment(m.record.id, `model-${modelEntries.length + 1}`);
        let fileIncluded = false;
        let fileArchivePath: string | undefined;
        let fileSha256: string | undefined;
        let fileFormatExt: string | undefined;

        if (params.scopes.includeModelFiles && m.bytes && m.bytes.byteLength > 0) {
          const origName = m.record.fileName || `${safeModelId}.gguf`;
          if (isBlockedFromBackup(origName).blocked || !isAllowedModelFileExt(origName)) {
            warnings.push(`Skipped model file "${origName}" because its extension is not an approved model weight format.`);
          } else {
            const ext = getExtLower(origName) || '.gguf';
            fileFormatExt = ext;
            fileArchivePath = `models/files/${safeModelId}${ext}`;
            await addEntry(fileArchivePath, m.bytes);
            fileSha256 = checksums[fileArchivePath];
            fileIncluded = true;
          }
        } else if (params.scopes.includeModelFiles && (!m.bytes || m.bytes.byteLength === 0)) {
          warnings.push(`Model "${m.record.displayName}" binary weights were unavailable in browser storage; metadata backed up only.`);
        }

        modelEntries.push({
          modelId: m.record.id,
          displayName: m.record.displayName,
          sha256: m.record.sha256,
          sizeBytes: m.record.fileSizeBytes,
          fileIncluded,
          fileArchivePath,
          fileSha256,
          fileFormatExt,
        });

        completedCount++;
        await checkpoint(`model:${m.record.id}`);
        params.onProgress?.({
          phase: 'archiving',
          current: completedCount,
          total: totalSteps,
          message: fileIncluded
            ? `Backed up model + weights: ${m.record.displayName}`
            : `Backed up model metadata: ${m.record.displayName}`,
        });
      }
      await addEntry('models/metadata.json', encodeUtf8(JSON.stringify(metadataList)));
    }

    checkAborted(params.signal);

    const docsMetaSha256 = hasDocsMeta ? checksums['metadata/docs.json'] : undefined;
    const historySha256 = hasHistory ? checksums['metadata/history.json'] : undefined;
    const searchIndexSha256 = hasSearchIndex ? checksums['metadata/search-index.json'] : undefined;
    const settingsSha256 = hasSettings ? checksums['settings/preferences.json'] : undefined;
    const modelsMetaSha256 = modelsToBackup.length > 0 ? checksums['models/metadata.json'] : undefined;

    // 5. Write manifest & per-entry checksum map
    const manifest: BackupManifest = {
      format: BACKUP_FORMAT_ID,
      schemaVersion: BACKUP_SCHEMA_VERSION,
      backupId,
      versionNumber,
      parentBackupId: params.previousVersion?.backupId,
      label,
      createdAt,
      appVersion: '0.25.0',
      destinationName: params.destination.label,
      encrypted: params.encrypted,
      scopes: { ...params.scopes },
      documents: docEntries,
      hasDocsMeta,
      docsMetaSha256,
      hasHistory,
      historySha256,
      hasSearchIndex,
      searchIndexSha256,
      hasSettings,
      settingsSha256,
      modelsMetaSha256,
      models: modelEntries,
      totalUncompressedBytes,
      warnings,
    };

    entries.set('manifest.json', encodeUtf8(JSON.stringify(manifest)));
    checksums['manifest.json'] = await computeSha256Hex(entries.get('manifest.json')!);
    entries.set('checksums.json', encodeUtf8(JSON.stringify(checksums)));

    params.onProgress?.({ phase: 'archiving', current: ++completedCount, total: totalSteps, message: 'Compressing backup archive…' });
    const zipBytes = await writeOpcZip(entries);
    checkAborted(params.signal);

    // 6. Encrypt (default) or seal unencrypted archive with SHA-256 integrity envelope
    const aadStr = buildAadString({
      schemaVersion: BACKUP_SCHEMA_VERSION,
      backupId,
      versionNumber,
      iterations,
      createdAt,
      encrypted: params.encrypted,
    });
    const aadBytes = encodeUtf8(aadStr);
    const aadSha256Hex = await computeSha256Hex(aadBytes);
    const archiveSha256Hex = await computeSha256Hex(zipBytes);

    let header: BackupEnvelopeHeader;
    if (params.encrypted) {
      params.onProgress?.({ phase: 'encrypting', current: totalSteps, total: totalSteps, message: 'Encrypting backup (AES-256-GCM)…' });
      const subtle = getSubtle();
      const salt = new Uint8Array(16);
      const iv = new Uint8Array(12);
      globalThis.crypto.getRandomValues(salt);
      globalThis.crypto.getRandomValues(iv);

      const keyMaterial = await subtle.importKey('raw', new Uint8Array(encodeUtf8(params.password!)), 'PBKDF2', false, ['deriveKey']);
      const aesKey = await subtle.deriveKey(
        { name: 'PBKDF2', salt: new Uint8Array(salt), iterations, hash: 'SHA-256' },
        keyMaterial,
        { name: 'AES-GCM', length: 256 },
        false,
        ['encrypt']
      );
      const ciphertext = new Uint8Array(
        await subtle.encrypt(
          { name: 'AES-GCM', iv: new Uint8Array(iv), additionalData: new Uint8Array(aadBytes) },
          aesKey,
          new Uint8Array(zipBytes)
        )
      );

      // Best-effort clear intermediate plaintext zip buffer
      zipBytes.fill(0);

      header = {
        format: BACKUP_FORMAT_ID,
        schemaVersion: BACKUP_SCHEMA_VERSION,
        backupId,
        versionNumber,
        parentBackupId: params.previousVersion?.backupId,
        createdAt,
        encrypted: true,
        cipher: 'AES-256-GCM',
        kdf: 'PBKDF2-SHA256',
        iterations,
        saltBase64: bytesToBase64(salt),
        ivBase64: bytesToBase64(iv),
        aadSha256Hex,
        archiveSha256Hex,
        payloadBase64: bytesToBase64(ciphertext),
      };
    } else {
      header = {
        format: BACKUP_FORMAT_ID,
        schemaVersion: BACKUP_SCHEMA_VERSION,
        backupId,
        versionNumber,
        parentBackupId: params.previousVersion?.backupId,
        createdAt,
        encrypted: false,
        aadSha256Hex,
        archiveSha256Hex,
        payloadBase64: bytesToBase64(zipBytes),
      };
    }

    const prefixBytes = encodeUtf8(BACKUP_MAGIC);
    const jsonBytes = encodeUtf8(JSON.stringify(header));
    const backupBytes = new Uint8Array(prefixBytes.byteLength + jsonBytes.byteLength);
    backupBytes.set(prefixBytes, 0);
    backupBytes.set(jsonBytes, prefixBytes.byteLength);

    const fileName = buildBackupFileName(label, versionNumber, createdAt);
    const versionRecord: BackupVersionRecord = {
      backupId,
      label,
      versionNumber,
      parentBackupId: params.previousVersion?.backupId,
      createdAt,
      destinationName: params.destination.label,
      encrypted: params.encrypted,
      bytesLength: backupBytes.byteLength,
      archiveSha256Hex,
      documentCount: docEntries.length,
      modelMetadataCount: modelEntries.length,
      modelFileCount: modelEntries.filter((m) => m.fileIncluded).length,
      hasSettings,
      integrityStatus: 'verified',
    };

    journal.status = 'completed';
    journal.resumable = false;
    await checkpoint('done');
    params.onProgress?.({ phase: 'done', current: totalSteps, total: totalSteps, message: `Backup ready (${fileName})` });

    return {
      backupBytes,
      manifest,
      versionRecord,
      fileName,
      journalEntry: journal,
    };
  } catch (err) {
    const cancelled = Boolean(params.signal?.aborted) || (err instanceof Error && /cancelled/i.test(err.message));
    journal.status = cancelled ? 'cancelled' : 'failed';
    journal.lastError = err instanceof Error ? err.message : 'Backup failed.';
    journal.resumable = true;
    journal.updatedAt = Date.now();
    await params.onJournalCheckpoint?.({ ...journal, completedSteps: [...journal.completedSteps] });
    throw err;
  }
}

export function isBackupArchiveBytes(bytes: Uint8Array): boolean {
  if (!(bytes instanceof Uint8Array) || bytes.byteLength <= BACKUP_MAGIC.length) return false;
  return decodeUtf8(bytes.subarray(0, BACKUP_MAGIC.length)) === BACKUP_MAGIC;
}

/**
 * Inspects, decrypts (if encrypted), and verifies a `.pcbak` backup file.
 * Clearly distinguishes missing password, corrupted outer archive, and single-entry partial corruption.
 */
export async function inspectBackupArchive(
  backupBytes: Uint8Array,
  options?: { password?: string }
): Promise<BackupInspectionResult> {
  if (!isBackupArchiveBytes(backupBytes)) {
    return {
      ok: false,
      needsPassword: false,
      encrypted: false,
      integrityStatus: 'corrupted',
      corruptedEntries: [],
      warnings: [],
      error: 'Selected file is not a valid PdfCraft backup (.pcbak) archive.',
    };
  }

  let header: BackupEnvelopeHeader;
  try {
    const rawJson = decodeUtf8(backupBytes.subarray(BACKUP_MAGIC.length));
    header = JSON.parse(rawJson) as BackupEnvelopeHeader;
  } catch {
    return {
      ok: false,
      needsPassword: false,
      encrypted: false,
      integrityStatus: 'corrupted',
      corruptedEntries: [],
      warnings: [],
      error: 'Backup header is malformed or truncated.',
    };
  }

  if (header.format !== BACKUP_FORMAT_ID || header.schemaVersion !== BACKUP_SCHEMA_VERSION) {
    return {
      ok: false,
      needsPassword: false,
      encrypted: Boolean(header.encrypted),
      integrityStatus: 'corrupted',
      corruptedEntries: [],
      warnings: [],
      error: 'Unsupported backup archive format or schema version.',
    };
  }

  const publicHeader: Omit<BackupEnvelopeHeader, 'payloadBase64'> = {
    format: header.format,
    schemaVersion: header.schemaVersion,
    backupId: header.backupId,
    versionNumber: header.versionNumber,
    parentBackupId: header.parentBackupId,
    createdAt: header.createdAt,
    encrypted: header.encrypted,
    cipher: header.cipher,
    kdf: header.kdf,
    iterations: header.iterations,
    saltBase64: header.saltBase64,
    ivBase64: header.ivBase64,
    aadSha256Hex: header.aadSha256Hex,
    archiveSha256Hex: header.archiveSha256Hex,
  };

  // Validate metadata AAD integrity before attempting decryption
  const iterations = header.encrypted ? header.iterations ?? 0 : 0;
  if (
    header.encrypted &&
    (!Number.isInteger(iterations) || iterations < BACKUP_LIMITS.minIterations || iterations > BACKUP_LIMITS.maxIterations)
  ) {
    return {
      ok: false,
      needsPassword: false,
      encrypted: true,
      integrityStatus: 'corrupted',
      header: publicHeader,
      corruptedEntries: [],
      warnings: [],
      error: 'Backup header has an invalid KDF iteration count.',
    };
  }

  const aadBytes = encodeUtf8(
    buildAadString({
      schemaVersion: header.schemaVersion,
      backupId: header.backupId,
      versionNumber: header.versionNumber,
      iterations,
      createdAt: header.createdAt,
      encrypted: Boolean(header.encrypted),
    })
  );
  const actualAadHash = await computeSha256Hex(aadBytes);
  if (!constantTimeHexEqual(actualAadHash, header.aadSha256Hex || '')) {
    return {
      ok: false,
      needsPassword: false,
      encrypted: Boolean(header.encrypted),
      integrityStatus: 'corrupted',
      header: publicHeader,
      corruptedEntries: [],
      warnings: [],
      error: 'Backup header integrity check failed (metadata tampered or corrupted).',
    };
  }

  if (header.encrypted && !options?.password) {
    return {
      ok: false,
      needsPassword: true,
      encrypted: true,
      integrityStatus: 'unverified',
      header: publicHeader,
      corruptedEntries: [],
      warnings: [],
    };
  }

  let payloadBytes: Uint8Array;
  try {
    payloadBytes = base64ToBytes(header.payloadBase64);
  } catch {
    return {
      ok: false,
      needsPassword: false,
      encrypted: Boolean(header.encrypted),
      integrityStatus: 'corrupted',
      header: publicHeader,
      corruptedEntries: [],
      warnings: [],
      error: 'Backup payload contains corrupted encoding.',
    };
  }

  let zipBytes: Uint8Array;
  if (header.encrypted) {
    if (header.cipher !== 'AES-256-GCM' || header.kdf !== 'PBKDF2-SHA256') {
      return {
        ok: false,
        needsPassword: false,
        encrypted: true,
        integrityStatus: 'corrupted',
        header: publicHeader,
        corruptedEntries: [],
        warnings: [],
        error: 'Unsupported backup encryption cipher.',
      };
    }
    let salt: Uint8Array;
    let iv: Uint8Array;
    try {
      salt = base64ToBytes(header.saltBase64 ?? '');
      iv = base64ToBytes(header.ivBase64 ?? '');
    } catch {
      return {
        ok: false,
        needsPassword: false,
        encrypted: true,
        integrityStatus: 'corrupted',
        header: publicHeader,
        corruptedEntries: [],
        warnings: [],
        error: 'Backup salt or IV is corrupted.',
      };
    }
    if (salt.byteLength < 16 || iv.byteLength !== 12 || payloadBytes.byteLength < 16) {
      return {
        ok: false,
        needsPassword: false,
        encrypted: true,
        integrityStatus: 'corrupted',
        header: publicHeader,
        corruptedEntries: [],
        warnings: [],
        error: 'Backup cryptographic parameters have invalid length.',
      };
    }

    try {
      const subtle = getSubtle();
      const keyMaterial = await subtle.importKey('raw', new Uint8Array(encodeUtf8(options!.password!)), 'PBKDF2', false, ['deriveKey']);
      const aesKey = await subtle.deriveKey(
        { name: 'PBKDF2', salt: new Uint8Array(salt), iterations, hash: 'SHA-256' },
        keyMaterial,
        { name: 'AES-GCM', length: 256 },
        false,
        ['decrypt']
      );
      zipBytes = new Uint8Array(
        await subtle.decrypt(
          { name: 'AES-GCM', iv: new Uint8Array(iv), additionalData: new Uint8Array(aadBytes) },
          aesKey,
          new Uint8Array(payloadBytes)
        )
      );
    } catch {
      return {
        ok: false,
        needsPassword: true,
        encrypted: true,
        integrityStatus: 'corrupted',
        header: publicHeader,
        corruptedEntries: [],
        warnings: [],
        error: 'Incorrect password or encrypted backup data has been tampered with.',
      };
    }
  } else {
    zipBytes = payloadBytes;
  }

  const warnings: string[] = [];
  const actualArchiveSha = await computeSha256Hex(zipBytes);
  if (!constantTimeHexEqual(actualArchiveSha, header.archiveSha256Hex || '')) {
    warnings.push('Outer archive SHA-256 checksum mismatch detected; inspecting individual entries for partial recovery.');
  }

  let entries: Map<string, Uint8Array>;
  try {
    const zipResult = await readOpcZip(zipBytes, {
      maxEntries: BACKUP_LIMITS.maxEntries,
      maxEntryBytes: BACKUP_LIMITS.maxEntryBytes,
      maxTotalBytes: BACKUP_LIMITS.maxTotalBytes,
      maxCompressionRatio: BACKUP_LIMITS.maxCompressionRatio,
    });
    entries = zipResult.entries;
  } catch (err) {
    return {
      ok: false,
      needsPassword: false,
      encrypted: Boolean(header.encrypted),
      integrityStatus: 'corrupted',
      header: publicHeader,
      corruptedEntries: [],
      warnings,
      error: err instanceof Error ? err.message : 'Backup ZIP archive is corrupted.',
    };
  }

  // Validate every path strictly
  for (const path of entries.keys()) {
    try {
      validateBackupEntryPath(path);
    } catch (err) {
      return {
        ok: false,
        needsPassword: false,
        encrypted: Boolean(header.encrypted),
        integrityStatus: 'corrupted',
        header: publicHeader,
        corruptedEntries: [path],
        warnings,
        error: err instanceof Error ? err.message : 'Unsafe path detected inside backup.',
      };
    }
  }

  const manifestBytes = entries.get('manifest.json');
  if (!manifestBytes) {
    return {
      ok: false,
      needsPassword: false,
      encrypted: Boolean(header.encrypted),
      integrityStatus: 'corrupted',
      header: publicHeader,
      corruptedEntries: ['manifest.json'],
      warnings,
      error: 'Backup archive is missing manifest.json.',
    };
  }

  let manifest: BackupManifest;
  try {
    manifest = JSON.parse(decodeUtf8(manifestBytes)) as BackupManifest;
  } catch {
    return {
      ok: false,
      needsPassword: false,
      encrypted: Boolean(header.encrypted),
      integrityStatus: 'corrupted',
      header: publicHeader,
      corruptedEntries: ['manifest.json'],
      warnings,
      error: 'Backup manifest.json is malformed.',
    };
  }

  // Per-entry SHA-256 verification for partial corruption detection
  const corruptedEntries = new Set<string>();
  let checksumsValid = false;
  const checksumsBytes = entries.get('checksums.json');
  if (checksumsBytes) {
    try {
      const checksums = JSON.parse(decodeUtf8(checksumsBytes)) as Record<string, string>;
      if (checksums && typeof checksums === 'object' && !Array.isArray(checksums)) {
        checksumsValid = true;
        for (const [entryPath, expectedHex] of Object.entries(checksums)) {
          const entryBytes = entries.get(entryPath);
          if (!entryBytes || typeof expectedHex !== 'string') {
            corruptedEntries.add(entryPath);
            continue;
          }
          const gotHex = await computeSha256Hex(entryBytes);
          if (!constantTimeHexEqual(gotHex, expectedHex)) {
            corruptedEntries.add(entryPath);
          }
        }
      } else {
        warnings.push('Per-entry checksums.json is malformed; falling back to manifest hashes.');
      }
    } catch {
      warnings.push('Per-entry checksums.json could not be parsed; falling back to manifest hashes.');
    }
  } else {
    warnings.push('Per-entry checksums.json is missing; falling back to manifest hashes.');
  }

  for (const doc of manifest.documents ?? []) {
    const data = entries.get(doc.archivePath);
    if (!data) {
      corruptedEntries.add(doc.archivePath);
    } else if (!constantTimeHexEqual(await computeSha256Hex(data), doc.sha256)) {
      corruptedEntries.add(doc.archivePath);
    }
    if (doc.hasAnnotations && doc.annotationsArchivePath && doc.annotationsSha256) {
      const annotData = entries.get(doc.annotationsArchivePath);
      if (!annotData || !constantTimeHexEqual(await computeSha256Hex(annotData), doc.annotationsSha256)) {
        corruptedEntries.add(doc.annotationsArchivePath);
      }
    }
  }

  const verifyManifestBoundEntry = async (
    present: boolean,
    entryPath: string,
    expectedHash: string | undefined
  ) => {
    if (!present) return;
    const data = entries.get(entryPath);
    if (!data) {
      corruptedEntries.add(entryPath);
      return;
    }
    if (expectedHash) {
      if (!constantTimeHexEqual(await computeSha256Hex(data), expectedHash)) {
        corruptedEntries.add(entryPath);
      }
    } else if (!checksumsValid) {
      corruptedEntries.add(entryPath);
    }
  };

  await verifyManifestBoundEntry(Boolean(manifest.hasDocsMeta), 'metadata/docs.json', manifest.docsMetaSha256);
  await verifyManifestBoundEntry(Boolean(manifest.hasHistory), 'metadata/history.json', manifest.historySha256);
  await verifyManifestBoundEntry(Boolean(manifest.hasSearchIndex), 'metadata/search-index.json', manifest.searchIndexSha256);
  await verifyManifestBoundEntry(Boolean(manifest.hasSettings), 'settings/preferences.json', manifest.settingsSha256);
  await verifyManifestBoundEntry(
    Boolean(manifest.models && manifest.models.length > 0),
    'models/metadata.json',
    manifest.modelsMetaSha256
  );

  for (const model of manifest.models ?? []) {
    if (model.fileIncluded && model.fileArchivePath && model.fileSha256) {
      const data = entries.get(model.fileArchivePath);
      if (!data || !constantTimeHexEqual(await computeSha256Hex(data), model.fileSha256)) {
        corruptedEntries.add(model.fileArchivePath);
      }
    }
  }

  const corruptedList = Array.from(corruptedEntries);
  if (corruptedList.length > 0) {
    warnings.push(`${corruptedList.length} backup entry(s) failed integrity verification and cannot be restored.`);
  }

  const integrityStatus =
    corruptedList.length > 0
      ? 'partial'
      : warnings.length > 0
        ? 'partial'
        : 'verified';

  return {
    ok: true,
    needsPassword: false,
    encrypted: Boolean(header.encrypted),
    integrityStatus,
    header: publicHeader,
    manifest,
    entries,
    corruptedEntries: corruptedList,
    warnings: [...(manifest.warnings ?? []), ...warnings],
  };
}

/**
 * Generates a selective restore preview with non-destructive conflict defaults.
 */
export function buildRestorePreview(
  inspection: BackupInspectionResult,
  currentDocs: readonly StoredDocMeta[],
  currentModels: readonly AIInstalledModelRecord[],
  hasExistingSettings: boolean
): RestorePreviewReport {
  if (!inspection.ok || !inspection.manifest) {
    throw new Error(inspection.error ?? 'Cannot build restore preview from an unverified backup.');
  }

  const corruptedSet = new Set(inspection.corruptedEntries);
  const existingDocIds = new Set(currentDocs.filter((d) => !d.deletedAt).map((d) => d.id));
  const existingDocNames = new Set(currentDocs.filter((d) => !d.deletedAt).map((d) => d.name.toLowerCase()));
  const existingModelIds = new Set(currentModels.map((m) => m.id));

  const items: RestorePreviewItem[] = [];

  for (const doc of inspection.manifest.documents) {
    const corrupted = corruptedSet.has(doc.archivePath);
    const idConflict = existingDocIds.has(doc.docId);
    const nameConflict = existingDocNames.has(doc.name.toLowerCase());
    const hasConflict = idConflict || nameConflict;
    items.push({
      key: `doc:${doc.docId}`,
      kind: 'document',
      id: doc.docId,
      label: doc.name,
      sizeBytes: doc.size,
      sha256: doc.sha256,
      corrupted,
      hasConflict,
      conflictReason: idConflict
        ? 'A document with this ID already exists in your library.'
        : nameConflict
          ? 'A document with this filename already exists in your library.'
          : undefined,
      selectedByDefault: !corrupted,
      defaultConflictAction: 'keep-both', // Never overwrite silently
    });
  }

  if (inspection.manifest.hasDocsMeta || inspection.manifest.hasHistory || inspection.manifest.hasSearchIndex) {
    const corrupted = corruptedSet.has('metadata/docs.json');
    items.push({
      key: 'metadata:library',
      kind: 'metadata',
      id: 'library-metadata',
      label: 'Document metadata, collections, history & search index',
      sizeBytes: inspection.entries?.get('metadata/docs.json')?.byteLength ?? 0,
      sha256: '',
      corrupted,
      hasConflict: currentDocs.length > 0,
      conflictReason: currentDocs.length > 0 ? 'Current library metadata will be merged non-destructively.' : undefined,
      selectedByDefault: !corrupted,
      defaultConflictAction: 'keep-both',
    });
  }

  if (inspection.manifest.hasSettings) {
    const corrupted = corruptedSet.has('settings/preferences.json');
    items.push({
      key: 'settings:prefs',
      kind: 'settings',
      id: 'preferences',
      label: 'User settings & reading preferences',
      sizeBytes: inspection.entries?.get('settings/preferences.json')?.byteLength ?? 0,
      sha256: '',
      corrupted,
      hasConflict: hasExistingSettings,
      conflictReason: hasExistingSettings ? 'Device already has saved preferences.' : undefined,
      selectedByDefault: !corrupted && !hasExistingSettings,
      defaultConflictAction: hasExistingSettings ? 'skip' : 'replace',
    });
  }

  for (const model of inspection.manifest.models) {
    const hasConflict = existingModelIds.has(model.modelId);
    const metaCorrupted = corruptedSet.has('models/metadata.json');
    items.push({
      key: `model-meta:${model.modelId}`,
      kind: 'model-metadata',
      id: model.modelId,
      label: `Model metadata: ${model.displayName}`,
      sizeBytes: 0,
      sha256: model.sha256,
      corrupted: metaCorrupted,
      hasConflict,
      conflictReason: hasConflict ? 'Model entry already exists in local registry.' : undefined,
      selectedByDefault: !metaCorrupted && !hasConflict,
      defaultConflictAction: hasConflict ? 'skip' : 'keep-both',
    });
    if (model.fileIncluded && model.fileArchivePath) {
      const fileCorrupted = corruptedSet.has(model.fileArchivePath);
      items.push({
        key: `model-file:${model.modelId}`,
        kind: 'model-file',
        id: model.modelId,
        label: `Model weights: ${model.displayName}`,
        sizeBytes: model.sizeBytes,
        sha256: model.fileSha256 ?? model.sha256,
        corrupted: fileCorrupted,
        hasConflict,
        conflictReason: hasConflict ? 'Model weights may already be installed.' : undefined,
        selectedByDefault: false, // Always explicit opt-in even during restore
        defaultConflictAction: 'skip',
      });
    }
  }

  const totalSelectedBytes = items
    .filter((i) => i.selectedByDefault)
    .reduce((sum, i) => sum + i.sizeBytes, 0);

  return {
    manifest: inspection.manifest,
    encrypted: inspection.encrypted,
    integrityStatus: inspection.integrityStatus,
    corruptedEntries: inspection.corruptedEntries,
    warnings: inspection.warnings,
    items,
    totalSelectedBytes,
  };
}

export interface ExecuteRestoreCallbacks {
  getExistingDocs: () => readonly StoredDocMeta[];
  getExistingModels: () => readonly AIInstalledModelRecord[];
  saveDocument: (params: {
    fileName: string;
    bytes: Uint8Array;
    existingDocId?: string;
    annotations?: DocAnnotations;
  }) => Promise<{ docId: string; name: string }>;
  mergeLibraryMetadata?: (params: {
    docsMeta: StoredDocMeta[];
    history: DocHistoryEvent[];
    searchIndex: LocalSearchIndex;
  }) => Promise<void> | void;
  savePreferences?: (prefs: AppPreferences) => Promise<void> | void;
  saveModelMetadata?: (record: AIInstalledModelRecord, replace: boolean) => Promise<void> | void;
  saveModelFile?: (record: AIInstalledModelRecord, bytes: Uint8Array) => Promise<void> | void;
  onJournalCheckpoint?: (entry: BackupJournalEntry) => Promise<void> | void;
  onProgress?: (p: { phase: 'restoring' | 'done'; current: number; total: number; message: string }) => void;
}

/**
 * Executes a selective, integrity-checked, non-destructive restore from a verified backup.
 */
export async function executeSelectiveRestore(params: {
  inspection: BackupInspectionResult;
  plan: SelectiveRestorePlanItem[];
  explicitOverwriteConfirmed: boolean;
  signal?: AbortSignal;
  callbacks: ExecuteRestoreCallbacks;
}): Promise<ExecuteRestoreResult> {
  const { inspection, plan, explicitOverwriteConfirmed, signal, callbacks } = params;
  if (!inspection.ok || !inspection.manifest || !inspection.entries) {
    throw new Error(inspection.error ?? 'Backup must be decrypted and verified before restoring.');
  }

  const corruptedSet = new Set(inspection.corruptedEntries);
  const failedItems: Array<{ key: string; reason: string }> = [];
  let restoredDocuments = 0;
  let restoredMetadata = false;
  let restoredSettings = false;
  let restoredModelMetadata = 0;
  let restoredModelFiles = 0;
  let skippedItems = 0;

  const journal: BackupJournalEntry = {
    id: makeUuid(),
    operation: 'restore',
    startedAt: Date.now(),
    updatedAt: Date.now(),
    status: 'in_progress',
    completedSteps: [],
    totalSteps: plan.length,
    targetName: inspection.manifest.label,
    backupId: inspection.manifest.backupId,
    resumable: true,
  };

  const checkpoint = async (step?: string) => {
    if (step) journal.completedSteps.push(step);
    journal.updatedAt = Date.now();
    await callbacks.onJournalCheckpoint?.({ ...journal, completedSteps: [...journal.completedSteps] });
  };

  // Pre-load models metadata map if present
  let modelMetaMap = new Map<string, AIInstalledModelRecord>();
  const modelMetaBytes = inspection.entries.get('models/metadata.json');
  if (modelMetaBytes && !corruptedSet.has('models/metadata.json')) {
    try {
      const arr = JSON.parse(decodeUtf8(modelMetaBytes)) as AIInstalledModelRecord[];
      if (Array.isArray(arr)) {
        for (const r of arr) modelMetaMap.set(r.id, r);
      }
    } catch {
      // Handled per-item below
    }
  }

  const existingNamesLower = new Set(
    callbacks.getExistingDocs().filter((d) => !d.deletedAt).map((d) => d.name.toLowerCase())
  );
  const existingDocIds = new Set(callbacks.getExistingDocs().filter((d) => !d.deletedAt).map((d) => d.id));
  const existingModelIds = new Set(callbacks.getExistingModels().map((m) => m.id));

  try {
    await checkpoint();
    for (let i = 0; i < plan.length; i++) {
      checkAborted(signal);
      const item = plan[i]!;
      const action: RestoreConflictAction = item.conflictAction;

      if (action === 'skip') {
        skippedItems++;
        await checkpoint(`skip:${item.key}`);
        continue;
      }

      if (item.key.startsWith('doc:')) {
        const docId = item.key.slice(4);
        const docEntry = inspection.manifest.documents.find((d) => d.docId === docId);
        if (!docEntry) {
          failedItems.push({ key: item.key, reason: 'Document entry not found in manifest.' });
          continue;
        }
        if (corruptedSet.has(docEntry.archivePath)) {
          failedItems.push({ key: item.key, reason: 'Document failed SHA-256 integrity verification and was skipped.' });
          continue;
        }
        const bytes = inspection.entries.get(docEntry.archivePath);
        if (!bytes) {
          failedItems.push({ key: item.key, reason: 'Document bytes missing from archive.' });
          continue;
        }
        if (docEntry.format === 'pdf' && (bytes.byteLength < 5 || decodeUtf8(bytes.subarray(0, 5)) !== '%PDF-')) {
          failedItems.push({ key: item.key, reason: 'Restored PDF failed %PDF- header validation.' });
          continue;
        }

        const hasConflict = existingDocIds.has(docEntry.docId) || existingNamesLower.has(docEntry.name.toLowerCase());
        if (hasConflict && action === 'replace' && !explicitOverwriteConfirmed) {
          failedItems.push({
            key: item.key,
            reason: 'Overwrite rejected: explicit confirmation is required to replace existing documents.',
          });
          continue;
        }

        let targetName = docEntry.name;
        let existingDocId: string | undefined;
        if (hasConflict && action === 'keep-both') {
          targetName = resolveUniqueDocName(docEntry.name, existingNamesLower, Date.now());
        } else if (hasConflict && action === 'replace') {
          existingDocId = existingDocIds.has(docEntry.docId)
            ? docEntry.docId
            : callbacks.getExistingDocs().find((d) => !d.deletedAt && d.name.toLowerCase() === docEntry.name.toLowerCase())?.id;
        }

        let annotations: DocAnnotations | undefined;
        if (docEntry.hasAnnotations && docEntry.annotationsArchivePath && !corruptedSet.has(docEntry.annotationsArchivePath)) {
          const annotBytes = inspection.entries.get(docEntry.annotationsArchivePath);
          if (annotBytes) {
            try {
              annotations = JSON.parse(decodeUtf8(annotBytes)) as DocAnnotations;
            } catch {
              // Non-fatal: restore doc cleanly even if annotations JSON is corrupt
            }
          }
        }

        const saved = await callbacks.saveDocument({
          fileName: targetName,
          bytes,
          existingDocId,
          annotations,
        });
        existingNamesLower.add(saved.name.toLowerCase());
        existingDocIds.add(saved.docId);
        restoredDocuments++;
        await checkpoint(`restored:${item.key}`);
        callbacks.onProgress?.({
          phase: 'restoring',
          current: i + 1,
          total: plan.length,
          message: `Restored ${saved.name}`,
        });
        continue;
      }

      if (item.key === 'metadata:library' && callbacks.mergeLibraryMetadata) {
        if (corruptedSet.has('metadata/docs.json')) {
          failedItems.push({ key: item.key, reason: 'Metadata archive entry is corrupted.' });
          continue;
        }
        try {
          const docsMetaBytes = inspection.entries.get('metadata/docs.json');
          const historyBytes = inspection.entries.get('metadata/history.json');
          const indexBytes = inspection.entries.get('metadata/search-index.json');
          const rawDocsMeta = docsMetaBytes ? JSON.parse(decodeUtf8(docsMetaBytes)) : [];
          const docsMeta = Array.isArray(rawDocsMeta) ? (sanitizeJsonObject(rawDocsMeta) as StoredDocMeta[]) : [];
          let history: DocHistoryEvent[] = [];
          if (historyBytes && !corruptedSet.has('metadata/history.json')) {
            try {
              const rawHistory = JSON.parse(decodeUtf8(historyBytes));
              history = Array.isArray(rawHistory) ? (sanitizeJsonObject(rawHistory) as DocHistoryEvent[]) : [];
            } catch {
              history = [];
            }
          }
          let searchIndex: LocalSearchIndex = {};
          if (indexBytes && !corruptedSet.has('metadata/search-index.json')) {
            try {
              const rawIndex = JSON.parse(decodeUtf8(indexBytes));
              searchIndex = rawIndex && typeof rawIndex === 'object' && !Array.isArray(rawIndex)
                ? sanitizeJsonObject(rawIndex as LocalSearchIndex)
                : {};
            } catch {
              searchIndex = {};
            }
          }
          await callbacks.mergeLibraryMetadata({ docsMeta, history, searchIndex });
          restoredMetadata = true;
          await checkpoint(`restored:${item.key}`);
        } catch {
          failedItems.push({ key: item.key, reason: 'Metadata JSON in backup archive is malformed.' });
        }
        continue;
      }

      if (item.key === 'settings:prefs' && callbacks.savePreferences) {
        if (corruptedSet.has('settings/preferences.json')) {
          failedItems.push({ key: item.key, reason: 'Preferences entry is corrupted.' });
          continue;
        }
        if (action === 'replace' && !explicitOverwriteConfirmed) {
          failedItems.push({
            key: item.key,
            reason: 'Overwrite rejected: explicit confirmation is required to replace existing settings.',
          });
          continue;
        }
        const prefsBytes = inspection.entries.get('settings/preferences.json');
        if (prefsBytes) {
          try {
            const parsed = JSON.parse(decodeUtf8(prefsBytes)) as AppPreferences;
            const prefs = stripSensitivePrefs(sanitizeJsonObject(parsed));
            await callbacks.savePreferences(prefs);
            restoredSettings = true;
            await checkpoint(`restored:${item.key}`);
          } catch {
            failedItems.push({ key: item.key, reason: 'Preferences JSON in backup archive is malformed.' });
          }
        }
        continue;
      }

      if (item.key.startsWith('model-meta:') && callbacks.saveModelMetadata) {
        const modelId = item.key.slice('model-meta:'.length);
        const rec = modelMetaMap.get(modelId);
        if (!rec || corruptedSet.has('models/metadata.json')) {
          failedItems.push({ key: item.key, reason: 'Model metadata entry missing or corrupted.' });
          continue;
        }
        if (!isValidModelStorageKey(rec.storageKey)) {
          failedItems.push({ key: item.key, reason: 'Model metadata storageKey failed safety validation.' });
          continue;
        }
        const hasConflict = existingModelIds.has(modelId);
        if (hasConflict && action === 'replace' && !explicitOverwriteConfirmed) {
          failedItems.push({ key: item.key, reason: 'Overwrite rejected: explicit confirmation required.' });
          continue;
        }
        await callbacks.saveModelMetadata(sanitizeJsonObject(rec), hasConflict && action === 'replace');
        existingModelIds.add(rec.id);
        restoredModelMetadata++;
        await checkpoint(`restored:${item.key}`);
        continue;
      }

      if (item.key.startsWith('model-file:') && callbacks.saveModelFile) {
        const modelId = item.key.slice('model-file:'.length);
        const modelEntry = inspection.manifest.models.find((m) => m.modelId === modelId);
        const rec = modelMetaMap.get(modelId);
        if (!modelEntry?.fileArchivePath || !rec || corruptedSet.has(modelEntry.fileArchivePath)) {
          failedItems.push({ key: item.key, reason: 'Model weights failed integrity verification or are missing.' });
          continue;
        }
        const hasConflict = existingModelIds.has(modelId);
        if (hasConflict && action === 'replace' && !explicitOverwriteConfirmed) {
          failedItems.push({
            key: item.key,
            reason: 'Overwrite rejected: explicit confirmation is required to replace existing model weights.',
          });
          continue;
        }
        if (!isValidModelStorageKey(rec.storageKey)) {
          failedItems.push({ key: item.key, reason: 'Model storage key failed path traversal validation.' });
          continue;
        }
        const candidateName = rec.fileName || modelEntry.fileArchivePath;
        if (isBlockedFromBackup(candidateName).blocked || !isAllowedModelFileExt(candidateName)) {
          failedItems.push({ key: item.key, reason: 'Model file format is blocked or unsupported.' });
          continue;
        }
        const weights = inspection.entries.get(modelEntry.fileArchivePath);
        if (!weights) {
          failedItems.push({ key: item.key, reason: 'Model weights missing from archive.' });
          continue;
        }
        if (modelEntry.fileSha256) {
          const gotHash = await computeSha256Hex(weights);
          if (!constantTimeHexEqual(gotHash, modelEntry.fileSha256)) {
            failedItems.push({ key: item.key, reason: 'Model weights failed SHA-256 verification before install.' });
            continue;
          }
        }
        await callbacks.saveModelFile(sanitizeJsonObject(rec), weights);
        restoredModelFiles++;
        await checkpoint(`restored:${item.key}`);
      }
    }

    journal.status = failedItems.length > 0 ? 'failed' : 'completed';
    journal.resumable = failedItems.length > 0;
    await checkpoint('done');

    const msg = `Restored ${restoredDocuments} doc(s)${restoredSettings ? ', settings' : ''}${restoredMetadata ? ', metadata' : ''}${restoredModelMetadata ? `, ${restoredModelMetadata} model record(s)` : ''}${restoredModelFiles ? `, ${restoredModelFiles} model file(s)` : ''}${skippedItems ? `, ${skippedItems} skipped` : ''}${failedItems.length ? `, ${failedItems.length} blocked/failed` : ''}.`;
    callbacks.onProgress?.({ phase: 'done', current: plan.length, total: plan.length, message: msg });

    return {
      ok: failedItems.length === 0,
      restoredDocuments,
      restoredMetadata,
      restoredSettings,
      restoredModelMetadata,
      restoredModelFiles,
      skippedItems,
      failedItems,
      journalEntry: journal,
      message: msg,
    };
  } catch (err) {
    const cancelled = Boolean(signal?.aborted) || (err instanceof Error && /cancelled/i.test(err.message));
    journal.status = cancelled ? 'cancelled' : 'failed';
    journal.lastError = err instanceof Error ? err.message : 'Restore failed.';
    journal.resumable = true;
    journal.updatedAt = Date.now();
    await callbacks.onJournalCheckpoint?.({ ...journal, completedSteps: [...journal.completedSteps] });
    throw err;
  }
}
