/**
 * PC-024: Three-Way Synchronization Engine with Conflict Protection,
 * Write-Ahead Recovery Journal, Versioning, Integrity Verification & Scheduling.
 */

import {
  buildConflictSiblingPath,
  computeSha256Hex,
  constantTimeHexEqual,
  isForbiddenForSync,
  redactAuthSecrets,
  sanitizeSyncRelativePath,
} from './syncSecurity.ts';
import type {
  FileVersionRecord,
  LocalSyncDocument,
  RemoteFileEntry,
  SyncActivityLogEntry,
  SyncConflict,
  SyncJournalEntry,
  SyncManifestEntry,
  SyncPersistedState,
  SyncPlanItem,
  SyncProviderAdapter,
  SyncResolutionChoice,
  SyncScheduleConfig,
  SyncStatusSnapshot,
} from './syncTypes.ts';

export const MAX_VERSIONS_PER_FILE = 10;
export const MAX_ACTIVITY_LOG = 120;

const SCHEDULE_MS: Record<SyncScheduleConfig['interval'], number | null> = {
  manual: null,
  '15m': 15 * 60 * 1000,
  '1h': 60 * 60 * 1000,
  '6h': 6 * 60 * 60 * 1000,
};

export function isScheduledSyncDue(schedule: SyncScheduleConfig, nowMs: number, isOnline: boolean): boolean {
  const intervalMs = SCHEDULE_MS[schedule.interval];
  if (intervalMs === null) return false;
  if (!isOnline) return false;
  if (schedule.lastScheduledRunAt === null) return true;
  return nowMs - schedule.lastScheduledRunAt >= intervalMs;
}

function appendLog(
  logs: SyncActivityLogEntry[],
  level: SyncActivityLogEntry['level'],
  message: string,
  relativePath?: string
): SyncActivityLogEntry[] {
  const entry: SyncActivityLogEntry = {
    id: `log-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`,
    timestamp: Date.now(),
    level,
    message: redactAuthSecrets(message),
    relativePath,
  };
  return [entry, ...logs].slice(0, MAX_ACTIVITY_LOG);
}

function recordVersionSnapshot(
  versions: FileVersionRecord[],
  record: Omit<FileVersionRecord, 'id'>
): FileVersionRecord[] {
  const next: FileVersionRecord = {
    ...record,
    id: `ver-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`,
  };
  const samePath = versions.filter((v) => v.relativePath === record.relativePath);
  const others = versions.filter((v) => v.relativePath !== record.relativePath);
  const trimmedSame = [next, ...samePath].slice(0, MAX_VERSIONS_PER_FILE);
  return [...trimmedSame, ...others].slice(0, 120);
}

/**
 * Computes a deterministic three-way sync plan.
 * NEVER silently overwrites when both local and remote diverged.
 */
