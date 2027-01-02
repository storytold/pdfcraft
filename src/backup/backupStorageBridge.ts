/**
 * PC-025: Dedicated IndexedDB Storage Bridge for Local Backup Catalog,
 * Write-Ahead Recovery Journal, and Local Backup Vault Archives.
 *
 * Strictly offline & independent of any PdfCraft cloud service.
 */

import {
  createDefaultBackupPersistedState,
  type BackupActivityEntry,
  type BackupDestinationRecord,
  type BackupJournalEntry,
  type BackupPersistedState,
} from './backupTypes.ts';

const DB_NAME = 'pdfcraft-backup-db';
const DB_VERSION = 1;
const STORE_STATE = 'backup_state';
const STORE_ARCHIVES = 'backup_vault';

const memState = new Map<string, BackupPersistedState>();
const memArchives = new Map<string, Uint8Array>();

function openDb(): Promise<IDBDatabase | null> {
  if (typeof indexedDB === 'undefined') return Promise.resolve(null);
  return new Promise((resolve) => {
    try {
      const req = indexedDB.open(DB_NAME, DB_VERSION);
      req.onupgradeneeded = () => {
        const db = req.result;
        if (!db.objectStoreNames.contains(STORE_STATE)) db.createObjectStore(STORE_STATE);
        if (!db.objectStoreNames.contains(STORE_ARCHIVES)) db.createObjectStore(STORE_ARCHIVES);
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => resolve(null);
    } catch {
      resolve(null);
    }
  });
}

export async function loadBackupState(): Promise<BackupPersistedState> {
  const db = await openDb();
  if (!db) {
    return memState.get('main') ?? createDefaultBackupPersistedState();
  }
  return new Promise((resolve) => {
    try {
      const tx = db.transaction(STORE_STATE, 'readonly');
      const req = tx.objectStore(STORE_STATE).get('main');
      req.onsuccess = () => {
        const raw = req.result as Partial<BackupPersistedState> | undefined;
        if (!raw) return resolve(createDefaultBackupPersistedState());
        const def = createDefaultBackupPersistedState();
        resolve({
          destination: raw.destination ?? def.destination,
          versions: Array.isArray(raw.versions) ? raw.versions : [],
          journal: Array.isArray(raw.journal) ? raw.journal : [],
          maxVersionsRetained:
            typeof raw.maxVersionsRetained === 'number' && raw.maxVersionsRetained >= 1
              ? raw.maxVersionsRetained
              : def.maxVersionsRetained,
          activityLog: Array.isArray(raw.activityLog) ? raw.activityLog.slice(0, 100) : [],
        });
      };
      req.onerror = () => resolve(createDefaultBackupPersistedState());
    } catch {
      resolve(createDefaultBackupPersistedState());
    }
  });
}

export async function saveBackupState(state: BackupPersistedState): Promise<void> {
  const trimmed: BackupPersistedState = {
    ...state,
    versions: state.versions.slice(0, Math.max(1, state.maxVersionsRetained)),
    journal: state.journal.slice(0, 30),
    activityLog: state.activityLog.slice(0, 100),
  };
  const db = await openDb();
  if (!db) {
    memState.set('main', trimmed);
    return;
  }
  return new Promise((resolve) => {
    try {
      const tx = db.transaction(STORE_STATE, 'readwrite');
      tx.objectStore(STORE_STATE).put(trimmed, 'main');
      tx.oncomplete = () => resolve();
      tx.onerror = () => resolve();
    } catch {
      resolve();
    }
  });
}

export async function saveLocalBackupArchive(backupId: string, bytes: Uint8Array): Promise<void> {
  const copy = bytes.slice();
  const db = await openDb();
  if (!db) {
    memArchives.set(backupId, copy);
    return;
  }
  return new Promise((resolve, reject) => {
    try {
      const tx = db.transaction(STORE_ARCHIVES, 'readwrite');
      tx.objectStore(STORE_ARCHIVES).put(copy.buffer, backupId);
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error ?? new Error('Failed to store backup archive locally.'));
    } catch (err) {
      reject(err);
    }
  });
}

