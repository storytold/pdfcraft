/**
 * PC-025: User-Managed Local Backup & Recovery — Core Types & Defaults.
 *
 * Strictly cloud-independent:
 * - Zero PdfCraft-operated servers or silent uploads.
 * - Default-on AES-256-GCM encryption for `.pcbak` archives.
 * - Optional AI model metadata & explicit opt-in model-file backups only.
 * - Default conflict resolution is `keep-both` (never silently overwrites).
 */

import type { AIInstalledModelRecord } from '../ai/aiModelTypes.ts';
import type { AppPreferences, DocAnnotations, DocHistoryEvent, StoredDocMeta } from '../types.ts';
import type { LocalSearchIndex } from '../library/localLibrary.ts';

export const BACKUP_FORMAT_ID = 'pdfcraft-backup-v1';
export const BACKUP_MAGIC = 'PDFCRAFT_BAK_V1\n';
export const BACKUP_SCHEMA_VERSION = 1;
export const DEFAULT_PBKDF2_ITERATIONS = 200_000;
export const MIN_BACKUP_PASSWORD_LENGTH = 8;

export type BackupDestinationKind = 'saf_tree' | 'web_file_picker' | 'download' | 'local_vault';
export type BackupPermissionState = 'granted' | 'revoked' | 'needs_regrant' | 'unavailable';
export type RestoreConflictAction = 'keep-both' | 'skip' | 'replace';
export type BackupIntegrityStatus = 'verified' | 'partial' | 'corrupted' | 'unverified';

export interface BackupDestinationRecord {
  id: string;
  label: string;
  kind: BackupDestinationKind;
  permissionState: BackupPermissionState;
  lastVerifiedAt: number;
  opaqueUri?: string; // Opaque SAF content:// URI or handle label; never raw OS path
}

export interface BackupScopeSelection {
  includeDocuments: boolean;
  includeDocumentMetadata: boolean;
  includeSettings: boolean;
  includeModelMetadata: boolean;
  includeModelFiles: boolean; // Explicit opt-in ONLY; defaults to false
  selectedDocIds?: string[];
  selectedModelIds?: string[];
}

export interface BackupDocumentEntry {
  docId: string;
  name: string;
  format: string;
  size: number;
  pageCount: number;
  updatedAt: number;
  sha256: string;
  archivePath: string;
  hasAnnotations: boolean;
  annotationsArchivePath?: string;
  annotationsSha256?: string;
}

export interface BackupModelEntry {
  modelId: string;
  displayName: string;
  sha256: string;
  sizeBytes: number;
  fileIncluded: boolean;
  fileArchivePath?: string;
  fileSha256?: string;
  fileFormatExt?: string;
}

export interface BackupManifest {
  format: typeof BACKUP_FORMAT_ID;
  schemaVersion: number;
  backupId: string;
  versionNumber: number;
  parentBackupId?: string;
  label: string;
  createdAt: string;
  appVersion: string;
  destinationName: string;
  encrypted: boolean;
  scopes: BackupScopeSelection;
  documents: BackupDocumentEntry[];
  hasDocsMeta: boolean;
  docsMetaSha256?: string;
  hasHistory: boolean;
  historySha256?: string;
  hasSearchIndex: boolean;
  searchIndexSha256?: string;
  hasSettings: boolean;
  settingsSha256?: string;
  modelsMetaSha256?: string;
  models: BackupModelEntry[];
  totalUncompressedBytes: number;
  warnings: string[];
}

export interface BackupEnvelopeHeader {
  format: typeof BACKUP_FORMAT_ID;
  schemaVersion: number;
  backupId: string;
  versionNumber: number;
  parentBackupId?: string;
  createdAt: string;
  encrypted: boolean;
  cipher?: 'AES-256-GCM';
  kdf?: 'PBKDF2-SHA256';
  iterations?: number;
  saltBase64?: string;
  ivBase64?: string;
  aadSha256Hex: string;
  archiveSha256Hex: string;
  payloadBase64: string;
}

export interface BackupVersionRecord {
  backupId: string;
  label: string;
  versionNumber: number;
  parentBackupId?: string;
  createdAt: string;
  destinationName: string;
  encrypted: boolean;
  bytesLength: number;
  archiveSha256Hex: string;
  documentCount: number;
  modelMetadataCount: number;
  modelFileCount: number;
  hasSettings: boolean;
  integrityStatus: BackupIntegrityStatus;
}