export function planSyncOperations(params: {
  localDocs: readonly LocalSyncDocument[];
  remoteFiles: readonly RemoteFileEntry[];
  manifest: Record<string, SyncManifestEntry>;
}): SyncPlanItem[] {
  const localByPath = new Map<string, LocalSyncDocument>();
  for (const doc of params.localDocs) {
    localByPath.set(doc.relativePath, doc);
  }
  const remoteByPath = new Map<string, RemoteFileEntry>();
  for (const rf of params.remoteFiles) {
    remoteByPath.set(rf.relativePath, rf);
  }

  const allPaths = Array.from(new Set([...localByPath.keys(), ...remoteByPath.keys()])).sort();
  const plan: SyncPlanItem[] = [];

  for (const relPath of allPaths) {
    const local = localByPath.get(relPath);
    const remote = remoteByPath.get(relPath);
    const base = params.manifest[relPath]?.baseSha256 ?? null;

    const cleanRel = sanitizeSyncRelativePath(relPath);
    if (!cleanRel) {
      plan.push({
        action: 'skip-forbidden',
        relativePath: relPath,
        docId: local?.docId,
        reason: 'Unsafe relative path blocked.',
      });
      continue;
    }

    const block = isForbiddenForSync(cleanRel);
    if (block.forbidden) {
      plan.push({
        action: 'skip-forbidden',
        relativePath: cleanRel,
        docId: local?.docId,
        reason: block.reason ?? 'Excluded from sync.',
        local,
        remote,
      });
      continue;
    }

    if (local && !remote) {
      plan.push({
        action: 'upload',
        relativePath: cleanRel,
        docId: local.docId,
        reason: base ? 'Remote copy missing; local copy queued for upload.' : 'New local document.',
        local,
        baseSha256: base,
      });
      continue;
    }

    if (!local && remote) {
      plan.push({
        action: 'download',
        relativePath: cleanRel,
        reason: 'Available on remote provider.',
        remote,
        baseSha256: base,
      });
      continue;
    }

    if (!local || !remote) continue;

    // If remote lacks an advertised SHA-256 digest, compare via ETag / modified timestamp conservatively
    const remoteHashKnown = Boolean(remote.sha256);
    if (remoteHashKnown && constantTimeHexEqual(local.sha256, remote.sha256!)) {
      plan.push({
        action: 'noop',
        relativePath: cleanRel,
        docId: local.docId,
        reason: 'Up to date (matching SHA-256).',
        local,
        remote,
        baseSha256: base,
      });
      continue;
    }

    if (base && remoteHashKnown) {
      const localChanged = !constantTimeHexEqual(local.sha256, base);
      const remoteChanged = !constantTimeHexEqual(remote.sha256!, base);
      if (localChanged && !remoteChanged) {
        plan.push({
          action: 'upload',
          relativePath: cleanRel,
          docId: local.docId,
          reason: 'Modified locally since last sync.',
          local,
          remote,
          baseSha256: base,
        });
      } else if (!localChanged && remoteChanged) {
        plan.push({
          action: 'download',
          relativePath: cleanRel,
          docId: local.docId,
          reason: 'Updated remotely since last sync.',
          local,
          remote,
          baseSha256: base,
        });
      } else {
        plan.push({
          action: 'conflict',
          relativePath: cleanRel,
          docId: local.docId,
          reason: 'Both local and remote versions changed since last sync.',
          local,
          remote,
          baseSha256: base,
        });
      }
      continue;
    }

    // Without a shared SHA-256 base: check ETag stability vs manifest if possible
    const manifestEntry = params.manifest[cleanRel];
    if (manifestEntry && remote.etag && manifestEntry.lastRemoteEtag === remote.etag) {
      if (constantTimeHexEqual(local.sha256, manifestEntry.baseSha256)) {
        plan.push({
          action: 'noop',
          relativePath: cleanRel,
          docId: local.docId,
          reason: 'Up to date (matching local SHA-256 & remote ETag).',
          local,
          remote,
          baseSha256: base,
        });
      } else {
        plan.push({
          action: 'upload',
          relativePath: cleanRel,
          docId: local.docId,
          reason: 'Modified locally; remote ETag unchanged.',
          local,
          remote,
          baseSha256: base,
        });
      }
      continue;
    }

    // Conservative safety rule: unknown remote content + differing local state => conflict!
    plan.push({
      action: 'conflict',
      relativePath: cleanRel,
      docId: local.docId,
      reason: remoteHashKnown
        ? 'Local and remote files differ without a common synced base.'
        : 'Remote file has no verified SHA-256 match yet; confirm which copy to keep.',
      local,
      remote,
      baseSha256: base,
    });
  }

  return plan;
}

export interface SyncExecutionCallbacks {
  readonly onSaveDownloadedFile: (params: {
    relativePath: string;
    bytes: Uint8Array;
    sha256: string;
    modifiedAt: number;
    existingDocId?: string;
    asConflictCopy?: boolean;
  }) => Promise<{ docId: string; name: string }>;
  readonly onStateCheckpoint?: (state: SyncPersistedState) => Promise<void> | void;
  readonly onStatus?: (snapshot: SyncStatusSnapshot) => void;
}

export interface RunSyncResult {
  readonly ok: boolean;
  readonly cancelled: boolean;
  readonly state: SyncPersistedState;
  readonly status: SyncStatusSnapshot;
  readonly error?: string;
}

/**
 * Executes a full sync run with:
 * - Explicit upload authorization check
 * - Forbidden file blocking (AI models / Digital IDs / vaults)
 * - Write-ahead journal checkpointing for interrupted-sync recovery
 * - SHA-256 integrity verification on downloads
 * - Conditional `If-Match` upload checks converting races into conflicts
 */
