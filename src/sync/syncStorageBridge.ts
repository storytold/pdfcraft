/**
 * PC-024: Browser Persistence Bridge for User-Managed Sync State & Local Vault Folder.
 *
 * Security notes:
 * - Sync defaults strictly to disabled (`local-only` mode).
 * - Passwords/bearer tokens stay in session memory by default and are NEVER written
 *   into activity logs or library metadata.
 * - Binary version snapshots and local vault folder bytes live in a dedicated IndexedDB.
 */

import {
  createDefaultSyncPersistedState,
  type RemoteFileEntry,
  type SyncPersistedState,
} from './syncTypes.ts';
import type { LocalFolderBackend } from './syncProviders.ts';

const SYNC_DB_NAME = 'pdfcraft-sync-db';
const SYNC_DB_VERSION = 1;
const STORE_STATE = 'sync_state';
const STORE_VAULT = 'local_vault_folder';
const STATE_KEY = 'default';

function openSyncDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open(SYNC_DB_NAME, SYNC_DB_VERSION);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(STORE_STATE)) db.createObjectStore(STORE_STATE);
      if (!db.objectStoreNames.contains(STORE_VAULT)) db.createObjectStore(STORE_VAULT);
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

export async function loadSyncState(): Promise<SyncPersistedState> {
  if (typeof indexedDB === 'undefined') return createDefaultSyncPersistedState();
  try {
    const db = await openSyncDb();
    return await new Promise((resolve, reject) => {
      const tx = db.transaction(STORE_STATE, 'readonly');
      const req = tx.objectStore(STORE_STATE).get(STATE_KEY);
      req.onsuccess = () => {
        const raw = req.result as Partial<SyncPersistedState> | undefined;
        if (!raw || !raw.config) return resolve(createDefaultSyncPersistedState());
        const def = createDefaultSyncPersistedState();
        resolve({
          config: { ...def.config, ...raw.config, schedule: { ...def.config.schedule, ...raw.config.schedule } },
          manifest: raw.manifest ?? {},
          conflicts: Array.isArray(raw.conflicts) ? raw.conflicts : [],
          journal: Array.isArray(raw.journal) ? raw.journal : [],
          versions: Array.isArray(raw.versions) ? raw.versions : [],
          activityLog: Array.isArray(raw.activityLog) ? raw.activityLog : [],
          lastSyncAt: typeof raw.lastSyncAt === 'number' ? raw.lastSyncAt : null,
        });
      };
      req.onerror = () => reject(req.error);
    });
  } catch {
    return createDefaultSyncPersistedState();
  }
}

export async function saveSyncState(state: SyncPersistedState): Promise<void> {
  if (typeof indexedDB === 'undefined') return;
  const db = await openSyncDb();
  await new Promise<void>((resolve, reject) => {
    const tx = db.transaction(STORE_STATE, 'readwrite');
    tx.objectStore(STORE_STATE).put(state, STATE_KEY);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
  });
}

/** IndexedDB-backed local sync folder (fallback when File System Access API isn't granted). */
export class IndexedDbLocalFolderBackend implements LocalFolderBackend {
  private key(folder: string, rel: string): string {
    return `${folder}::${rel}`;
  }

  async listEntries(folderPath: string): Promise<RemoteFileEntry[]> {
    if (typeof indexedDB === 'undefined') return [];
    const db = await openSyncDb();
    const prefix = `${folderPath}::`;
    return new Promise((resolve, reject) => {
      const tx = db.transaction(STORE_VAULT, 'readonly');
      const store = tx.objectStore(STORE_VAULT);
      const out: RemoteFileEntry[] = [];
      const req = store.openCursor();
      req.onsuccess = () => {
        const cur = req.result;
        if (!cur) return resolve(out);
        const k = String(cur.key);
        if (k.startsWith(prefix)) {
          const val = cur.value as { bytes: ArrayBuffer; modifiedAt: number; sha256: string; etag: string };
          const rel = k.slice(prefix.length);
          out.push({
            relativePath: rel,
            name: rel.split('/').pop() ?? rel,
            size: val.bytes.byteLength,
            modifiedAt: val.modifiedAt,
            etag: val.etag,
            sha256: val.sha256,
          });
        }
        cur.continue();
      };
      req.onerror = () => reject(req.error);
    });
  }

  async readFile(folderPath: string, relativePath: string) {
    const db = await openSyncDb();
    return new Promise<{ bytes: Uint8Array; modifiedAt: number; etag?: string; sha256?: string }>((resolve, reject) => {
      const tx = db.transaction(STORE_VAULT, 'readonly');
      const req = tx.objectStore(STORE_VAULT).get(this.key(folderPath, relativePath));
      req.onsuccess = () => {
        const val = req.result as { bytes: ArrayBuffer; modifiedAt: number; sha256: string; etag: string } | undefined;
        if (!val) return reject(new Error(`Sync folder file not found: ${relativePath}`));
        resolve({
          bytes: new Uint8Array(val.bytes.slice(0)),
          modifiedAt: val.modifiedAt,
          sha256: val.sha256,
          etag: val.etag,
        });
      };
      req.onerror = () => reject(req.error);
    });
  }

  async writeFile(folderPath: string, relativePath: string, bytes: Uint8Array, sha256: string) {
    const db = await openSyncDb();
    const modifiedAt = Date.now();
    const etag = `"${sha256.slice(0, 16)}-${modifiedAt.toString(36)}"`;
    await new Promise<void>((resolve, reject) => {
      const tx = db.transaction(STORE_VAULT, 'readwrite');
      tx.objectStore(STORE_VAULT).put(
        { bytes: bytes.slice().buffer, modifiedAt, sha256, etag },
        this.key(folderPath, relativePath)
      );
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
    });
    return { modifiedAt, etag };
  }

  async deleteFile(folderPath: string, relativePath: string): Promise<void> {
    const db = await openSyncDb();
    await new Promise<void>((resolve, reject) => {
      const tx = db.transaction(STORE_VAULT, 'readwrite');
      tx.objectStore(STORE_VAULT).delete(this.key(folderPath, relativePath));
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
    });
  }
}
