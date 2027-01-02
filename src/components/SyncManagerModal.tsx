import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  CheckCircle2,
  CloudOff,
  FolderSync,
  GitBranch,
  History,
  Lock,
  RefreshCw,
  RotateCcw,
  ShieldCheck,
  Square,
  X,
} from 'lucide-react';
import type { StoredDocMeta } from '../types';
import { formatBytes } from '../theme';
import { loadDocBytes } from '../lib/storage';
import {
  computeSha256Hex,
  sanitizeSyncFolderPath,
  validateRemoteEndpointUrl,
} from '../sync/syncSecurity';
import {
  LocalFolderSyncProvider,
  WebDavSyncProvider,
} from '../sync/syncProviders';
import {
  executeDocumentSync,
  isScheduledSyncDue,
  resolveSyncConflict,
} from '../sync/syncEngine';
import {
  IndexedDbLocalFolderBackend,
  loadSyncState,
  saveSyncState,
} from '../sync/syncStorageBridge';
import {
  SYNC_PROVIDER_CATALOG,
  createDefaultSyncPersistedState,
  type LocalSyncDocument,
  type SyncCredentials,
  type SyncPersistedState,
  type SyncProviderAdapter,
  type SyncProviderId,
  type SyncResolutionChoice,
  type SyncScheduleInterval,
  type SyncStatusSnapshot,
} from '../sync/syncTypes';

type SyncTab = 'status' | 'providers' | 'conflicts' | 'history';

interface SyncManagerModalProps {
  open: boolean;
  onClose: () => void;
  docs: readonly StoredDocMeta[];
  onSaveSyncedFile: (params: {
    fileName: string;
    bytes: Uint8Array;
    existingDocId?: string;
  }) => Promise<{ docId: string; name: string }>;
  onToast?: (msg: string) => void;
}

const SCHEDULE_OPTIONS: Array<{ id: SyncScheduleInterval; label: string }> = [
  { id: 'manual', label: 'Manual only' },
  { id: '15m', label: 'Every 15 min' },
  { id: '1h', label: 'Every hour' },
  { id: '6h', label: 'Every 6 hours' },
];