export async function loadLocalBackupArchive(backupId: string): Promise<Uint8Array | null> {
  const db = await openDb();
  if (!db) {
    const found = memArchives.get(backupId);
    return found ? found.slice() : null;
  }
  return new Promise((resolve) => {
    try {
      const tx = db.transaction(STORE_ARCHIVES, 'readonly');
      const req = tx.objectStore(STORE_ARCHIVES).get(backupId);
      req.onsuccess = () => {
        const val = req.result;
        if (val instanceof ArrayBuffer) return resolve(new Uint8Array(val));
        if (val instanceof Uint8Array) return resolve(val.slice());
        resolve(null);
      };
      req.onerror = () => resolve(null);
    } catch {
      resolve(null);
    }
  });
}

export async function deleteLocalBackupArchive(backupId: string): Promise<void> {
  const db = await openDb();
  if (!db) {
    memArchives.delete(backupId);
    return;
  }
  return new Promise((resolve) => {
    try {
      const tx = db.transaction(STORE_ARCHIVES, 'readwrite');
      tx.objectStore(STORE_ARCHIVES).delete(backupId);
      tx.oncomplete = () => resolve();
      tx.onerror = () => resolve();
    } catch {
      resolve();
    }
  });
}

export function upsertJournalEntry(
  list: readonly BackupJournalEntry[],
  entry: BackupJournalEntry
): BackupJournalEntry[] {
  const rest = list.filter((j) => j.id !== entry.id);
  return [entry, ...rest].slice(0, 30);
}

export function appendBackupActivity(
  list: readonly BackupActivityEntry[],
  level: BackupActivityEntry['level'],
  message: string,
  detail?: string
): BackupActivityEntry[] {
  const entry: BackupActivityEntry = {
    id: `act-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
    timestamp: Date.now(),
    level,
    message,
    detail,
  };
  return [entry, ...list].slice(0, 100);
}

/**
 * Triggers a user-initiated `.pcbak` file download on Web (no silent uploads).
 */
export function downloadBackupBytes(bytes: Uint8Array, fileName: string): void {
  const blob = new Blob([bytes.slice().buffer], { type: 'application/octet-stream' });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = fileName;
  document.body.appendChild(a);
  a.click();
  document.body.removeChild(a);
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/**
 * Optional File System Access API folder picker (gracefully reports `unavailable` when unsupported).
 */
export async function pickSafLikeBackupDirectory(): Promise<{
  record: BackupDestinationRecord;
  handle?: FileSystemDirectoryHandle;
  error?: string;
}> {
  const picker = (window as unknown as {
    showDirectoryPicker?: (opts?: { mode?: 'readwrite' | 'read' }) => Promise<FileSystemDirectoryHandle>;
  }).showDirectoryPicker;

  if (typeof picker !== 'function') {
    return {
      record: {
        id: 'download-export',
        label: 'Browser Download (.pcbak file)',
        kind: 'download',
        permissionState: 'granted',
        lastVerifiedAt: Date.now(),
      },
      error: 'Direct folder picker is unavailable in this browser; falling back to local backup vault & .pcbak export.',
    };
  }

  try {
    const handle = await picker({ mode: 'readwrite' });
    return {
      handle,
      record: {
        id: `saf-${handle.name}`,
        label: handle.name || 'Selected Backup Folder',
        kind: 'web_file_picker',
        permissionState: 'granted',
        lastVerifiedAt: Date.now(),
        opaqueUri: `handle://${handle.name}`,
      },
    };
  } catch (err) {
    const denied = err instanceof DOMException && (err.name === 'NotAllowedError' || err.name === 'SecurityError');
    return {
      record: {
        id: 'local-vault',
        label: 'Local Backup Vault (Device / Browser)',
        kind: 'local_vault',
        permissionState: denied ? 'revoked' : 'granted',
        lastVerifiedAt: Date.now(),
      },
      error: denied
        ? 'Folder permission was denied. Grant access to write backups directly to a folder, or use the local vault.'
        : undefined,
    };
  }
}

export async function writeBackupToDirectoryHandle(
  handle: FileSystemDirectoryHandle,
  fileName: string,
  bytes: Uint8Array
): Promise<void> {
  const fileHandle = await handle.getFileHandle(fileName, { create: true });
  const writable = await fileHandle.createWritable();
  await writable.write(bytes.slice().buffer);
  await writable.close();
}