export async function executeDocumentSync(params: {
  state: SyncPersistedState;
  provider: SyncProviderAdapter;
  localDocs: readonly LocalSyncDocument[];
  callbacks: SyncExecutionCallbacks;
  /** Must be true before ANY upload leaves the device. */
  explicitUploadAuthorization: boolean;
  signal?: AbortSignal;
}): Promise<RunSyncResult> {
  const { provider, callbacks, signal } = params;
  let state: { -readonly [K in keyof SyncPersistedState]: SyncPersistedState[K] } = {
    ...params.state,
    manifest: { ...params.state.manifest },
    conflicts: [...params.state.conflicts],
    journal: [...params.state.journal],
    versions: [...params.state.versions],
    activityLog: [...params.state.activityLog],
  };

  if (!state.config.enabled) {
    const status: SyncStatusSnapshot = {
      state: 'idle',
      providerId: null,
      folderPath: state.config.folderPath,
      lastSyncAt: state.lastSyncAt,
      uploadedCount: 0,
      downloadedCount: 0,
      skippedCount: 0,
      conflictCount: state.conflicts.length,
      pendingJournalCount: state.journal.filter((j) => j.status === 'pending').length,
      progressCurrent: 0,
      progressTotal: 0,
      message: 'Local-only mode is active. Synchronization is disabled.',
    };
    return { ok: false, cancelled: false, state, status, error: status.message };
  }

  let uploadedCount = 0;
  let downloadedCount = 0;
  let skippedCount = 0;
  let newConflicts = 0;

  const emitStatus = (
    runState: SyncStatusSnapshot['state'],
    message: string,
    progressCurrent: number,
    progressTotal: number
  ): SyncStatusSnapshot => {
    const snap: SyncStatusSnapshot = {
      state: runState,
      providerId: provider.id,
      folderPath: state.config.folderPath,
      lastSyncAt: state.lastSyncAt,
      uploadedCount,
      downloadedCount,
      skippedCount,
      conflictCount: state.conflicts.length,
      pendingJournalCount: state.journal.filter((j) => j.status === 'pending').length,
      progressCurrent,
      progressTotal,
      message: redactAuthSecrets(message),
    };
    callbacks.onStatus?.(snap);
    return snap;
  };

  emitStatus('scanning', `Listing "${state.config.folderPath}" on ${provider.displayName}…`, 0, 0);

  let remoteFiles: RemoteFileEntry[];
  try {
    remoteFiles = await provider.listFiles(state.config.folderPath, signal);
  } catch (err) {
    const msg = redactAuthSecrets(err instanceof Error ? err.message : 'Failed to list remote folder.');
    state.activityLog = appendLog(state.activityLog, 'error', `Scan failed: ${msg}`);
    await callbacks.onStateCheckpoint?.(state);
    const status = emitStatus(signal?.aborted ? 'cancelled' : 'error', msg, 0, 0);
    return { ok: false, cancelled: Boolean(signal?.aborted), state, status, error: msg };
  }

  const plan = planSyncOperations({
    localDocs: params.localDocs,
    remoteFiles,
    manifest: state.manifest,
  });

  const actionable = plan.filter((p) => p.action !== 'noop');
  let processed = 0;

  for (const item of actionable) {
    if (signal?.aborted) {
      state.activityLog = appendLog(state.activityLog, 'warn', 'Sync cancelled by user; pending journal preserved for recovery.');
      await callbacks.onStateCheckpoint?.(state);
      const status = emitStatus('cancelled', 'Sync cancelled. Unfinished operations can be resumed safely.', processed, actionable.length);
      return { ok: false, cancelled: true, state, status, error: 'Sync cancelled.' };
    }

    processed++;

    if (item.action === 'skip-forbidden') {
      skippedCount++;
      state.activityLog = appendLog(state.activityLog, 'warn', item.reason, item.relativePath);
      continue;
    }

    if (item.action === 'conflict' && item.local && item.remote) {
      // Download remote hash if not supplied so conflict screen shows exact SHA-256
      let remoteHash = item.remote.sha256 ?? '';
      let remoteSize = item.remote.size;
      if (!remoteHash) {
        try {
          const dl = await provider.downloadFile(state.config.folderPath, item.relativePath, signal);
          remoteHash = await computeSha256Hex(dl.bytes);
          remoteSize = dl.bytes.byteLength;
        } catch {
          remoteHash = 'unknown';
        }
      }
      if (remoteHash !== 'unknown' && constantTimeHexEqual(item.local.sha256, remoteHash)) {
        state.manifest[item.relativePath] = {
          relativePath: item.relativePath,
          docId: item.local.docId,
          baseSha256: item.local.sha256,
          baseSize: item.local.size,
          lastSyncedAt: Date.now(),
          lastRemoteEtag: item.remote.etag,
        };
        continue;
      }

      const existingIdx = state.conflicts.findIndex((c) => c.relativePath === item.relativePath);
      const conflictObj: SyncConflict = {
        id: `cnf-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`,
        docId: item.local.docId,
        relativePath: item.relativePath,
        localName: item.local.name,
        localSha256: item.local.sha256,
        localSize: item.local.size,
        localModifiedAt: item.local.modifiedAt,
        remoteSha256: remoteHash,
        remoteSize,
        remoteModifiedAt: item.remote.modifiedAt,
        remoteEtag: item.remote.etag,
        baseSha256: item.baseSha256 ?? null,
        reason: item.reason,
        detectedAt: Date.now(),
      };
      if (existingIdx >= 0) state.conflicts[existingIdx] = conflictObj;
      else state.conflicts.push(conflictObj);
      newConflicts++;
      state.activityLog = appendLog(state.activityLog, 'warn', `Conflict detected — awaiting user resolution: ${item.reason}`, item.relativePath);
      await callbacks.onStateCheckpoint?.(state);
      continue;
    }

    if (item.action === 'upload' && item.local) {
      if (!params.explicitUploadAuthorization) {
        skippedCount++;
        state.activityLog = appendLog(
          state.activityLog,
          'warn',
          'Upload blocked: explicit user authorization is required before sending documents.',
          item.relativePath
        );
        continue;
      }

      emitStatus('syncing', `Uploading ${item.relativePath}…`, processed, actionable.length);
      const opId = `op-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
      const journalEntry: SyncJournalEntry = {
        opId,
        direction: 'upload',
        relativePath: item.relativePath,
        docId: item.local.docId,
        expectedSha256: item.local.sha256,
        status: 'pending',
        attempts: 1,
        startedAt: Date.now(),
        updatedAt: Date.now(),
      };
      state.journal = [journalEntry, ...state.journal.filter((j) => j.relativePath !== item.relativePath)];
      await callbacks.onStateCheckpoint?.(state);

      const uploadRes = await provider.uploadFile(state.config.folderPath, item.relativePath, item.local.bytes, {
        expectedEtag: item.remote?.etag ?? state.manifest[item.relativePath]?.lastRemoteEtag,
        sha256: item.local.sha256,
        signal,
      });

      if (!uploadRes.ok) {
        if (uploadRes.conflict) {
          state.conflicts.push({
            id: `cnf-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`,
            docId: item.local.docId,
            relativePath: item.relativePath,
            localName: item.local.name,
            localSha256: item.local.sha256,
            localSize: item.local.size,
            localModifiedAt: item.local.modifiedAt,
            remoteSha256: 'changed-remotely',
            remoteSize: item.remote?.size ?? 0,
            remoteModifiedAt: Date.now(),
            remoteEtag: item.remote?.etag,
            baseSha256: item.baseSha256 ?? null,
            reason: uploadRes.reason,
            detectedAt: Date.now(),
          });
          newConflicts++;
          state.journal = state.journal.filter((j) => j.opId !== opId);
          state.activityLog = appendLog(state.activityLog, 'warn', uploadRes.reason, item.relativePath);
        } else {
          state.journal = state.journal.map((j) =>
            j.opId === opId ? { ...j, status: 'failed', updatedAt: Date.now(), lastError: redactAuthSecrets(uploadRes.reason) } : j
          );
          state.activityLog = appendLog(state.activityLog, 'error', `Upload failed: ${uploadRes.reason}`, item.relativePath);
        }
        await callbacks.onStateCheckpoint?.(state);
        continue;
      }

      uploadedCount++;
      state.manifest[item.relativePath] = {
        relativePath: item.relativePath,
        docId: item.local.docId,
        baseSha256: item.local.sha256,
        baseSize: item.local.size,
        lastSyncedAt: Date.now(),
        lastRemoteEtag: uploadRes.etag,
      };
      state.journal = state.journal.filter((j) => j.opId !== opId);
      state.activityLog = appendLog(state.activityLog, 'info', `Uploaded (${item.local.sha256.slice(0, 8)}…)`, item.relativePath);
      await callbacks.onStateCheckpoint?.(state);
      continue;
    }

    if (item.action === 'download' && item.remote) {
      emitStatus('syncing', `Downloading ${item.relativePath}…`, processed, actionable.length);
      const opId = `op-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
      const journalEntry: SyncJournalEntry = {
        opId,
        direction: 'download',
        relativePath: item.relativePath,
        docId: item.local?.docId,
        expectedSha256: item.remote.sha256,
        status: 'pending',
        attempts: 1,
        startedAt: Date.now(),
        updatedAt: Date.now(),
      };
      state.journal = [journalEntry, ...state.journal.filter((j) => j.relativePath !== item.relativePath)];
      await callbacks.onStateCheckpoint?.(state);

      try {
        const dl = await provider.downloadFile(state.config.folderPath, item.relativePath, signal);
        const actualHash = await computeSha256Hex(dl.bytes);
        if (item.remote.sha256 && !constantTimeHexEqual(actualHash, item.remote.sha256)) {
          throw new Error('SHA-256 integrity mismatch after download. Existing local file preserved.');
        }

        // Preserve local copy as version snapshot before overwriting
        if (item.local) {
          state.versions = recordVersionSnapshot(state.versions, {
            docId: item.local.docId,
            relativePath: item.relativePath,
            sha256: item.local.sha256,
            size: item.local.size,
            createdAt: Date.now(),
            source: 'local-backup',
            bytes: item.local.bytes.slice(),
          });
        }

        const saved = await callbacks.onSaveDownloadedFile({
          relativePath: item.relativePath,
          bytes: dl.bytes,
          sha256: actualHash,
          modifiedAt: dl.modifiedAt ?? item.remote.modifiedAt,
          existingDocId: item.local?.docId,
        });

        downloadedCount++;
        state.manifest[item.relativePath] = {
          relativePath: item.relativePath,
          docId: saved.docId,
          baseSha256: actualHash,
          baseSize: dl.bytes.byteLength,
          lastSyncedAt: Date.now(),
          lastRemoteEtag: dl.etag ?? item.remote.etag,
        };
        state.journal = state.journal.filter((j) => j.opId !== opId);
        state.activityLog = appendLog(state.activityLog, 'info', `Downloaded & verified (${actualHash.slice(0, 8)}…)`, item.relativePath);
      } catch (err) {
        const msg = redactAuthSecrets(err instanceof Error ? err.message : 'Download failed.');
        state.journal = state.journal.map((j) =>
          j.opId === opId ? { ...j, status: 'failed', updatedAt: Date.now(), lastError: msg } : j
        );
        state.activityLog = appendLog(state.activityLog, 'error', `Download failed: ${msg}`, item.relativePath);
      }
      await callbacks.onStateCheckpoint?.(state);
    }
  }

  state.lastSyncAt = Date.now();
  await callbacks.onStateCheckpoint?.(state);

  const hasPending = state.journal.some((j) => j.status === 'failed' || j.status === 'pending');
  const finalState: SyncStatusSnapshot['state'] =
    state.conflicts.length > 0 ? 'conflict' : hasPending ? 'error' : 'completed';

  const summaryMsg =
    state.conflicts.length > 0
      ? `Synced with ${state.conflicts.length} conflict(s) needing your review.`
      : hasPending
        ? `Finished with ${state.journal.length} unfinished transfer(s) ready to retry.`
        : `Sync complete (${uploadedCount} uploaded, ${downloadedCount} downloaded, ${skippedCount} skipped${newConflicts ? `, ${newConflicts} conflict` : ''}).`;

  const status = emitStatus(finalState, summaryMsg, actionable.length, actionable.length);
  return { ok: finalState === 'completed', cancelled: false, state, status };
}

