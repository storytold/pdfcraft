import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  ArchiveRestore,
  CheckCircle2,
  Download,
  FolderOpen,
  HardDrive,
  History,
  Lock,
  RotateCcw,
  ShieldCheck,
  Square,
  Trash2,
  Unlock,
  Upload,
  X,
} from 'lucide-react';
import type { AppPreferences, DocAnnotations, DocHistoryEvent, StoredDocMeta } from '../types';
import type { AIInstalledModelRecord } from '../ai/aiModelTypes';
import type { LocalSearchIndex } from '../library/localLibrary';
import { formatBytes } from '../theme';
import {
  loadDocAnnotations,
  loadDocBytes,
  loadHistoryEvents,
  loadSearchIndex,
} from '../lib/storage';
import {
  loadAiModelState,
  loadModelBlob,
  saveAiModelState,
  saveModelBlob,
} from '../ai/aiModelStorageBridge';
import { evaluatePasswordStrength } from '../security/pdfCryptoCore';
import {
  buildRestorePreview,
  createBackupArchive,
  executeSelectiveRestore,
  inspectBackupArchive,
} from '../backup/backupCodec';
import {
  appendBackupActivity,
  deleteLocalBackupArchive,
  downloadBackupBytes,
  loadBackupState,
  loadLocalBackupArchive,
  pickSafLikeBackupDirectory,
  saveBackupState,
  saveLocalBackupArchive,
  upsertJournalEntry,
  writeBackupToDirectoryHandle,
} from '../backup/backupStorageBridge';
import {
  MIN_BACKUP_PASSWORD_LENGTH,
  createDefaultBackupPersistedState,
  createDefaultBackupScope,
  type BackupInputDocument,
  type BackupInputModel,
  type BackupInspectionResult,
  type BackupPersistedState,
  type BackupProgress,
  type BackupScopeSelection,
  type RestoreConflictAction,
  type RestorePreviewReport,
} from '../backup/backupTypes';

type BackupTab = 'create' | 'restore' | 'versions' | 'recovery';

interface BackupRecoveryModalProps {
  open: boolean;
  onClose: () => void;
  docs: readonly StoredDocMeta[];
  prefs: AppPreferences;
  onSaveRestoredDocument: (params: {
    fileName: string;
    bytes: Uint8Array;
    existingDocId?: string;
    annotations?: DocAnnotations;
  }) => Promise<{ docId: string; name: string }>;
  onMergeLibraryMetadata: (params: {
    docsMeta: StoredDocMeta[];
    history: DocHistoryEvent[];
    searchIndex: LocalSearchIndex;
  }) => Promise<void> | void;
  onRestorePreferences: (prefs: AppPreferences) => void;
  onToast?: (msg: string) => void;
}