export interface BackupJournalEntry {
  id: string;
  operation: 'backup' | 'restore';
  startedAt: number;
  updatedAt: number;
  status: 'in_progress' | 'completed' | 'failed' | 'cancelled';
  completedSteps: string[];
  totalSteps: number;
  targetName: string;
  backupId?: string;
  lastError?: string;
  resumable: boolean;
}

export interface BackupActivityEntry {
  id: string;
  timestamp: number;
  level: 'info' | 'warn' | 'error';
  message: string;
  detail?: string;
}

export interface BackupPersistedState {
  destination: BackupDestinationRecord;
  versions: BackupVersionRecord[];
  journal: BackupJournalEntry[];
  maxVersionsRetained: number;
  activityLog: BackupActivityEntry[];
}

export interface BackupProgress {
  phase: 'preparing' | 'archiving' | 'encrypting' | 'verifying' | 'decrypting' | 'restoring' | 'done';
  current: number;
  total: number;
  message: string;
}

export interface BackupInputDocument {
  meta: StoredDocMeta;
  bytes: Uint8Array;
  annotations?: DocAnnotations;
}

export interface BackupInputModel {
  record: AIInstalledModelRecord;
  bytes?: Uint8Array | null;
}

export interface CreateBackupParams {
  label: string;
  destination: BackupDestinationRecord;
  scopes: BackupScopeSelection;
  encrypted: boolean;
  password?: string;
  iterations?: number;
  previousVersion?: { backupId: string; versionNumber: number };
  documents: BackupInputDocument[];
  allDocsMeta?: StoredDocMeta[];
  history?: DocHistoryEvent[];
  searchIndex?: LocalSearchIndex;
  preferences?: AppPreferences;
  models?: BackupInputModel[];
  signal?: AbortSignal;
  onProgress?: (p: BackupProgress) => void;
  onJournalCheckpoint?: (entry: BackupJournalEntry) => Promise<void> | void;
}

export interface CreateBackupResult {
  backupBytes: Uint8Array;
  manifest: BackupManifest;
  versionRecord: BackupVersionRecord;
  fileName: string;
  journalEntry: BackupJournalEntry;
}

export interface BackupInspectionResult {
  ok: boolean;
  needsPassword: boolean;
  encrypted: boolean;
  integrityStatus: BackupIntegrityStatus;
  header?: Omit<BackupEnvelopeHeader, 'payloadBase64'>;
  manifest?: BackupManifest;
  entries?: Map<string, Uint8Array>;
  corruptedEntries: string[];
  warnings: string[];
  error?: string;
}

export interface RestorePreviewItem {
  key: string;
  kind: 'document' | 'metadata' | 'settings' | 'model-metadata' | 'model-file';
  id: string;
  label: string;
  sizeBytes: number;
  sha256: string;
  corrupted: boolean;
  hasConflict: boolean;
  conflictReason?: string;
  selectedByDefault: boolean;
  defaultConflictAction: RestoreConflictAction;
}

export interface RestorePreviewReport {
  manifest: BackupManifest;
  encrypted: boolean;
  integrityStatus: BackupIntegrityStatus;
  corruptedEntries: string[];
  warnings: string[];
  items: RestorePreviewItem[];
  totalSelectedBytes: number;
}

export interface SelectiveRestorePlanItem {
  key: string;
  conflictAction: RestoreConflictAction;
}

export interface ExecuteRestoreResult {
  ok: boolean;
  restoredDocuments: number;
  restoredMetadata: boolean;
  restoredSettings: boolean;
  restoredModelMetadata: number;
  restoredModelFiles: number;
  skippedItems: number;
  failedItems: Array<{ key: string; reason: string }>;
  journalEntry: BackupJournalEntry;
  message: string;
}

export function createDefaultBackupScope(): BackupScopeSelection {
  return {
    includeDocuments: true,
    includeDocumentMetadata: true,
    includeSettings: true,
    includeModelMetadata: false,
    includeModelFiles: false, // Always explicit opt-in
  };
}

export function createDefaultBackupPersistedState(): BackupPersistedState {
  return {
    destination: {
      id: 'local-vault',
      label: 'Local Backup Vault (Device / Browser)',
      kind: 'local_vault',
      permissionState: 'granted',
      lastVerifiedAt: Date.now(),
    },
    versions: [],
    journal: [],
    maxVersionsRetained: 10,
    activityLog: [],
  };
}