export function SyncManagerModal({
  open,
  onClose,
  docs,
  onSaveSyncedFile,
  onToast,
}: SyncManagerModalProps) {
  const [tab, setTab] = useState<SyncTab>('status');
  const [syncState, setSyncState] = useState<SyncPersistedState>(() => createDefaultSyncPersistedState());
  const [loaded, setLoaded] = useState(false);

  // Ephemeral session-only credentials (never written to activity logs)
  const [providerDraft, setProviderDraft] = useState<SyncProviderId>('local-folder');
  const [usernameDraft, setUsernameDraft] = useState('');
  const [passwordDraft, setPasswordDraft] = useState('');
  const [tokenDraft, setTokenDraft] = useState('');
  const [serverUrlDraft, setServerUrlDraft] = useState('');
  const [folderDraft, setFolderDraft] = useState('PdfCraft-Sync');
  const [allowLanDraft, setAllowLanDraft] = useState(false);

  const [running, setRunning] = useState(false);
  const [statusSnap, setStatusSnap] = useState<SyncStatusSnapshot | null>(null);
  const [providerTestMsg, setProviderTestMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const abortRef = useRef<AbortController | null>(null);
  const vaultBackendRef = useRef<IndexedDbLocalFolderBackend | null>(null);

  const getVaultBackend = () => {
    if (!vaultBackendRef.current) vaultBackendRef.current = new IndexedDbLocalFolderBackend();
    return vaultBackendRef.current;
  };

  useEffect(() => {
    if (!open) return;
    let alive = true;
    loadSyncState().then((st) => {
      if (!alive) return;
      setSyncState(st);
      setProviderDraft(st.config.providerId);
      setFolderDraft(st.config.folderPath);
      setServerUrlDraft(st.config.serverUrl ?? '');
      setAllowLanDraft(Boolean(st.config.allowSelfHostedLan));
      setUsernameDraft(st.config.username ?? '');
      setLoaded(true);
    });
    return () => {
      alive = false;
    };
  }, [open]);

  // Escape closes modal cleanly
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

  const persistState = useCallback(async (next: SyncPersistedState) => {
    setSyncState(next);
    await saveSyncState(next);
  }, []);

  const buildLocalDocs = useCallback(async (): Promise<LocalSyncDocument[]> => {
    const out: LocalSyncDocument[] = [];
    for (const doc of docs) {
      if (doc.deletedAt) continue;
      const bytes = await loadDocBytes(doc.id);
      if (!bytes) continue;
      const sha256 = await computeSha256Hex(bytes);
      out.push({
        docId: doc.id,
        name: doc.name,
        relativePath: doc.name,
        size: bytes.byteLength,
        modifiedAt: doc.updatedAt,
        sha256,
        bytes,
      });
    }
    return out;
  }, [docs]);

  const createAdapter = useCallback(
    (providerId: SyncProviderId, cfg = syncState.config): SyncProviderAdapter => {
      if (providerId === 'local-folder') {
        return new LocalFolderSyncProvider(getVaultBackend(), 'Local Sync Folder (SAF / Vault)');
      }
      if (providerId === 'webdav' || providerId === 'nextcloud') {
        const creds: SyncCredentials = {
          username: usernameDraft.trim() || cfg.username,
          password: passwordDraft || undefined,
          accessToken: tokenDraft.trim() || undefined,
        };
        return new WebDavSyncProvider({
          id: providerId,
          displayName: providerId === 'nextcloud' ? 'Nextcloud (WebDAV)' : 'WebDAV Server',
          serverUrl: serverUrlDraft.trim() || cfg.serverUrl || '',
          allowSelfHostedLan: allowLanDraft,
          authMode: cfg.authMode,
          credentials: creds,
        });
      }
      throw new Error(`${providerId} requires an OAuth PKCE Client ID configured in the native Android build.`);
    },
    [allowLanDraft, passwordDraft, serverUrlDraft, syncState.config, tokenDraft, usernameDraft]
  );

  const handleSaveProviderConfig = async (patch: Partial<SyncPersistedState['config']>) => {
    setErrorMsg(null);
    const nextConfig = {
      ...syncState.config,
      ...patch,
      schedule: { ...syncState.config.schedule, ...(patch.schedule ?? {}) },
    };
    const safeFolder = sanitizeSyncFolderPath(nextConfig.folderPath);
    if (!safeFolder) {
      setErrorMsg('Enter a valid relative sync folder name without ".." or slashes at the edges.');
      return;
    }
    if (nextConfig.providerId === 'webdav' || nextConfig.providerId === 'nextcloud') {
      const check = validateRemoteEndpointUrl(nextConfig.serverUrl ?? '', Boolean(nextConfig.allowSelfHostedLan));
      if (!check.ok) {
        setErrorMsg(check.error);
        return;
      }
      nextConfig.serverUrl = check.normalizedUrl;
    }
    nextConfig.folderPath = safeFolder;
    await persistState({ ...syncState, config: nextConfig });
    onToast?.('Sync settings saved');
  };

  const handleTestProvider = async () => {
    setErrorMsg(null);
    setProviderTestMsg(null);
    const meta = SYNC_PROVIDER_CATALOG.find((p) => p.id === providerDraft);
    try {
      const adapter = createAdapter(providerDraft, {
        ...syncState.config,
        providerId: providerDraft,
        displayName: meta?.name ?? providerDraft,
        authMode: meta?.authMode ?? syncState.config.authMode,
        serverUrl: serverUrlDraft.trim() || undefined,
        allowSelfHostedLan: allowLanDraft,
        username: usernameDraft.trim() || undefined,
      });
      const res = await adapter.testConnection();
      setProviderTestMsg({ ok: res.ok, text: res.message });
    } catch (err) {
      setProviderTestMsg({
        ok: false,
        text: err instanceof Error ? err.message : 'Connection test failed.',
      });
    }
  };

  const handleRunSync = useCallback(async () => {
    if (running) return;
    setErrorMsg(null);
    if (!syncState.config.enabled) {
      setErrorMsg('Enable a sync provider in Providers first, or stay in local-only mode.');
      return;
    }
    const ctrl = new AbortController();
    abortRef.current = ctrl;
    setRunning(true);
    try {
      const provider = createAdapter(syncState.config.providerId);
      const localDocs = await buildLocalDocs();
      const result = await executeDocumentSync({
        state: syncState,
        provider,
        localDocs,
        explicitUploadAuthorization: syncState.config.uploadAuthorized,
        signal: ctrl.signal,
        callbacks: {
          onSaveDownloadedFile: async ({ relativePath, bytes, existingDocId, asConflictCopy }) => {
            const fileName = relativePath.split('/').pop() ?? relativePath;
            return onSaveSyncedFile({
              fileName,
              bytes,
              existingDocId: asConflictCopy ? undefined : existingDocId,
            });
          },
          onStateCheckpoint: async (next) => {
            await persistState(next);
          },
          onStatus: (snap) => setStatusSnap(snap),
        },
      });
      await persistState({
        ...result.state,
        config: {
          ...result.state.config,
          schedule: {
            ...result.state.config.schedule,
            lastScheduledRunAt: Date.now(),
          },
        },
      });
      setStatusSnap(result.status);
      onToast?.(result.status.message);
    } catch (err) {
      if (!ctrl.signal.aborted) {
        setErrorMsg(err instanceof Error ? err.message : 'Sync failed.');
      }
    } finally {
      setRunning(false);
      abortRef.current = null;
    }
  }, [buildLocalDocs, createAdapter, onSaveSyncedFile, onToast, persistState, running, syncState]);

  // Optional foreground scheduled sync check (never runs in local-only mode or without upload auth)
  useEffect(() => {
    if (!open || !loaded || !syncState.config.enabled || running) return;
    if (syncState.config.schedule.interval === 'manual') return;
    const online = typeof navigator !== 'undefined' ? navigator.onLine : true;
    if (!isScheduledSyncDue(syncState.config.schedule, Date.now(), online)) return;
    void handleRunSync();
  }, [open, loaded, syncState.config.enabled, syncState.config.schedule, running, handleRunSync]);

  const handleResolveConflict = async (conflictId: string, choice: SyncResolutionChoice) => {
    setErrorMsg(null);
    const conflict = syncState.conflicts.find((c) => c.id === conflictId);
    if (!conflict) return;
    const localMeta = docs.find((d) => d.id === conflict.docId);
    const localBytes = localMeta ? await loadDocBytes(localMeta.id) : null;
    if (!localMeta || !localBytes) {
      setErrorMsg('Local document bytes unavailable to resolve this conflict.');
      return;
    }
    try {
      const provider = createAdapter(syncState.config.providerId);
      const localDoc: LocalSyncDocument = {
        docId: localMeta.id,
        name: localMeta.name,
        relativePath: conflict.relativePath,
        size: localBytes.byteLength,
        modifiedAt: localMeta.updatedAt,
        sha256: await computeSha256Hex(localBytes),
        bytes: localBytes,
      };
      const res = await resolveSyncConflict({
        state: syncState,
        conflictId,
        choice,
        provider,
        localDoc,
        explicitUploadAuthorization: syncState.config.uploadAuthorized,
        callbacks: {
          onSaveDownloadedFile: async ({ relativePath, bytes, existingDocId, asConflictCopy }) => {
            const fileName = relativePath.split('/').pop() ?? relativePath;
            return onSaveSyncedFile({
              fileName,
              bytes,
              existingDocId: asConflictCopy ? undefined : existingDocId,
            });
          },
          onStateCheckpoint: async (next) => {
            await persistState(next);
          },
        },
      });
      await persistState(res.state);
      if (!res.ok) setErrorMsg(res.message);
      else onToast?.(res.message);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Conflict resolution failed.');
    }
  };

  const pendingJournalCount = useMemo(
    () => syncState.journal.filter((j) => j.status === 'pending' || j.status === 'failed').length,
    [syncState.journal]
  );

  if (!open) return null;

  const activeProviderMeta = SYNC_PROVIDER_CATALOG.find((p) => p.id === syncState.config.providerId);
  const selectedProviderMeta = SYNC_PROVIDER_CATALOG.find((p) => p.id === providerDraft);

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Document Sync Manager"
      className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-0 sm:p-4"
    >
      <div className="flex h-full w-full max-w-4xl flex-col overflow-hidden bg-[var(--pc-surface)] shadow-2xl sm:h-[86vh] sm:rounded-3xl sm:border sm:border-[var(--pc-divider)]">
        {/* Header */}
        <header className="flex shrink-0 items-center justify-between border-b border-[var(--pc-divider)] px-4 py-3.5 sm:px-6">
          <div className="flex min-w-0 items-center gap-3">
            <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]">
              <FolderSync size={20} />
            </div>
            <div className="min-w-0">
              <h2 className="truncate text-[17px] font-semibold text-[var(--pc-label)]">
                User-Managed Document Sync
              </h2>
              <p className="truncate text-[12px] text-[var(--pc-text-secondary)]">
                No mandatory cloud · Your storage provider · AI inference stays local
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={() => {
              abortRef.current?.abort();
              onClose();
            }}
            aria-label="Close sync manager"
            className="flex h-10 w-10 shrink-0 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <X size={20} />
          </button>
        </header>

        {/* Tabs */}
        <nav className="no-scrollbar flex shrink-0 gap-1 overflow-x-auto border-b border-[var(--pc-divider)] px-4 py-2 sm:px-6" role="tablist">
          {(
            [
              { id: 'status', label: 'Status', badge: pendingJournalCount || undefined },
              { id: 'providers', label: 'Providers' },
              { id: 'conflicts', label: 'Conflicts', badge: syncState.conflicts.length || undefined },
              { id: 'history', label: 'Versions & Log' },
            ] as Array<{ id: SyncTab; label: string; badge?: number }>
          ).map((t) => {
            const active = tab === t.id;
            return (
              <button
                key={t.id}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => setTab(t.id)}
                className={`flex min-h-[38px] shrink-0 items-center gap-1.5 rounded-full px-3.5 text-[13px] font-medium transition-colors ${
                  active
                    ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                    : 'text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface-raised)]'
                }`}
              >
                <span>{t.label}</span>
                {t.badge ? (
                  <span className="rounded-full bg-amber-600 px-1.5 py-0.5 text-[10.5px] font-semibold text-white">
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
            <div role="alert" className="mb-4 flex items-start gap-2 rounded-2xl border border-red-300 bg-red-50 px-3.5 py-3 text-[12.5px] text-red-900 dark:border-red-900 dark:bg-red-950/50 dark:text-red-200">
              <AlertTriangle size={16} className="mt-0.5 shrink-0" />
              <span>{errorMsg}</span>
            </div>
          )}

          {/* TAB: STATUS */}
          {tab === 'status' && (
            <div className="space-y-4">
              {/* Mode Banner */}
              <div className={`flex flex-col gap-3 rounded-2xl border p-4 sm:flex-row sm:items-center sm:justify-between ${
                syncState.config.enabled
                  ? 'border-[var(--pc-accent)]/40 bg-[var(--pc-accent-soft)]/40'
                  : 'border-[var(--pc-divider)] bg-[var(--pc-surface-raised)]'
              }`}>
                <div className="flex items-start gap-3">
                  {syncState.config.enabled ? (
                    <FolderSync size={20} className="mt-0.5 shrink-0 text-[var(--pc-accent)]" />
                  ) : (
                    <CloudOff size={20} className="mt-0.5 shrink-0 text-[var(--pc-text-secondary)]" />
                  )}
                  <div>
                    <h3 className="text-[14.5px] font-semibold text-[var(--pc-label)]">
                      {syncState.config.enabled
                        ? `Active: ${activeProviderMeta?.name ?? syncState.config.providerId}`
                        : 'Local-Only Mode (Default)'}
                    </h3>
                    <p className="mt-0.5 text-[12.5px] text-[var(--pc-text-secondary)]">
                      {syncState.config.enabled
                        ? `Sync folder: "${syncState.config.folderPath}" · Uploads ${syncState.config.uploadAuthorized ? 'authorized' : 'blocked until authorized'}`
                        : 'No documents leave your device. You may keep using PdfCraft completely offline or opt into a provider you control.'}
                    </p>
                  </div>
                </div>
                <label className="flex shrink-0 cursor-pointer items-center gap-2 text-[13px] font-medium text-[var(--pc-text)]">
                  <input
                    type="checkbox"
                    checked={syncState.config.enabled}
                    onChange={(e) => void handleSaveProviderConfig({ enabled: e.target.checked })}
                    className="h-4 w-4 accent-[var(--pc-accent)]"
                  />
                  <span>Enable sync</span>
                </label>
              </div>

              {/* Interrupted sync recovery banner */}
              {pendingJournalCount > 0 && (
                <div className="flex flex-col gap-3 rounded-2xl border border-amber-300 bg-amber-50 p-4 text-[12.5px] text-amber-950 dark:border-amber-800 dark:bg-amber-950/40 dark:text-amber-100 sm:flex-row sm:items-center sm:justify-between">
                  <div className="flex items-start gap-2.5">
                    <RotateCcw size={17} className="mt-0.5 shrink-0 text-amber-600" />
                    <div>
                      <p className="font-semibold">
                        {pendingJournalCount} interrupted transfer(s) ready to retry
                      </p>
                      <p className="mt-0.5 opacity-90">
                        PdfCraft recorded unfinished transfers in the write-ahead recovery journal so no documents were lost.
                      </p>
                    </div>
                  </div>
                  <div className="flex shrink-0 gap-2">
                    <button
                      type="button"
                      onClick={() => void handleRunSync()}
                      className="min-h-[36px] rounded-full bg-amber-600 px-3.5 text-[12px] font-semibold text-white"
                    >
                      Resume sync
                    </button>
                    <button
                      type="button"
                      onClick={() => void persistState({ ...syncState, journal: [] })}
                      className="min-h-[36px] rounded-full border border-amber-500/50 px-3 text-[12px] font-medium"
                    >
                      Clear journal
                    </button>
                  </div>
                </div>
              )}

              {/* Explicit upload authorization */}
              <label className="flex cursor-pointer items-start gap-3 rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4">
                <input
                  type="checkbox"
                  checked={syncState.config.uploadAuthorized}
                  onChange={(e) => void handleSaveProviderConfig({ uploadAuthorized: e.target.checked })}
                  className="mt-1 h-4 w-4 accent-[var(--pc-accent)]"
                />
                <span className="text-[13px] leading-snug text-[var(--pc-text)]">
                  <strong className="block font-semibold text-[var(--pc-label)]">
                    Authorize document uploads to my selected provider
                  </strong>
                  When unchecked, uploads are strictly blocked. AI model weights (<code>.gguf</code>, <code>.rten</code>, <code>.traineddata</code>) and Digital IDs (<code>.p12</code>, <code>.pcvault</code>) are <strong>never</strong> uploaded even when authorized.
                </span>
              </label>

              {/* Controls */}
              <div className="flex flex-wrap items-center gap-2.5">
                <button
                  type="button"
                  disabled={running || !syncState.config.enabled}
                  onClick={() => void handleRunSync()}
                  className="flex min-h-[42px] items-center gap-2 rounded-full bg-[var(--pc-accent)] px-5 text-[13.5px] font-semibold text-white disabled:opacity-45"
                >
                  <RefreshCw size={16} className={running ? 'animate-spin' : ''} />
                  <span>{running ? 'Syncing…' : 'Sync now'}</span>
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
                <button
                  type="button"
                  onClick={() => setTab('providers')}
                  className="min-h-[42px] rounded-full border border-[var(--pc-divider)] px-4 text-[13px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                >
                  Configure provider
                </button>
              </div>

              {/* Status summary grid */}
              <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
                {[
                  { label: 'Last sync', value: syncState.lastSyncAt ? new Date(syncState.lastSyncAt).toLocaleTimeString() : 'Never' },
                  { label: 'Tracked files', value: String(Object.keys(syncState.manifest).length) },
                  { label: 'Conflicts', value: String(syncState.conflicts.length) },
                  { label: 'Version backups', value: String(syncState.versions.length) },
                ].map((stat) => (
                  <div key={stat.label} className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3.5 py-3">
                    <p className="text-[11.5px] text-[var(--pc-text-secondary)]">{stat.label}</p>
                    <p className="mt-1 tabular-nums text-[16px] font-semibold text-[var(--pc-label)]">
                      {stat.value}
                    </p>
                  </div>
                ))}
              </div>

              {statusSnap && (
                <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-4 py-3 text-[12.5px] text-[var(--pc-text)]">
                  <strong>Status:</strong> {statusSnap.message}
                  {statusSnap.progressTotal > 0 ? ` (${statusSnap.progressCurrent}/${statusSnap.progressTotal})` : ''}
                </div>
              )}

              {/* Optional Scheduled Sync */}
              <div className="rounded-2xl border border-[var(--pc-divider)] p-4">
                <h4 className="text-[13.5px] font-semibold text-[var(--pc-label)]">
                  Optional scheduled sync
                </h4>
                <div className="mt-2.5 flex flex-wrap gap-2">
                  {SCHEDULE_OPTIONS.map((opt) => {
                    const active = syncState.config.schedule.interval === opt.id;
                    return (
                      <button
                        key={opt.id}
                        type="button"
                        aria-pressed={active}
                        onClick={() =>
                          void handleSaveProviderConfig({
                            schedule: { ...syncState.config.schedule, interval: opt.id },
                          })
                        }
                        className={`min-h-[36px] rounded-full px-3.5 text-[12.5px] font-medium ${
                          active
                            ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                            : 'border border-[var(--pc-divider)] text-[var(--pc-text-secondary)]'
                        }`}
                      >
                        {opt.label}
                      </button>
                    );
                  })}
                </div>
                <label className="mt-3 flex cursor-pointer items-center gap-2 text-[12.5px] text-[var(--pc-text-secondary)]">
                  <input
                    type="checkbox"
                    checked={syncState.config.schedule.wifiOnly}
                    onChange={(e) =>
                      void handleSaveProviderConfig({
                        schedule: { ...syncState.config.schedule, wifiOnly: e.target.checked },
                      })
                    }
                    className="h-4 w-4 accent-[var(--pc-accent)]"
                  />
                  <span>Unmetered / Wi-Fi only (enforced via WorkManager on Android 12+)</span>
                </label>
              </div>
            </div>
          )}

          {/* TAB: PROVIDERS */}
          {tab === 'providers' && (
            <div className="space-y-4">
              <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                {SYNC_PROVIDER_CATALOG.map((p) => {
                  const selected = providerDraft === p.id;
                  return (
                    <button
                      key={p.id}
                      type="button"
                      aria-pressed={selected}
                      onClick={() => {
                        setProviderTestMsg(null);
                        setErrorMsg(null);
                        setProviderDraft(p.id);
                      }}
                      className={`flex flex-col items-start rounded-2xl border p-4 text-left transition-colors ${
                        selected
                          ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)]/35'
                          : 'border-[var(--pc-divider)] bg-[var(--pc-surface)] hover:bg-[var(--pc-surface-raised)]'
                      }`}
                    >
                      <div className="flex w-full items-center justify-between gap-2">
                        <span className="text-[14px] font-semibold text-[var(--pc-label)]">
                          {p.name}
                        </span>
                        <span className="text-[11px] font-medium text-[var(--pc-text-secondary)]">
                          {p.implementedNow ? 'Ready' : 'PKCE contract'}
                        </span>
                      </div>
                      <p className="mt-1 text-[12px] leading-snug text-[var(--pc-text-secondary)]">
                        {p.summary}
                      </p>
                      <p className="mt-2 text-[11px] text-[var(--pc-text-tertiary)]">
                        {p.fdroidFriendly ? 'F-Droid friendly' : 'Requires public OAuth Client ID'} · {p.licenseNote}
                      </p>
                    </button>
                  );
                })}
              </div>

              {/* Active provider configuration form */}
              <div className="space-y-3 rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-4">
                <h3 className="flex flex-wrap items-center gap-2 text-[14px] font-semibold text-[var(--pc-label)]">
                  <span>Configure {selectedProviderMeta?.name}</span>
                  {providerDraft !== syncState.config.providerId && (
                    <span className="text-[11.5px] font-medium text-amber-700 dark:text-amber-300">
                      (unsaved selection)
                    </span>
                  )}
                </h3>

                <div>
                  <label htmlFor="sync-folder-input" className="block text-[12.5px] font-medium text-[var(--pc-text)]">
                    Sync folder name (relative, isolated)
                  </label>
                  <input
                    id="sync-folder-input"
                    type="text"
                    value={folderDraft}
                    onChange={(e) => setFolderDraft(e.target.value)}
                    placeholder="PdfCraft-Sync"
                    className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13.5px] text-[var(--pc-text)]"
                  />
                </div>

                {(providerDraft === 'webdav' || providerDraft === 'nextcloud') && (
                  <>
                    <div>
                      <label htmlFor="sync-server-url" className="block text-[12.5px] font-medium text-[var(--pc-text)]">
                        Server URL (HTTPS required)
                      </label>
                      <input
                        id="sync-server-url"
                        type="url"
                        value={serverUrlDraft}
                        onChange={(e) => setServerUrlDraft(e.target.value)}
                        placeholder={
                          providerDraft === 'nextcloud'
                            ? 'https://cloud.example.org/remote.php/dav/files/username'
                            : 'https://dav.example.org/webdav'
                        }
                        className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13.5px] text-[var(--pc-text)]"
                      />
                    </div>
                    <label className="flex cursor-pointer items-center gap-2 text-[12px] text-[var(--pc-text-secondary)]">
                      <input
                        type="checkbox"
                        checked={allowLanDraft}
                        onChange={(e) => setAllowLanDraft(e.target.checked)}
                        className="h-4 w-4 accent-[var(--pc-accent)]"
                      />
                      <span>Allow self-hosted LAN / loopback HTTP (trusted home network only)</span>
                    </label>
                    <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                      <div>
                        <label htmlFor="sync-user" className="block text-[12.5px] font-medium text-[var(--pc-text)]">
                          Username
                        </label>
                        <input
                          id="sync-user"
                          type="text"
                          value={usernameDraft}
                          onChange={(e) => setUsernameDraft(e.target.value)}
                          autoComplete="off"
                          className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13.5px] text-[var(--pc-text)]"
                        />
                      </div>
                      <div>
                        <label htmlFor="sync-app-pw" className="block text-[12.5px] font-medium text-[var(--pc-text)]">
                          App password (session only, never logged)
                        </label>
                        <input
                          id="sync-app-pw"
                          type="password"
                          value={passwordDraft}
                          onChange={(e) => setPasswordDraft(e.target.value)}
                          autoComplete="off"
                          className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13.5px] text-[var(--pc-text)]"
                        />
                      </div>
                    </div>
                    <div>
                      <label htmlFor="sync-bearer" className="block text-[12.5px] font-medium text-[var(--pc-text)]">
                        Or Bearer OAuth token (optional, session only)
                      </label>
                      <input
                        id="sync-bearer"
                        type="password"
                        value={tokenDraft}
                        onChange={(e) => setTokenDraft(e.target.value)}
                        autoComplete="off"
                        className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13.5px] text-[var(--pc-text)]"
                      />
                    </div>
                  </>
                )}

                {selectedProviderMeta?.authMode === 'oauth-pkce' && (
                  <p className="rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3.5 py-2.5 text-[12px] leading-relaxed text-[var(--pc-text-secondary)]">
                    <Lock size={13} className="mr-1 inline" />
                    PdfCraft never bundles private OAuth secrets or operates a cloud proxy. {selectedProviderMeta.authNotes} Full Custom Tabs PKCE exchange runs on Android builds when a public Client ID is configured.
                  </p>
                )}

                <div className="flex flex-wrap items-center gap-2 pt-1">
                  <button
                    type="button"
                    onClick={() =>
                      void handleSaveProviderConfig({
                        providerId: providerDraft,
                        displayName: selectedProviderMeta?.name ?? providerDraft,
                        authMode: selectedProviderMeta?.authMode ?? syncState.config.authMode,
                        folderPath: folderDraft,
                        serverUrl: serverUrlDraft || undefined,
                        allowSelfHostedLan: allowLanDraft,
                        username: usernameDraft || undefined,
                      })
                    }
                    className="min-h-[38px] rounded-full bg-[var(--pc-accent)] px-4 text-[12.5px] font-semibold text-white"
                  >
                    Save configuration
                  </button>
                  {selectedProviderMeta?.implementedNow && (
                    <button
                      type="button"
                      onClick={() => void handleTestProvider()}
                      className="min-h-[38px] rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 text-[12.5px] font-medium text-[var(--pc-text)]"
                    >
                      Test connection
                    </button>
                  )}
                </div>

                {providerTestMsg && (
                  <div className={`flex items-center gap-2 text-[12.5px] ${providerTestMsg.ok ? 'text-emerald-700 dark:text-emerald-300' : 'text-red-700 dark:text-red-300'}`}>
                    {providerTestMsg.ok ? <CheckCircle2 size={15} /> : <AlertTriangle size={15} />}
                    <span>{providerTestMsg.text}</span>
                  </div>
                )}
              </div>
            </div>
          )}

          {/* TAB: CONFLICTS */}
          {tab === 'conflicts' && (
            <div className="space-y-3">
              {syncState.conflicts.length === 0 ? (
                <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-[var(--pc-divider)] py-12 text-center">
                  <ShieldCheck size={28} className="text-[var(--pc-accent)]" />
                  <p className="mt-2 text-[14px] font-semibold text-[var(--pc-label)]">No sync conflicts</p>
                  <p className="mt-1 text-[12.5px] text-[var(--pc-text-secondary)]">
                    PdfCraft never overwrites diverged documents silently. Any conflict will appear here for review.
                  </p>
                </div>
              ) : (
                syncState.conflicts.map((c) => (
                  <div key={c.id} className="space-y-3 rounded-2xl border border-amber-300 bg-amber-50/50 p-4 dark:border-amber-800 dark:bg-amber-950/30">
                    <div className="flex items-start gap-2.5">
                      <GitBranch size={17} className="mt-0.5 shrink-0 text-amber-600" />
                      <div>
                        <p className="text-[14px] font-semibold text-[var(--pc-label)]">{c.relativePath}</p>
                        <p className="text-[12px] text-[var(--pc-text-secondary)]">{c.reason}</p>
                      </div>
                    </div>
                    <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                      <div className="rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3 text-[12px]">
                        <p className="font-semibold text-[var(--pc-label)]">Local copy</p>
                        <p className="mt-0.5 text-[var(--pc-text-secondary)]">
                          {formatBytes(c.localSize)} · {new Date(c.localModifiedAt).toLocaleString()}
                        </p>
                        <p className="mt-0.5 font-mono text-[11px] text-[var(--pc-text-tertiary)]">
                          SHA-256: {c.localSha256.slice(0, 12)}…
                        </p>
                      </div>
                      <div className="rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3 text-[12px]">
                        <p className="font-semibold text-[var(--pc-label)]">Remote copy</p>
                        <p className="mt-0.5 text-[var(--pc-text-secondary)]">
                          {formatBytes(c.remoteSize)} · {new Date(c.remoteModifiedAt).toLocaleString()}
                        </p>
                        <p className="mt-0.5 font-mono text-[11px] text-[var(--pc-text-tertiary)]">
                          SHA-256: {c.remoteSha256.slice(0, 12)}…
                        </p>
                      </div>
                    </div>
                    <div className="flex flex-wrap gap-2">
                      <button
                        type="button"
                        onClick={() => void handleResolveConflict(c.id, 'keep-local')}
                        className="min-h-[36px] rounded-full bg-[var(--pc-accent)] px-3.5 text-[12px] font-semibold text-white"
                      >
                        Keep local
                      </button>
                      <button
                        type="button"
                        onClick={() => void handleResolveConflict(c.id, 'keep-remote')}
                        className="min-h-[36px] rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3.5 text-[12px] font-semibold text-[var(--pc-text)]"
                      >
                        Keep remote
                      </button>
                      <button
                        type="button"
                        onClick={() => void handleResolveConflict(c.id, 'keep-both')}
                        className="min-h-[36px] rounded-full border border-amber-600/60 bg-[var(--pc-surface)] px-3.5 text-[12px] font-semibold text-amber-800 dark:text-amber-300"
                      >
                        Keep both
                      </button>
                    </div>
                  </div>
                ))
              )}
            </div>
          )}

          {/* TAB: HISTORY & VERSIONS */}
          {tab === 'history' && (
            <div className="space-y-5">
              <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-4 text-[12px] text-[var(--pc-text-secondary)]">
                <strong className="text-[var(--pc-label)]">Never synced (hard blocklist):</strong>{' '}
                AI model weights (<code>.gguf</code>, <code>.ggml</code>, <code>.onnx</code>, <code>.rten</code>, <code>.safetensors</code>, <code>.pt</code>, <code>.traineddata</code>, <code>.pcocr</code>), Digital IDs &amp; keys (<code>.p12</code>, <code>.pfx</code>, <code>.pem</code>, <code>.key</code>, <code>.pcvault</code>), and temp/journal files.
              </div>

              <section>
                <h3 className="flex items-center gap-1.5 text-[13.5px] font-semibold text-[var(--pc-label)]">
                  <History size={15} />
                  <span>Saved file versions ({syncState.versions.length})</span>
                </h3>
                {syncState.versions.length === 0 ? (
                  <p className="mt-2 text-[12.5px] text-[var(--pc-text-secondary)]">
                    Version snapshots are saved automatically before replacing any document during sync or conflict resolution.
                  </p>
                ) : (
                  <div className="mt-2 space-y-2">
                    {syncState.versions.map((v) => (
                      <div key={v.id} className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--pc-divider)] px-3.5 py-2.5 text-[12.5px]">
                        <div>
                          <p className="font-medium text-[var(--pc-label)]">{v.relativePath}</p>
                          <p className="text-[11px] text-[var(--pc-text-secondary)]">
                            {v.source} · {formatBytes(v.size)} · SHA-256 {v.sha256.slice(0, 10)}… · {new Date(v.createdAt).toLocaleString()}
                          </p>
                        </div>
                        {v.bytes && (
                          <button
                            type="button"
                            onClick={async () => {
                              const copyName = v.relativePath.replace(/(\.[^.]+)?$/, ' (restored)$1');
                              await onSaveSyncedFile({ fileName: copyName, bytes: v.bytes! });
                              onToast?.(`Restored copy "${copyName}"`);
                            }}
                            className="min-h-[32px] rounded-full border border-[var(--pc-divider)] px-3 text-[11.5px] font-medium text-[var(--pc-accent)]"
                          >
                            Restore copy
                          </button>
                        )}
                      </div>
                    ))}
                  </div>
                )}
              </section>

              <section>
                <h3 className="text-[13.5px] font-semibold text-[var(--pc-label)]">
                  Activity log (credentials redacted)
                </h3>
                {syncState.activityLog.length === 0 ? (
                  <p className="mt-2 text-[12.5px] text-[var(--pc-text-secondary)]">No sync activity recorded yet.</p>
                ) : (
                  <ul className="mt-2 divide-y divide-[var(--pc-divider)] rounded-2xl border border-[var(--pc-divider)]">
                    {syncState.activityLog.slice(0, 30).map((entry) => (
                      <li key={entry.id} className="px-3.5 py-2 text-[12px]">
                        <span className="font-mono text-[11px] text-[var(--pc-text-tertiary)]">
                          {new Date(entry.timestamp).toLocaleTimeString()}
                        </span>{' '}
                        <span className={entry.level === 'error' ? 'font-semibold text-red-600' : entry.level === 'warn' ? 'font-semibold text-amber-700 dark:text-amber-300' : 'text-[var(--pc-text)]'}>
                          {entry.message}
                        </span>
                        {entry.relativePath ? (
                          <span className="ml-1.5 text-[11px] text-[var(--pc-text-tertiary)]">({entry.relativePath})</span>
                        ) : null}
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