export function BackupRecoveryModal({
  open,
  onClose,
  docs,
  prefs,
  onSaveRestoredDocument,
  onMergeLibraryMetadata,
  onRestorePreferences,
  onToast,
}: BackupRecoveryModalProps) {
  const [tab, setTab] = useState<BackupTab>('create');
  const [backupState, setBackupState] = useState<BackupPersistedState>(() =>
    createDefaultBackupPersistedState()
  );
  const [installedModels, setInstalledModels] = useState<AIInstalledModelRecord[]>([]);
  const dirHandleRef = useRef<FileSystemDirectoryHandle | null>(null);

  // Create backup draft state
  const [label, setLabel] = useState('PdfCraft Library Backup');
  const [scopes, setScopes] = useState<BackupScopeSelection>(() => createDefaultBackupScope());
  const [selectedModelIds, setSelectedModelIds] = useState<string[]>([]);
  const [encrypt, setEncrypt] = useState(true);
  const [password, setPassword] = useState('');
  const [confirmPassword, setConfirmPassword] = useState('');
  const [alsoDownload, setAlsoDownload] = useState(false);

  // Restore state
  const [restoreBytes, setRestoreBytes] = useState<Uint8Array | null>(null);
  const [restoreFileName, setRestoreFileName] = useState<string>('');
  const [restorePassword, setRestorePassword] = useState('');
  const [inspection, setInspection] = useState<BackupInspectionResult | null>(null);
  const [preview, setPreview] = useState<RestorePreviewReport | null>(null);
  const [selectedKeys, setSelectedKeys] = useState<Record<string, boolean>>({});
  const [conflictActions, setConflictActions] = useState<Record<string, RestoreConflictAction>>({});
  const [explicitOverwriteConfirmed, setExplicitOverwriteConfirmed] = useState(false);
  const [restoreSummary, setRestoreSummary] = useState<string | null>(null);

  // Version delete inline confirmation
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  // Progress / alerts
  const [running, setRunning] = useState(false);
  const [progress, setProgress] = useState<BackupProgress | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const abortRef = useRef<AbortController | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const activeDocs = useMemo(() => docs.filter((d) => !d.deletedAt), [docs]);
  const pwStrength = useMemo(() => evaluatePasswordStrength(password), [password]);

  useEffect(() => {
    if (!open) {
      setPassword('');
      setConfirmPassword('');
      setRestorePassword('');
      setErrorMsg(null);
      setStatusMsg(null);
      return;
    }
    let alive = true;
    Promise.all([loadBackupState(), loadAiModelState()]).then(([st, modelSt]) => {
      if (!alive) return;
      setBackupState(st);
      setInstalledModels(modelSt.models);
    });
    return () => {
      alive = false;
    };
  }, [open]);

  // Capture-phase Escape handler matching SyncManagerModal
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        abortRef.current?.abort();
        onClose();
      }
    };
    document.addEventListener('keydown', onKey, true);
    return () => document.removeEventListener('keydown', onKey, true);
  }, [open, onClose]);

  const persist = useCallback(async (next: BackupPersistedState) => {
    setBackupState(next);
    await saveBackupState(next);
  }, []);

  const incompleteJournal = useMemo(
    () => backupState.journal.filter((j) => j.status === 'in_progress' || j.status === 'cancelled' || j.status === 'failed'),
    [backupState.journal]
  );

  const anyReplaceSelected = useMemo(() => {
    if (!preview) return false;
    return preview.items.some(
      (item) => selectedKeys[item.key] && item.hasConflict && conflictActions[item.key] === 'replace'
    );
  }, [preview, selectedKeys, conflictActions]);

  const handlePickDestination = async () => {
    setErrorMsg(null);
    const res = await pickSafLikeBackupDirectory();
    dirHandleRef.current = res.handle ?? null;
    await persist({
      ...backupState,
      destination: res.record,
      activityLog: appendBackupActivity(
        backupState.activityLog,
        res.error ? 'warn' : 'info',
        `Backup destination set to "${res.record.label}" (${res.record.permissionState}).`
      ),
    });
    if (res.error) setErrorMsg(res.error);
    else onToast?.(`Destination: ${res.record.label}`);
  };

  const handleUseLocalVault = async () => {
    dirHandleRef.current = null;
    setErrorMsg(null);
    await persist({
      ...backupState,
      destination: {
        id: 'local-vault',
        label: 'Local Backup Vault (Device / Browser)',
        kind: 'local_vault',
        permissionState: 'granted',
        lastVerifiedAt: Date.now(),
      },
      activityLog: appendBackupActivity(
        backupState.activityLog,
        'info',
        'Backup destination set to Local Backup Vault.'
      ),
    });
  };

  const handleCreateBackup = async () => {
    if (running) return;
    setErrorMsg(null);
    setStatusMsg(null);

    if (encrypt) {
      if (password.length < MIN_BACKUP_PASSWORD_LENGTH) {
        setErrorMsg(`Enter a backup password of at least ${MIN_BACKUP_PASSWORD_LENGTH} characters (or uncheck encryption).`);
        return;
      }
      if (password !== confirmPassword) {
        setErrorMsg('Backup password and confirmation do not match.');
        return;
      }
    }

    const ctrl = new AbortController();
    abortRef.current = ctrl;
    setRunning(true);
    let workingState = backupState;

    try {
      const backupDocs: BackupInputDocument[] = [];
      if (scopes.includeDocuments) {
        for (const meta of activeDocs) {
          if (ctrl.signal.aborted) throw new Error('Backup cancelled.');
          const bytes = await loadDocBytes(meta.id);
          if (!bytes) continue;
          const annotations = scopes.includeDocumentMetadata ? await loadDocAnnotations(meta.id) : undefined;
          backupDocs.push({ meta, bytes, annotations });
        }
      }

      const backupModels: BackupInputModel[] = [];
      if (scopes.includeModelMetadata) {
        const chosen = selectedModelIds.length > 0 ? new Set(selectedModelIds) : null;
        for (const rec of installedModels) {
          if (ctrl.signal.aborted) throw new Error('Backup cancelled.');
          if (chosen && !chosen.has(rec.id)) continue;
          const modelBytes = scopes.includeModelFiles ? await loadModelBlob(rec.storageKey) : null;
          backupModels.push({ record: rec, bytes: modelBytes });
        }
      }

      const prevVersion = backupState.versions[0]
        ? { backupId: backupState.versions[0].backupId, versionNumber: backupState.versions[0].versionNumber }
        : undefined;

      const history = scopes.includeDocumentMetadata ? loadHistoryEvents() : undefined;
      const searchIndex = scopes.includeDocumentMetadata ? loadSearchIndex() : undefined;

      const result = await createBackupArchive({
        label,
        destination: backupState.destination,
        scopes: {
          ...scopes,
          selectedModelIds: scopes.includeModelMetadata && selectedModelIds.length > 0 ? selectedModelIds : undefined,
        },
        encrypted: encrypt,
        password: encrypt ? password : undefined,
        previousVersion: prevVersion,
        documents: backupDocs,
        allDocsMeta: activeDocs,
        history,
        searchIndex,
        preferences: scopes.includeSettings ? prefs : undefined,
        models: backupModels,
        signal: ctrl.signal,
        onProgress: (p) => setProgress(p),
        onJournalCheckpoint: async (entry) => {
          workingState = { ...workingState, journal: upsertJournalEntry(workingState.journal, entry) };
          await persist(workingState);
        },
      });

      // Persist backup in local vault for quick restore preview / version management
      await saveLocalBackupArchive(result.versionRecord.backupId, result.backupBytes);

      if (dirHandleRef.current && backupState.destination.kind === 'web_file_picker') {
        await writeBackupToDirectoryHandle(dirHandleRef.current, result.fileName, result.backupBytes);
      } else if (alsoDownload || backupState.destination.kind === 'download') {
        downloadBackupBytes(result.backupBytes, result.fileName);
      }

      const maxRetained = Math.max(1, workingState.maxVersionsRetained);
      const combinedVersions = [result.versionRecord, ...workingState.versions];
      const nextVersions = combinedVersions.slice(0, maxRetained);
      const evictedVersions = combinedVersions.slice(maxRetained);
      for (const evicted of evictedVersions) {
        await deleteLocalBackupArchive(evicted.backupId);
      }
      workingState = {
        ...workingState,
        versions: nextVersions,
        journal: upsertJournalEntry(workingState.journal, result.journalEntry),
        activityLog: appendBackupActivity(
          workingState.activityLog,
          'info',
          `Created backup v${result.versionRecord.versionNumber} (${result.versionRecord.encrypted ? 'AES-256-GCM' : 'unencrypted'}, ${result.versionRecord.documentCount} doc(s)).`,
          result.fileName
        ),
      };
      await persist(workingState);

      setPassword('');
      setConfirmPassword('');
      const msg = `Backup v${result.versionRecord.versionNumber} saved (${formatBytes(result.versionRecord.bytesLength)}, SHA-256 verified).`;
      setStatusMsg(msg);
      onToast?.(msg);
    } catch (err) {
      if (!ctrl.signal.aborted) {
        const msg = err instanceof Error ? err.message : 'Backup failed.';
        setErrorMsg(msg);
        await persist({
          ...workingState,
          activityLog: appendBackupActivity(workingState.activityLog, 'error', `Backup error: ${msg}`),
        });
      }
    } finally {
      setRunning(false);
      abortRef.current = null;
    }
  };

  const runInspect = useCallback(
    async (bytes: Uint8Array, name: string, pass?: string) => {
      setErrorMsg(null);
      setRestoreSummary(null);
      const res = await inspectBackupArchive(bytes, { password: pass });
      setInspection(res);
      setRestoreBytes(bytes);
      setRestoreFileName(name);

      if (res.needsPassword && res.error) {
        setPreview(null);
        setErrorMsg(res.error);
        return;
      }
      if (!res.ok) {
        setPreview(null);
        setErrorMsg(res.error ?? 'Backup could not be verified.');
        return;
      }

      const rep = buildRestorePreview(res, activeDocs, installedModels, Boolean(prefs.author || prefs.collections.length));
      setPreview(rep);
      const nextSel: Record<string, boolean> = {};
      const nextAct: Record<string, RestoreConflictAction> = {};
      for (const item of rep.items) {
        nextSel[item.key] = item.selectedByDefault;
        nextAct[item.key] = item.defaultConflictAction;
      }
      setSelectedKeys(nextSel);
      setConflictActions(nextAct);
      setExplicitOverwriteConfirmed(false);
    },
    [activeDocs, installedModels, prefs.author, prefs.collections.length]
  );

  const handleLoadBackupFile = async (file: File) => {
    const arr = new Uint8Array(await file.arrayBuffer());
    setRestorePassword('');
    await runInspect(arr, file.name);
  };

  const handleLoadFromVault = async (backupId: string, labelName: string) => {
    const bytes = await loadLocalBackupArchive(backupId);
    if (!bytes) {
      setErrorMsg('Local backup archive bytes are unavailable for this version.');
      return;
    }
    setTab('restore');
    setRestorePassword('');
    await runInspect(bytes, labelName);
  };

  const handleExecuteRestore = async () => {
    if (!inspection || !preview || running) return;
    setErrorMsg(null);
    setRestoreSummary(null);

    const plan = preview.items
      .filter((item) => selectedKeys[item.key] && !item.corrupted)
      .map((item) => ({
        key: item.key,
        conflictAction: item.hasConflict ? (conflictActions[item.key] ?? item.defaultConflictAction) : 'keep-both',
      }));

    if (plan.length === 0) {
      setErrorMsg('Select at least one healthy item to restore.');
      return;
    }
    if (anyReplaceSelected && !explicitOverwriteConfirmed) {
      setErrorMsg('Check the overwrite confirmation box before replacing existing items.');
      return;
    }

    const ctrl = new AbortController();
    abortRef.current = ctrl;
    setRunning(true);
    let workingState = backupState;

    try {
      const modelState = await loadAiModelState();
      const res = await executeSelectiveRestore({
        inspection,
        plan,
        explicitOverwriteConfirmed,
        signal: ctrl.signal,
        callbacks: {
          getExistingDocs: () => activeDocs,
          getExistingModels: () => modelState.models,
          saveDocument: onSaveRestoredDocument,
          mergeLibraryMetadata: onMergeLibraryMetadata,
          savePreferences: async (restoredPrefs) => {
            onRestorePreferences(restoredPrefs);
          },
          saveModelMetadata: async (rec, replace) => {
            const current = await loadAiModelState();
            const filtered = replace ? current.models.filter((m) => m.id !== rec.id) : current.models;
            if (!replace && current.models.some((m) => m.id === rec.id)) return;
            await saveAiModelState({ ...current, models: [rec, ...filtered] });
            setInstalledModels([rec, ...filtered]);
          },
          saveModelFile: async (rec, bytes) => {
            await saveModelBlob(rec.storageKey, bytes);
          },
          onJournalCheckpoint: async (entry) => {
            workingState = { ...workingState, journal: upsertJournalEntry(workingState.journal, entry) };
            await persist(workingState);
          },
          onProgress: (p) => setProgress(p),
        },
      });

      workingState = {
        ...workingState,
        journal: upsertJournalEntry(workingState.journal, res.journalEntry),
        activityLog: appendBackupActivity(
          workingState.activityLog,
          res.ok ? 'info' : 'warn',
          res.message,
          restoreFileName
        ),
      };
      await persist(workingState);
      setRestoreSummary(res.message);
      setRestorePassword('');
      onToast?.(res.message);
    } catch (err) {
      if (!ctrl.signal.aborted) {
        const msg = err instanceof Error ? err.message : 'Restore failed.';
        setErrorMsg(msg);
      }
    } finally {
      setRunning(false);
      abortRef.current = null;
    }
  };

  const handleDeleteVersion = async (backupId: string) => {
    await deleteLocalBackupArchive(backupId);
    await persist({
      ...backupState,
      versions: backupState.versions.filter((v) => v.backupId !== backupId),
      activityLog: appendBackupActivity(backupState.activityLog, 'info', 'Removed local backup archive version.'),
    });
    setConfirmDeleteId(null);
    onToast?.('Backup version removed');
  };

  if (!open) return null;

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Backup and Recovery"
      className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-0 sm:p-4"
    >
      <div className="flex h-full w-full max-w-4xl flex-col overflow-hidden bg-[var(--pc-surface)] shadow-2xl sm:h-[88vh] sm:rounded-3xl sm:border sm:border-[var(--pc-divider)]">
        {/* Header */}
        <header className="flex shrink-0 items-center justify-between border-b border-[var(--pc-divider)] px-4 py-3.5 sm:px-6">
          <div className="flex min-w-0 items-center gap-3">
            <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]">
              <ArchiveRestore size={20} />
            </div>
            <div className="min-w-0">
              <h2 className="truncate text-[17px] font-semibold text-[var(--pc-label)]">
                Backup &amp; Recovery
              </h2>
              <p className="truncate text-[12px] text-[var(--pc-text-secondary)]">
                Encrypted local archives · Zero PdfCraft cloud · Non-destructive restore
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={() => {
              abortRef.current?.abort();
              onClose();
            }}
            aria-label="Close backup and recovery"
            className="flex h-10 w-10 shrink-0 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <X size={20} />
          </button>
        </header>

        {/* Tabs */}
        <nav
          role="tablist"
          className="no-scrollbar flex shrink-0 gap-1 overflow-x-auto border-b border-[var(--pc-divider)] px-4 py-2 sm:px-6"
        >
          {(
            [
              { id: 'create', label: 'Backup' },
              { id: 'restore', label: 'Restore' },
              { id: 'versions', label: 'Versions', badge: backupState.versions.length || undefined },
              { id: 'recovery', label: 'Recovery', badge: incompleteJournal.length || undefined, warn: incompleteJournal.length > 0 },
            ] as Array<{ id: BackupTab; label: string; badge?: number; warn?: boolean }>
          ).map((t) => {
            const active = tab === t.id;
            return (
              <button
                key={t.id}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => {
                  setTab(t.id);
                  setErrorMsg(null);
                }}
                className={`flex min-h-[38px] shrink-0 items-center gap-1.5 rounded-full px-3 text-[13px] font-medium transition-colors sm:px-3.5 ${
                  active
                    ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                    : 'text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface-raised)]'
                }`}
              >
                <span>{t.label}</span>
                {t.badge ? (
                  <span
                    className={`rounded-full px-1.5 py-0.5 text-[10.5px] font-semibold ${
                      t.warn ? 'bg-amber-600 text-white' : 'bg-[var(--pc-surface-raised)] text-[var(--pc-text-secondary)]'
                    }`}
                  >
                    {t.badge}
                  </span>
                ) : null}
              </button>
            );
          })}
        </nav>

        {/* Body */}
        <div className="min-h-0 flex-1 overflow-y-auto px-4 py-5 sm:px-6">
          {errorMsg && (
            <div
              role="alert"
              className="mb-4 flex items-start gap-2 rounded-2xl border border-red-300 bg-red-50 px-3.5 py-3 text-[12.5px] text-red-900 dark:border-red-900 dark:bg-red-950/50 dark:text-red-200"
            >
              <AlertTriangle size={16} className="mt-0.5 shrink-0" />
              <span>{errorMsg}</span>
            </div>
          )}

          {incompleteJournal.length > 0 && tab !== 'recovery' && (
            <div className="mb-4 flex flex-col gap-2 rounded-2xl border border-amber-300 bg-amber-50 p-3.5 text-[12.5px] text-amber-950 dark:border-amber-800 dark:bg-amber-950/40 dark:text-amber-100 sm:flex-row sm:items-center sm:justify-between">
              <div className="flex items-start gap-2">
                <RotateCcw size={16} className="mt-0.5 shrink-0 text-amber-600" />
                <span>
                  {incompleteJournal.length} interrupted backup/restore operation(s) recorded. Existing documents were preserved.
                </span>
              </div>
              <button
                type="button"
                onClick={() => setTab('recovery')}
                className="min-h-[32px] shrink-0 rounded-full bg-amber-600 px-3 text-[12px] font-semibold text-white"
              >
                Review recovery
              </button>
            </div>
          )}

          {/* TAB: CREATE BACKUP */}
          {tab === 'create' && (
            <div className="space-y-4">
              {/* Destination */}
              <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-4">
                <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
                  <div className="flex items-start gap-3">
                    <HardDrive size={20} className="mt-0.5 shrink-0 text-[var(--pc-accent)]" />
                    <div>
                      <p className="text-[14px] font-semibold text-[var(--pc-label)]">
                        Destination: {backupState.destination.label}
                      </p>
                      <p className="mt-0.5 text-[12px] text-[var(--pc-text-secondary)]">
                        Permission: <span className="font-medium capitalize">{backupState.destination.permissionState}</span> · Next version: v{(backupState.versions[0]?.versionNumber ?? 0) + 1}
                      </p>
                    </div>
                  </div>
                  <div className="flex flex-wrap gap-2">
                    <button
                      type="button"
                      onClick={() => void handlePickDestination()}
                      className="flex min-h-[36px] items-center gap-1.5 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3.5 text-[12.5px] font-medium text-[var(--pc-text)]"
                    >
                      <FolderOpen size={14} />
                      <span>Choose folder (SAF)</span>
                    </button>
                    {backupState.destination.kind !== 'local_vault' && (
                      <button
                        type="button"
                        onClick={() => void handleUseLocalVault()}
                        className="min-h-[36px] rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3.5 text-[12.5px] font-medium text-[var(--pc-text-secondary)]"
                      >
                        Use local vault
                      </button>
                    )}
                  </div>
                </div>
              </div>

              {/* Label */}
              <div>
                <label htmlFor="backup-label" className="block text-[12.5px] font-medium text-[var(--pc-text)]">
                  Backup label
                </label>
                <input
                  id="backup-label"
                  type="text"
                  value={label}
                  onChange={(e) => setLabel(e.target.value)}
                  className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13.5px] text-[var(--pc-text)]"
                />
              </div>

              {/* Scopes */}
              <div className="space-y-2 rounded-2xl border border-[var(--pc-divider)] p-4">
                <h3 className="text-[13.5px] font-semibold text-[var(--pc-label)]">What to include</h3>
                <label className="flex cursor-pointer items-center gap-2.5 text-[13px] text-[var(--pc-text)]">
                  <input
                    type="checkbox"
                    checked={scopes.includeDocuments}
                    onChange={(e) => setScopes((s) => ({ ...s, includeDocuments: e.target.checked }))}
                    className="h-4 w-4 accent-[var(--pc-accent)]"
                  />
                  <span>Documents ({activeDocs.length} active file{activeDocs.length === 1 ? '' : 's'})</span>
                </label>
                <label className="flex cursor-pointer items-center gap-2.5 text-[13px] text-[var(--pc-text)]">
                  <input
                    type="checkbox"
                    checked={scopes.includeDocumentMetadata}
                    onChange={(e) => setScopes((s) => ({ ...s, includeDocumentMetadata: e.target.checked }))}
                    className="h-4 w-4 accent-[var(--pc-accent)]"
                  />
                  <span>Document metadata, annotations, collections, tags &amp; history</span>
                </label>
                <label className="flex cursor-pointer items-center gap-2.5 text-[13px] text-[var(--pc-text)]">
                  <input
                    type="checkbox"
                    checked={scopes.includeSettings}
                    onChange={(e) => setScopes((s) => ({ ...s, includeSettings: e.target.checked }))}
                    className="h-4 w-4 accent-[var(--pc-accent)]"
                  />
                  <span>User settings &amp; reading preferences</span>
                </label>
                <label className="flex cursor-pointer items-center gap-2.5 text-[13px] text-[var(--pc-text)]">
                  <input
                    type="checkbox"
                    checked={scopes.includeModelMetadata}
                    onChange={(e) =>
                      setScopes((s) => ({
                        ...s,
                        includeModelMetadata: e.target.checked,
                        includeModelFiles: e.target.checked ? s.includeModelFiles : false,
                      }))
                    }
                    className="h-4 w-4 accent-[var(--pc-accent)]"
                  />
                  <span>User-selected AI model metadata ({installedModels.length} installed)</span>
                </label>

                {scopes.includeModelMetadata && installedModels.length > 0 && (
                  <div className="ml-6 space-y-1.5 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3 text-[12px]">
                    <p className="font-medium text-[var(--pc-text-secondary)]">Select models (all if none specifically checked):</p>
                    {installedModels.map((m) => {
                      const checked = selectedModelIds.includes(m.id);
                      return (
                        <label key={m.id} className="flex cursor-pointer items-center gap-2 text-[var(--pc-text)]">
                          <input
                            type="checkbox"
                            checked={checked}
                            onChange={(e) =>
                              setSelectedModelIds((prev) =>
                                e.target.checked ? [...prev, m.id] : prev.filter((id) => id !== m.id)
                              )
                            }
                            className="h-3.5 w-3.5 accent-[var(--pc-accent)]"
                          />
                          <span>{m.displayName} ({formatBytes(m.fileSizeBytes)})</span>
                        </label>
                      );
                    })}
                  </div>
                )}

                <label className={`flex items-start gap-2.5 text-[13px] ${scopes.includeModelMetadata ? 'cursor-pointer text-[var(--pc-text)]' : 'opacity-50'}`}>
                  <input
                    type="checkbox"
                    disabled={!scopes.includeModelMetadata}
                    checked={scopes.includeModelFiles}
                    onChange={(e) => setScopes((s) => ({ ...s, includeModelFiles: e.target.checked }))}
                    className="mt-0.5 h-4 w-4 accent-[var(--pc-accent)]"
                  />
                  <span>
                    <strong className="font-medium">Optional: include AI model weight files</strong>
                    <span className="block text-[11.5px] text-[var(--pc-text-secondary)]">
                      Explicit opt-in only. Model weights are large and stay excluded unless requested. Private keys &amp; Digital IDs are always excluded.
                    </span>
                  </span>
                </label>
              </div>

              {/* Encryption */}
              <div className="space-y-3 rounded-2xl border border-[var(--pc-divider)] p-4">
                <label className="flex cursor-pointer items-center justify-between gap-3">
                  <span className="flex items-center gap-2 text-[13.5px] font-semibold text-[var(--pc-label)]">
                    {encrypt ? <Lock size={16} className="text-[var(--pc-accent)]" /> : <Unlock size={16} className="text-amber-600" />}
                    <span>Encrypt backup (AES-256-GCM + PBKDF2-SHA256)</span>
                  </span>
                  <input
                    type="checkbox"
                    checked={encrypt}
                    onChange={(e) => setEncrypt(e.target.checked)}
                    className="h-4 w-4 accent-[var(--pc-accent)]"
                  />
                </label>
                {encrypt ? (
                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                    <div>
                      <label htmlFor="backup-password" className="block text-[12px] font-medium text-[var(--pc-text)]">
                        Passphrase (min {MIN_BACKUP_PASSWORD_LENGTH} chars, never stored)
                      </label>
                      <input
                        id="backup-password"
                        type="password"
                        value={password}
                        onChange={(e) => setPassword(e.target.value)}
                        autoComplete="new-password"
                        className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]"
                      />
                      {password && (
                        <p className="mt-1 text-[11px] text-[var(--pc-text-secondary)]">
                          Strength: <span className="font-semibold">{pwStrength.label}</span>
                        </p>
                      )}
                    </div>
                    <div>
                      <label htmlFor="backup-password-confirm" className="block text-[12px] font-medium text-[var(--pc-text)]">
                        Confirm passphrase
                      </label>
                      <input
                        id="backup-password-confirm"
                        type="password"
                        value={confirmPassword}
                        onChange={(e) => setConfirmPassword(e.target.value)}
                        autoComplete="new-password"
                        className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]"
                      />
                    </div>
                  </div>
                ) : (
                  <p className="text-[12px] text-amber-700 dark:text-amber-300">
                    Unencrypted backups still include SHA-256 integrity checks, but anyone with the file can read your documents.
                  </p>
                )}
              </div>

              <label className="flex cursor-pointer items-center gap-2 text-[12.5px] text-[var(--pc-text-secondary)]">
                <input
                  type="checkbox"
                  checked={alsoDownload}
                  onChange={(e) => setAlsoDownload(e.target.checked)}
                  className="h-4 w-4 accent-[var(--pc-accent)]"
                />
                <span>Also download a portable <code>.pcbak</code> copy to device storage</span>
              </label>

              {progress && running && (
                <div className="rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3.5 py-2.5 text-[12px]">
                  <p className="font-medium text-[var(--pc-label)]">{progress.message}</p>
                  <div className="mt-1.5 h-1.5 w-full overflow-hidden rounded-full bg-[var(--pc-divider)]">
                    <div
                      className="h-full bg-[var(--pc-accent)] transition-all"
                      style={{ width: `${progress.total > 0 ? Math.min(100, Math.round((progress.current / progress.total) * 100)) : 0}%` }}
                    />
                  </div>
                </div>
              )}

              {statusMsg && (
                <div className="flex items-center gap-2 rounded-2xl border border-emerald-300 bg-emerald-50 px-3.5 py-3 text-[12.5px] text-emerald-900 dark:border-emerald-900 dark:bg-emerald-950/40 dark:text-emerald-200">
                  <CheckCircle2 size={16} className="shrink-0" />
                  <span>{statusMsg}</span>
                </div>
              )}

              <div className="flex flex-wrap items-center gap-2.5">
                <button
                  type="button"
                  disabled={running}
                  onClick={() => void handleCreateBackup()}
                  className="flex min-h-[42px] items-center gap-2 rounded-full bg-[var(--pc-accent)] px-5 text-[13.5px] font-semibold text-white disabled:opacity-50"
                >
                  <ArchiveRestore size={16} />
                  <span>{running ? 'Creating backup…' : 'Create backup'}</span>
                </button>
                {running && (
                  <button
                    type="button"
                    onClick={() => abortRef.current?.abort()}
                    className="flex min-h-[42px] items-center gap-1.5 rounded-full border border-[var(--pc-divider)] px-4 text-[13px] font-medium text-[var(--pc-text)]"
                  >
                    <Square size={14} />
                    <span>Cancel</span>
                  </button>
                )}
              </div>
            </div>
          )}

          {/* TAB: RESTORE */}
          {tab === 'restore' && (
            <div className="space-y-4">
              <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-dashed border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-4">
                <div>
                  <p className="text-[13.5px] font-semibold text-[var(--pc-label)]">
                    {restoreFileName ? `Selected: ${restoreFileName}` : 'Load a PdfCraft backup (.pcbak)'}
                  </p>
                  <p className="mt-0.5 text-[12px] text-[var(--pc-text-secondary)]">
                    Pick a backup file from your device or choose a saved version in the Versions tab.
                  </p>
                </div>
                <input
                  ref={fileInputRef}
                  type="file"
                  accept=".pcbak,application/octet-stream"
                  className="hidden"
                  onChange={(e) => {
                    const f = e.target.files?.[0];
                    if (f) void handleLoadBackupFile(f);
                    e.target.value = '';
                  }}
                />
                <button
                  type="button"
                  onClick={() => fileInputRef.current?.click()}
                  className="flex min-h-[38px] items-center gap-1.5 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 text-[12.5px] font-semibold text-[var(--pc-accent)]"
                >
                  <Upload size={15} />
                  <span>Choose .pcbak file</span>
                </button>
              </div>

              {inspection?.needsPassword && restoreBytes && (
                <div className="space-y-2 rounded-2xl border border-[var(--pc-divider)] p-4">
                  <label htmlFor="restore-password" className="block text-[13px] font-semibold text-[var(--pc-label)]">
                    Enter backup passphrase to decrypt &amp; preview
                  </label>
                  <div className="flex flex-col gap-2 sm:flex-row">
                    <input
                      id="restore-password"
                      type="password"
                      value={restorePassword}
                      onChange={(e) => setRestorePassword(e.target.value)}
                      placeholder="Backup passphrase"
                      className="h-10 flex-1 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13.5px]"
                    />
                    <button
                      type="button"
                      onClick={() => void runInspect(restoreBytes, restoreFileName, restorePassword)}
                      className="min-h-[40px] rounded-full bg-[var(--pc-accent)] px-5 text-[13px] font-semibold text-white"
                    >
                      Decrypt &amp; preview
                    </button>
                  </div>
                </div>
              )}

              {preview && (
                <div className="space-y-4">
                  {/* Integrity banner */}
                  <div
                    className={`flex items-start gap-2.5 rounded-2xl border p-3.5 text-[12.5px] ${
                      preview.integrityStatus === 'verified'
                        ? 'border-emerald-300 bg-emerald-50 text-emerald-900 dark:border-emerald-900 dark:bg-emerald-950/40 dark:text-emerald-200'
                        : 'border-amber-300 bg-amber-50 text-amber-950 dark:border-amber-800 dark:bg-amber-950/40 dark:text-amber-100'
                    }`}
                  >
                    {preview.integrityStatus === 'verified' ? (
                      <ShieldCheck size={17} className="mt-0.5 shrink-0" />
                    ) : (
                      <AlertTriangle size={17} className="mt-0.5 shrink-0" />
                    )}
                    <div>
                      <p className="font-semibold">
                        Integrity: {preview.integrityStatus === 'verified' ? 'Verified (SHA-256 & checksums match)' : 'Partial corruption detected'}
                      </p>
                      <p className="mt-0.5 opacity-90">
                        v{preview.manifest.versionNumber} · {new Date(preview.manifest.createdAt).toLocaleString()} · {preview.encrypted ? 'AES-256-GCM encrypted' : 'Unencrypted'}
                      </p>
                      {preview.warnings.length > 0 && (
                        <ul className="mt-1 list-disc pl-4 text-[11.5px]">
                          {preview.warnings.map((w, i) => (
                            <li key={i}>{w}</li>
                          ))}
                        </ul>
                      )}
                    </div>
                  </div>

                  {/* Selective restore list */}
                  <div className="divide-y divide-[var(--pc-divider)] rounded-2xl border border-[var(--pc-divider)]">
                    {preview.items.map((item) => {
                      const checked = Boolean(selectedKeys[item.key]) && !item.corrupted;
                      return (
                        <div key={item.key} className="flex flex-col gap-2 p-3.5 sm:flex-row sm:items-center sm:justify-between">
                          <label className={`flex min-w-0 items-start gap-2.5 ${item.corrupted ? 'opacity-55' : 'cursor-pointer'}`}>
                            <input
                              type="checkbox"
                              disabled={item.corrupted}
                              checked={checked}
                              onChange={(e) => setSelectedKeys((prev) => ({ ...prev, [item.key]: e.target.checked }))}
                              className="mt-1 h-4 w-4 shrink-0 accent-[var(--pc-accent)]"
                            />
                            <div className="min-w-0">
                              <p className="truncate text-[13px] font-medium text-[var(--pc-label)]">
                                {item.label}
                              </p>
                              <p className="text-[11.5px] text-[var(--pc-text-secondary)]">
                                {item.kind}
                                {item.sizeBytes > 0 ? ` · ${formatBytes(item.sizeBytes)}` : ''}
                                {item.sha256 ? ` · ${item.sha256.slice(0, 10)}…` : ''}
                                {item.corrupted ? ' · CORRUPTED (blocked)' : ''}
                              </p>
                              {item.hasConflict && item.conflictReason && (
                                <p className="mt-0.5 text-[11.5px] text-amber-700 dark:text-amber-300">
                                  Conflict: {item.conflictReason}
                                </p>
                              )}
                            </div>
                          </label>

                          {item.hasConflict && !item.corrupted && checked && (
                            <select
                              aria-label={`Conflict action for ${item.label}`}
                              value={conflictActions[item.key] ?? item.defaultConflictAction}
                              onChange={(e) =>
                                setConflictActions((prev) => ({
                                  ...prev,
                                  [item.key]: e.target.value as RestoreConflictAction,
                                }))
                              }
                              className="h-9 shrink-0 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 text-[12px] text-[var(--pc-text)]"
                            >
                              <option value="keep-both">Keep both (safe default)</option>
                              <option value="skip">Skip item</option>
                              <option value="replace">Replace existing</option>
                            </select>
                          )}
                        </div>
                      );
                    })}
                  </div>

                  {anyReplaceSelected && (
                    <label className="flex cursor-pointer items-start gap-2.5 rounded-2xl border border-amber-300 bg-amber-50 p-3.5 text-[12.5px] text-amber-950 dark:border-amber-800 dark:bg-amber-950/40 dark:text-amber-100">
                      <input
                        type="checkbox"
                        checked={explicitOverwriteConfirmed}
                        onChange={(e) => setExplicitOverwriteConfirmed(e.target.checked)}
                        className="mt-0.5 h-4 w-4 accent-amber-600"
                      />
                      <span>
                        <strong>Confirm replacement:</strong> I explicitly authorize replacing the selected existing items with backup copies.
                      </span>
                    </label>
                  )}

                  {restoreSummary && (
                    <div className="flex items-center gap-2 rounded-2xl border border-emerald-300 bg-emerald-50 px-3.5 py-3 text-[12.5px] text-emerald-900 dark:border-emerald-900 dark:bg-emerald-950/40 dark:text-emerald-200">
                      <CheckCircle2 size={16} className="shrink-0" />
                      <span>{restoreSummary}</span>
                    </div>
                  )}

                  <div className="flex flex-wrap gap-2">
                    <button
                      type="button"
                      disabled={running}
                      onClick={() => void handleExecuteRestore()}
                      className="min-h-[42px] rounded-full bg-[var(--pc-accent)] px-5 text-[13.5px] font-semibold text-white disabled:opacity-50"
                    >
                      {running ? 'Restoring…' : 'Restore selected'}
                    </button>
                    {running && (
                      <button
                        type="button"
                        onClick={() => abortRef.current?.abort()}
                        className="min-h-[42px] rounded-full border border-[var(--pc-divider)] px-4 text-[13px] font-medium"
                      >
                        Cancel
                      </button>
                    )}
                  </div>
                </div>
              )}
            </div>
          )}

          {/* TAB: VERSIONS */}
          {tab === 'versions' && (
            <div className="space-y-3">
              {backupState.versions.length === 0 ? (
                <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-[var(--pc-divider)] py-12 text-center">
                  <History size={28} className="text-[var(--pc-accent)]" />
                  <p className="mt-2 text-[14px] font-semibold text-[var(--pc-label)]">No local backups yet</p>
                  <p className="mt-1 text-[12.5px] text-[var(--pc-text-secondary)]">
                    Create your first encrypted backup in the Create Backup tab.
                  </p>
                </div>
              ) : (
                backupState.versions.map((v) => (
                  <div key={v.backupId} className="flex flex-col gap-3 rounded-2xl border border-[var(--pc-divider)] p-4 sm:flex-row sm:items-center sm:justify-between">
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-[14px] font-semibold text-[var(--pc-label)]">{v.label}</span>
                        <span className="rounded-full bg-[var(--pc-accent-soft)] px-2 py-0.5 text-[11px] font-semibold text-[var(--pc-accent)]">
                          v{v.versionNumber}
                        </span>
                        <span className="text-[11px] text-[var(--pc-text-secondary)]">
                          {v.encrypted ? 'AES-256-GCM' : 'Unencrypted'}
                        </span>
                      </div>
                      <p className="mt-1 text-[12px] text-[var(--pc-text-secondary)]">
                        {new Date(v.createdAt).toLocaleString()} · {formatBytes(v.bytesLength)} · {v.documentCount} doc(s)
                        {v.modelMetadataCount > 0 ? ` · ${v.modelMetadataCount} model meta` : ''}
                        {v.modelFileCount > 0 ? ` · ${v.modelFileCount} weight file(s)` : ''}
                      </p>
                      <p className="mt-0.5 font-mono text-[11px] text-[var(--pc-text-tertiary)]">
                        SHA-256: {v.archiveSha256Hex.slice(0, 16)}…
                      </p>
                    </div>
                    <div className="flex flex-wrap gap-2">
                      <button
                        type="button"
                        onClick={() => void handleLoadFromVault(v.backupId, `${v.label} (v${v.versionNumber})`)}
                        className="min-h-[36px] rounded-full bg-[var(--pc-accent)] px-3.5 text-[12px] font-semibold text-white"
                      >
                        Preview &amp; restore
                      </button>
                      <button
                        type="button"
                        onClick={async () => {
                          const bytes = await loadLocalBackupArchive(v.backupId);
                          if (!bytes) {
                            setErrorMsg('Backup archive bytes unavailable locally.');
                            return;
                          }
                          downloadBackupBytes(bytes, `${v.label.toLowerCase().replace(/[^a-z0-9]+/g, '-')}-v${v.versionNumber}.pcbak`);
                        }}
                        className="flex min-h-[36px] items-center gap-1 rounded-full border border-[var(--pc-divider)] px-3 text-[12px] font-medium text-[var(--pc-text)]"
                      >
                        <Download size={13} />
                        <span>.pcbak</span>
                      </button>
                      {confirmDeleteId === v.backupId ? (
                        <button
                          type="button"
                          onClick={() => void handleDeleteVersion(v.backupId)}
                          className="min-h-[36px] rounded-full bg-[var(--pc-red-soft)] px-3 text-[12px] font-semibold text-[var(--pc-red)]"
                        >
                          Confirm delete
                        </button>
                      ) : (
                        <button
                          type="button"
                          aria-label={`Delete backup version ${v.versionNumber}`}
                          onClick={() => setConfirmDeleteId(v.backupId)}
                          className="flex min-h-[36px] items-center justify-center rounded-full border border-[var(--pc-divider)] px-2.5 text-[var(--pc-text-secondary)] hover:text-[var(--pc-red)]"
                        >
                          <Trash2 size={14} />
                        </button>
                      )}
                    </div>
                  </div>
                ))
              )}
            </div>
          )}

          {/* TAB: RECOVERY & LOG */}
          {tab === 'recovery' && (
            <div className="space-y-5">
              <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-4 text-[12px] leading-relaxed text-[var(--pc-text-secondary)]">
                <strong className="text-[var(--pc-label)]">Security &amp; recovery guarantee:</strong>{' '}
                Backups use authenticated AES-256-GCM encryption with PBKDF2-SHA256 (200k iterations), per-entry SHA-256 checksums, ZIP-bomb/path-traversal guards, and zero cloud dependencies. Private signing keys (<code>.p12</code>, <code>.pfx</code>, <code>.pem</code>, <code>.key</code>, <code>.pcvault</code>) and executables are never backed up.
              </div>

              <section>
                <div className="flex items-center justify-between gap-2">
                  <h3 className="text-[13.5px] font-semibold text-[var(--pc-label)]">
                    Operation recovery journal ({backupState.journal.length})
                  </h3>
                  {backupState.journal.length > 0 && (
                    <button
                      type="button"
                      onClick={() => void persist({ ...backupState, journal: [] })}
                      className="text-[12px] font-medium text-[var(--pc-accent)]"
                    >
                      Clear journal
                    </button>
                  )}
                </div>
                {backupState.journal.length === 0 ? (
                  <p className="mt-2 text-[12.5px] text-[var(--pc-text-secondary)]">No backup or restore journal entries recorded.</p>
                ) : (
                  <div className="mt-2 space-y-2">
                    {backupState.journal.map((j) => (
                      <div key={j.id} className="rounded-xl border border-[var(--pc-divider)] px-3.5 py-2.5 text-[12px]">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <span className="font-semibold text-[var(--pc-label)] capitalize">
                            {j.operation} · {j.targetName}
                          </span>
                          <span className={j.status === 'completed' ? 'text-emerald-700 dark:text-emerald-300' : 'font-semibold text-amber-700 dark:text-amber-300'}>
                            {j.status} ({j.completedSteps.length}/{j.totalSteps})
                          </span>
                        </div>
                        {j.lastError && <p className="mt-0.5 text-red-700 dark:text-red-300">{j.lastError}</p>}
                      </div>
                    ))}
                  </div>
                )}
              </section>

              <section>
                <h3 className="text-[13.5px] font-semibold text-[var(--pc-label)]">Activity log</h3>
                {backupState.activityLog.length === 0 ? (
                  <p className="mt-2 text-[12.5px] text-[var(--pc-text-secondary)]">No backup activity yet.</p>
                ) : (
                  <ul className="mt-2 divide-y divide-[var(--pc-divider)] rounded-2xl border border-[var(--pc-divider)]">
                    {backupState.activityLog.slice(0, 30).map((entry) => (
                      <li key={entry.id} className="px-3.5 py-2 text-[12px]">
                        <span className="font-mono text-[11px] text-[var(--pc-text-tertiary)]">
                          {new Date(entry.timestamp).toLocaleTimeString()}
                        </span>{' '}
                        <span className={entry.level === 'error' ? 'font-semibold text-red-600' : entry.level === 'warn' ? 'font-semibold text-amber-700 dark:text-amber-300' : 'text-[var(--pc-text)]'}>
                          {entry.message}
                        </span>
                      </li>
                    ))}
                  </ul>
                )}
              </section>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