/**
 * Resolves a single sync conflict ONLY after explicit user selection.
 * - `keep-local`: backs up remote snapshot if readable, uploads local bytes.
 * - `keep-remote`: backs up local bytes first, verifies SHA-256, downloads remote.
 * - `keep-both`: keeps local intact, saves remote as collision-safe sibling file.
 */
export async function resolveSyncConflict(params: {
  state: SyncPersistedState;
  conflictId: string;
  choice: SyncResolutionChoice;
  provider: SyncProviderAdapter;
  localDoc: LocalSyncDocument;
  callbacks: SyncExecutionCallbacks;
  explicitUploadAuthorization: boolean;
  signal?: AbortSignal;
}): Promise<{ ok: boolean; state: SyncPersistedState; message: string }> {
  const conflict = params.state.conflicts.find((c) => c.id === params.conflictId);
  if (!conflict) {
    return { ok: false, state: params.state, message: 'Conflict record not found.' };
  }

  const nextState: { -readonly [K in keyof SyncPersistedState]: SyncPersistedState[K] } = {
    ...params.state,
    manifest: { ...params.state.manifest },
    conflicts: [...params.state.conflicts],
    versions: [...params.state.versions],
    activityLog: [...params.state.activityLog],
  };

  if (params.choice === 'keep-local') {
    if (!params.explicitUploadAuthorization) {
      return { ok: false, state: params.state, message: 'Authorize uploads before pushing local version.' };
    }
    try {
      const dlOld = await params.provider.downloadFile(nextState.config.folderPath, conflict.relativePath, params.signal);
      nextState.versions = recordVersionSnapshot(nextState.versions, {
        docId: params.localDoc.docId,
        relativePath: conflict.relativePath,
        sha256: await computeSha256Hex(dlOld.bytes),
        size: dlOld.bytes.byteLength,
        createdAt: Date.now(),
        source: 'remote-backup',
        bytes: dlOld.bytes,
      });
    } catch {
      // Remote backup optional if already deleted.
    }
    const up = await params.provider.uploadFile(
      nextState.config.folderPath,
      conflict.relativePath,
      params.localDoc.bytes,
      { sha256: params.localDoc.sha256, signal: params.signal }
    );
    if (!up.ok) {
      return { ok: false, state: nextState, message: up.reason };
    }
    nextState.manifest[conflict.relativePath] = {
      relativePath: conflict.relativePath,
      docId: params.localDoc.docId,
      baseSha256: params.localDoc.sha256,
      baseSize: params.localDoc.size,
      lastSyncedAt: Date.now(),
      lastRemoteEtag: up.etag,
    };
    nextState.conflicts = nextState.conflicts.filter((c) => c.id !== conflict.id);
    nextState.activityLog = appendLog(nextState.activityLog, 'info', 'Resolved conflict: kept local copy (remote backed up).', conflict.relativePath);
    await params.callbacks.onStateCheckpoint?.(nextState);
    return { ok: true, state: nextState, message: 'Kept local version and updated remote.' };
  }

  // Both `keep-remote` and `keep-both` download and SHA-256 verify remote bytes first
  const dl = await params.provider.downloadFile(nextState.config.folderPath, conflict.relativePath, params.signal);
  const remoteHash = await computeSha256Hex(dl.bytes);
  if (conflict.remoteSha256 !== 'unknown' && conflict.remoteSha256 !== 'changed-remotely' && !constantTimeHexEqual(remoteHash, conflict.remoteSha256)) {
    return { ok: false, state: nextState, message: 'Remote file changed again during resolution. Re-run sync to inspect.' };
  }

  if (params.choice === 'keep-remote') {
    nextState.versions = recordVersionSnapshot(nextState.versions, {
      docId: params.localDoc.docId,
      relativePath: conflict.relativePath,
      sha256: params.localDoc.sha256,
      size: params.localDoc.size,
      createdAt: Date.now(),
      source: 'pre-resolve',
      bytes: params.localDoc.bytes.slice(),
    });
    const saved = await params.callbacks.onSaveDownloadedFile({
      relativePath: conflict.relativePath,
      bytes: dl.bytes,
      sha256: remoteHash,
      modifiedAt: dl.modifiedAt ?? conflict.remoteModifiedAt,
      existingDocId: params.localDoc.docId,
    });
    nextState.manifest[conflict.relativePath] = {
      relativePath: conflict.relativePath,
      docId: saved.docId,
      baseSha256: remoteHash,
      baseSize: dl.bytes.byteLength,
      lastSyncedAt: Date.now(),
      lastRemoteEtag: dl.etag ?? conflict.remoteEtag,
    };
    nextState.conflicts = nextState.conflicts.filter((c) => c.id !== conflict.id);
    nextState.activityLog = appendLog(nextState.activityLog, 'info', 'Resolved conflict: kept remote copy (local backed up in Versions).', conflict.relativePath);
    await params.callbacks.onStateCheckpoint?.(nextState);
    return { ok: true, state: nextState, message: 'Kept remote version; previous local copy saved in Versions.' };
  }

  // `keep-both`
  const siblingPath = buildConflictSiblingPath(conflict.relativePath, Date.now());
  await params.callbacks.onSaveDownloadedFile({
    relativePath: siblingPath,
    bytes: dl.bytes,
    sha256: remoteHash,
    modifiedAt: dl.modifiedAt ?? conflict.remoteModifiedAt,
    asConflictCopy: true,
  });
  nextState.conflicts = nextState.conflicts.filter((c) => c.id !== conflict.id);
  nextState.activityLog = appendLog(nextState.activityLog, 'info', `Resolved conflict: kept both copies (saved ${siblingPath}).`, conflict.relativePath);
  await params.callbacks.onStateCheckpoint?.(nextState);
  return { ok: true, state: nextState, message: `Kept both copies (saved "${siblingPath}").` };
}
