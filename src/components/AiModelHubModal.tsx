import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  Activity,
  AlertTriangle,
  ArrowDownToLine,
  CheckCircle2,
  Cpu,
  Download,
  ExternalLink,
  FolderOpen,
  HardDrive,
  History,
  Info,
  Pause,
  Play,
  RotateCcw,
  Scale,
  Search,
  ShieldCheck,
  Trash2,
  Upload,
  Wifi,
  WifiOff,
  X,
} from 'lucide-react';
import {
  canActivateModel,
  evaluateDeviceProfile,
  type AIDeviceProfile,
  type AIDownloadTask,
  type AIHistoryEvent,
  type AIInstalledModelRecord,
  type AIModelCatalogEntry,
  type AIModelCategory,
  type AIModelCompatibilityState,
  type AIModelHealthReport,
  type AIResourceProfile,
} from '../ai/aiModelTypes';
import {
  AI_MODEL_SOURCES,
  CURATED_AI_MODEL_CATALOG,
  evaluateAndFilterCatalog,
} from '../ai/modelCatalog';
import {
  AIModelDownloadManager,
  activateModel,
  computeStorageSummary,
  deactivateModel,
  removeModel,
  restorePreviousVersion,
  runModelHealthCheck,
  validateAndInstallModelBytes,
  type ModelPipelineProgress,
} from '../ai/modelPipeline';
import {
  DEFAULT_AI_MODEL_STATE,
  deleteModelBlob,
  detectWebDeviceProfile,
  loadAiModelState,
  loadModelBlob,
  saveAiModelState,
  saveModelBlob,
  type AIModelPersistedState,
} from '../ai/aiModelStorageBridge';
import { formatBytes, formatWhen } from '../theme';

type HubTab = 'discover' | 'recommended' | 'installed' | 'downloads' | 'storage';

interface AiModelHubModalProps {
  open: boolean;
  onClose: () => void;
  onActiveModelChange?: (model: AIInstalledModelRecord | null) => void;
  onToast?: (msg: string) => void;
}

function compatLabel(state: AIModelCompatibilityState): { label: string; tone: string } {
  switch (state) {
    case 'compatible':
      return { label: 'Compatible', tone: 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300' };
    case 'compatible-with-limitations':
      return { label: 'Compatible (limits)', tone: 'bg-amber-500/15 text-amber-700 dark:text-amber-300' };
    case 'license-restricted':
      return { label: 'Custom license', tone: 'bg-amber-500/15 text-amber-700 dark:text-amber-300' };
    case 'not-recommended':
      return { label: 'Not recommended', tone: 'bg-orange-500/15 text-orange-700 dark:text-orange-300' };
    case 'requires-dependencies':
      return { label: 'Engine update req.', tone: 'bg-rose-500/15 text-rose-700 dark:text-rose-300' };
    case 'unsupported-format':
    case 'invalid-or-corrupted':
      return { label: 'Unsupported', tone: 'bg-rose-500/15 text-rose-700 dark:text-rose-300' };
  }
}

function formatSpeed(bps: number): string {
  if (bps <= 0) return '—';
  if (bps < 1024 * 1024) return `${(bps / 1024).toFixed(0)} KB/s`;
  return `${(bps / (1024 * 1024)).toFixed(1)} MB/s`;
}

function formatEta(seconds: number | null): string {
  if (seconds === null || !Number.isFinite(seconds) || seconds < 0) return '—';
  if (seconds < 60) return `${seconds}s`;
  const mins = Math.floor(seconds / 60);
  const secs = seconds % 60;
  return `${mins}m ${secs}s`;
}

function profileLabel(profile: AIResourceProfile): string {
  if (profile === 'low-resource') return 'Low Resource';
  if (profile === 'performance') return 'Performance';
  return 'Balanced';
}

export function AiModelHubModal({
  open,
  onClose,
  onActiveModelChange,
  onToast,
}: AiModelHubModalProps) {
  const [tab, setTab] = useState<HubTab>('discover');
  const [state, setState] = useState<AIModelPersistedState>(DEFAULT_AI_MODEL_STATE);
  const [hydrated, setHydrated] = useState(false);

  // Discover filters & compare
  const [query, setQuery] = useState('');
  const [catFilter, setCatFilter] = useState<AIModelCategory | 'all'>('all');
  const [publisherFilter, setPublisherFilter] = useState<string>('all');
  const [quantFilter, setQuantFilter] = useState<string>('all');
  const [compatibleOnly, setCompatibleOnly] = useState(false);
  const [compareIds, setCompareIds] = useState<string[]>([]);
  const [compareOpen, setCompareOpen] = useState(false);

  // Profile preview override
  const [profileOverride, setProfileOverride] = useState<AIResourceProfile | null>(null);

  // Manual import & replace state
  const [expectedShaInput, setExpectedShaInput] = useState('');
  const [importProgress, setImportProgress] = useState<ModelPipelineProgress | null>(null);
  const [importError, setImportError] = useState<string | null>(null);
  const [importNote, setImportNote] = useState<string | null>(null);
  const [replaceTargetId, setReplaceTargetId] = useState<string | null>(null);
  const importAbortRef = useRef<AbortController | null>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);

  // Dialog confirmations
  const [removeCandidate, setRemoveCandidate] = useState<AIInstalledModelRecord | null>(null);
  const [largeDownloadConfirm, setLargeDownloadConfirm] = useState<AIModelCatalogEntry | null>(null);
  const [healthReports, setHealthReports] = useState<Record<string, AIModelHealthReport>>({});
  const [checkingHealthId, setCheckingHealthId] = useState<string | null>(null);
  const [hubNotice, setHubNotice] = useState<string | null>(null);

  const downloadManagerRef = useRef<AIModelDownloadManager | null>(null);
  if (!downloadManagerRef.current) {
    downloadManagerRef.current = new AIModelDownloadManager({
      onTaskUpdate: (updated) => {
        setState((prev) => {
          const exists = prev.downloads.some((d) => d.id === updated.id);
          const downloads = exists
            ? prev.downloads.map((d) => (d.id === updated.id ? updated : d))
            : [updated, ...prev.downloads];
          return { ...prev, downloads };
        });
      },
    });
  }

  const onActiveModelChangeRef = useRef(onActiveModelChange);
  onActiveModelChangeRef.current = onActiveModelChange;

  // Hydrate persisted state once on mount
  useEffect(() => {
    let active = true;
    loadAiModelState().then((loaded) => {
      if (!active) return;
      setState(loaded);
      setHydrated(true);
    });
    return () => {
      active = false;
    };
  }, []);

  // Persist registry state & notify parent of active LLM only when state changes
  useEffect(() => {
    if (!hydrated) return;
    void saveAiModelState(state);
    const activeLlm = state.models.find((m) => m.isActive && m.category === 'llm') ?? null;
    onActiveModelChangeRef.current?.(activeLlm);
  }, [state, hydrated]);

  const baseDeviceProfile = useMemo<AIDeviceProfile>(() => {
    const detected = detectWebDeviceProfile();
    return evaluateDeviceProfile({
      ...detected,
      abi: 'web-unknown',
      accelerators: ['Web Sandbox (validation only — native Android uses CPU NEON)'],
    });
  }, []);

  const effectiveDevice = useMemo<AIDeviceProfile>(() => {
    if (!profileOverride) return baseDeviceProfile;
    if (profileOverride === 'low-resource') {
      return evaluateDeviceProfile({ totalRamGb: 4, availableRamGb: 2.0, cpuCores: 4, abi: 'arm64-v8a', availableStorageMb: 4096 });
    }
    if (profileOverride === 'balanced') {
      return evaluateDeviceProfile({ totalRamGb: 6, availableRamGb: 3.6, cpuCores: 8, abi: 'arm64-v8a', availableStorageMb: 8192 });
    }
    return evaluateDeviceProfile({ totalRamGb: 12, availableRamGb: 7.5, cpuCores: 8, abi: 'arm64-v8a', availableStorageMb: 16384 });
  }, [baseDeviceProfile, profileOverride]);

  const publishers = useMemo(
    () => Array.from(new Set(CURATED_AI_MODEL_CATALOG.map((m) => m.publisher))).sort(),
    []
  );
  const quants = useMemo(
    () => Array.from(new Set(CURATED_AI_MODEL_CATALOG.map((m) => m.quantization))).sort(),
    []
  );

  const filteredCatalog = useMemo(
    () =>
      evaluateAndFilterCatalog(CURATED_AI_MODEL_CATALOG, effectiveDevice, {
        query,
        category: catFilter,
        publisher: publisherFilter,
        quantization: quantFilter,
        compatibleOnly,
      }),
    [effectiveDevice, query, catFilter, publisherFilter, quantFilter, compatibleOnly]
  );

  const recommendedCatalog = useMemo(
    () => filteredCatalog.filter((c) => c.recommendedForDevice),
    [filteredCatalog]
  );

  const compareEntries = useMemo(
    () => filteredCatalog.filter((c) => compareIds.includes(c.entry.id)),
    [filteredCatalog, compareIds]
  );

  const storageSummary = useMemo(
    () =>
      computeStorageSummary(
        state.models,
        downloadManagerRef.current?.getStagingBytes() ?? 0,
        effectiveDevice.availableStorageMb
      ),
    [state.models, state.downloads, effectiveDevice.availableStorageMb]
  );

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      e.preventDefault();
      e.stopPropagation();
      if (removeCandidate) setRemoveCandidate(null);
      else if (largeDownloadConfirm) setLargeDownloadConfirm(null);
      else if (compareOpen) setCompareOpen(false);
      else onClose();
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [open, removeCandidate, largeDownloadConfirm, compareOpen, onClose]);

  if (!open) return null;

  const activeDownloadsCount = state.downloads.filter(
    (d) => d.status === 'queued' || d.status === 'downloading' || d.status === 'verifying'
  ).length;

  const appendEvent = (event: AIHistoryEvent, prev: AIHistoryEvent[]) => [event, ...prev].slice(0, 200);

  const toggleCompare = (id: string) => {
    setCompareIds((prev) => {
      if (prev.includes(id)) return prev.filter((x) => x !== id);
      if (prev.length >= 3) {
        setHubNotice('Compare up to 3 models side by side.');
        return prev;
      }
      return [...prev, id];
    });
  };

  const triggerManualPicker = (replaceId: string | null = null) => {
    setReplaceTargetId(replaceId);
    setImportError(null);
    setImportNote(null);
    if (fileInputRef.current) {
      fileInputRef.current.value = '';
      fileInputRef.current.click();
    }
  };

  const handleFilePicked = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    setTab('installed');
    setImportError(null);
    setImportNote(null);
    setImportProgress({ stage: 'validating', percent: 5, message: `Reading ${file.name}…` });

    const ctrl = new AbortController();
    importAbortRef.current = ctrl;

    try {
      const buf = await file.arrayBuffer();
      const bytes = new Uint8Array(buf);
      const res = await validateAndInstallModelBytes({
        bytes,
        fileName: file.name,
        origin: 'manual-import',
        device: effectiveDevice,
        existingModels: state.models,
        expectedSha256: expectedShaInput.trim() || undefined,
        replaceModelId: replaceTargetId ?? undefined,
        signal: ctrl.signal,
        onProgress: (p) => setImportProgress(p),
      });

      if (!res.ok) {
        setImportError(res.error);
        setImportProgress(null);
        setState((prev) => ({ ...prev, history: appendEvent(res.event, prev.history) }));
        return;
      }

      const blobRes = await saveModelBlob(res.record.storageKey, bytes);
      if (!blobRes.stored && blobRes.reason) {
        setImportNote(blobRes.reason);
      }

      setState((prev) => ({
        ...prev,
        models: res.nextModels,
        history: appendEvent(res.event, prev.history),
      }));
      setExpectedShaInput('');
      setReplaceTargetId(null);
      setImportProgress(null);
      onToast?.(
        res.duplicateOfId
          ? `${res.record.displayName} is already installed (SHA-256 verified).`
          : `Imported ${res.record.displayName} (${res.record.quantization}).`
      );
    } catch (err) {
      setImportProgress(null);
      setImportError(err instanceof Error ? err.message : 'Failed to read selected model file.');
    } finally {
      importAbortRef.current = null;
    }
  };

  const executeDownload = async (entry: AIModelCatalogEntry) => {
    setLargeDownloadConfirm(null);
    setHubNotice(null);
    const mgr = downloadManagerRef.current!;
    const enq = mgr.enqueueDownload({
      entry,
      networkEnabled: state.networkDiscoveryEnabled,
      device: effectiveDevice,
      existingTasks: state.downloads,
      installedModels: state.models,
    });
    if (!enq.ok) {
      setHubNotice(enq.error);
      return;
    }
    setTab('downloads');
    const outcome = await mgr.startOrResumeDownload({
      task: enq.task,
      entry,
      networkEnabled: state.networkDiscoveryEnabled,
      device: effectiveDevice,
      existingModels: state.models,
    });
    if (outcome.installResult) {
      if (outcome.installResult.ok && outcome.bytes) {
        await saveModelBlob(outcome.installResult.record.storageKey, outcome.bytes);
        setState((prev) => ({
          ...prev,
          models: outcome.installResult!.ok ? outcome.installResult!.nextModels : prev.models,
          history: appendEvent(outcome.installResult!.event, prev.history),
        }));
        onToast?.(`Downloaded & verified ${entry.name}.`);
      } else if (!outcome.installResult.ok) {
        setState((prev) => ({
          ...prev,
          history: appendEvent(outcome.installResult!.event, prev.history),
        }));
      }
    }
  };

  const requestDownload = (entry: AIModelCatalogEntry) => {
    if (!state.networkDiscoveryEnabled) {
      setHubNotice(
        'Offline-only mode is active. Turn on "Allow model discovery & downloads" above to download directly, or import a .gguf file manually from Installed.'
      );
      return;
    }
    if (entry.fileSizeBytes >= 900 * 1024 * 1024) {
      setLargeDownloadConfirm(entry);
      return;
    }
    void executeDownload(entry);
  };

  const handleResumeTask = async (task: AIDownloadTask) => {
    const entry = CURATED_AI_MODEL_CATALOG.find((c) => c.id === task.catalogId);
    if (!entry) return;
    if (!state.networkDiscoveryEnabled) {
      setHubNotice('Enable "Allow model discovery & downloads" before resuming.');
      return;
    }
    const mgr = downloadManagerRef.current!;
    const outcome = await mgr.startOrResumeDownload({
      task,
      entry,
      networkEnabled: state.networkDiscoveryEnabled,
      device: effectiveDevice,
      existingModels: state.models,
    });
    if (outcome.installResult?.ok && outcome.bytes) {
      await saveModelBlob(outcome.installResult.record.storageKey, outcome.bytes);
      setState((prev) => ({
        ...prev,
        models: outcome.installResult!.ok ? outcome.installResult!.nextModels : prev.models,
        history: appendEvent(outcome.installResult!.event, prev.history),
      }));
      onToast?.(`Installed ${entry.name}.`);
    }
  };

  const handleActivate = (modelId: string) => {
    const res = activateModel(state.models, modelId);
    if (!res.ok) {
      setHubNotice(res.error);
      return;
    }
    setState((prev) => ({
      ...prev,
      models: res.models,
      history: appendEvent(res.event, prev.history),
    }));
    onToast?.('Active local model updated.');
  };

  const handleDeactivate = (modelId: string) => {
    const res = deactivateModel(state.models, modelId);
    if (!res.ok) return;
    setState((prev) => ({
      ...prev,
      models: res.models,
      history: appendEvent(res.event, prev.history),
    }));
  };

  const handleRestorePrevious = (modelId: string) => {
    const res = restorePreviousVersion(state.models, modelId);
    if (!res.ok) {
      setHubNotice(res.error);
      return;
    }
    setState((prev) => ({
      ...prev,
      models: res.models,
      history: appendEvent(res.event, prev.history),
    }));
    onToast?.('Previous version metadata restored.');
  };

  const handleConfirmRemove = async () => {
    if (!removeCandidate) return;
    const target = removeCandidate;
    setRemoveCandidate(null);
    const res = removeModel(state.models, target.id);
    if (!res.ok) return;
    await deleteModelBlob(target.storageKey);
    setState((prev) => ({
      ...prev,
      models: res.models,
      history: appendEvent(res.event, prev.history),
    }));
    onToast?.(`Removed ${target.displayName}.`);
  };

  const handleHealthCheck = async (model: AIInstalledModelRecord) => {
    setCheckingHealthId(model.id);
    const bytes = await loadModelBlob(model.storageKey);
    const report = await runModelHealthCheck(model, bytes, effectiveDevice);
    setHealthReports((prev) => ({ ...prev, [model.id]: report }));
    setCheckingHealthId(null);
    setState((prev) => ({
      ...prev,
      models: prev.models.map((m) =>
        m.id === model.id ? { ...m, lastHealthOk: report.ok, lastValidatedAt: report.checkedAt } : m
      ),
      history: appendEvent(
        {
          id: `aiev-hc-${Date.now().toString(36)}`,
          timestamp: report.checkedAt,
          action: report.ok ? 'validated' : 'failed',
          modelId: model.id,
          modelName: model.displayName,
          detail: report.ok
            ? 'Health check passed (present, size, GGUF header, SHA-256, arch).'
            : `Health check failed: ${report.issues.join(' ')}`,
        },
        prev.history
      ),
    }));
  };

  const renderModelCard = (
    item: { entry: AIModelCatalogEntry; compatibility: ReturnType<typeof evaluateAndFilterCatalog>[number]['compatibility']; recommendedForDevice: boolean },
    showProfileBadge = false
  ) => {
    const { entry, compatibility, recommendedForDevice } = item;
    const badge = compatLabel(compatibility.state);
    const installed = state.models.find((m) => m.catalogId === entry.id);
    const comparing = compareIds.includes(entry.id);

    return (
      <article
        key={entry.id}
        className="flex flex-col rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4 transition-colors hover:border-[var(--pc-accent)]/40"
      >
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="text-[15px] font-semibold text-[var(--pc-label)]">{entry.name}</h3>
              {recommendedForDevice && showProfileBadge && (
                <span className="rounded-full bg-[var(--pc-accent-soft)] px-2 py-0.5 text-[11px] font-semibold text-[var(--pc-accent)]">
                  Recommended
                </span>
              )}
              {entry.gated && (
                <span className="rounded-full bg-amber-500/15 px-2 py-0.5 text-[11px] font-semibold text-amber-700 dark:text-amber-300">
                  Gated
                </span>
              )}
            </div>
            <p className="mt-0.5 text-[12px] text-[var(--pc-text-secondary)]">
              {entry.publisher} · {entry.category.toUpperCase()} · {entry.architecture} · {entry.parameters}
            </p>
          </div>
          <span className={`shrink-0 rounded-full px-2.5 py-0.5 text-[11px] font-semibold ${badge.tone}`}>
            {badge.label}
          </span>
        </div>

        <p className="mt-2.5 text-[13px] leading-relaxed text-[var(--pc-text)]">{entry.description}</p>

        <dl className="mt-3 grid grid-cols-2 gap-x-3 gap-y-1.5 rounded-xl bg-[var(--pc-surface-raised)] p-2.5 text-[12px] sm:grid-cols-4">
          <div>
            <dt className="text-[var(--pc-text-secondary)]">Quantization</dt>
            <dd className="font-semibold text-[var(--pc-text)]">{entry.quantization}</dd>
          </div>
          <div>
            <dt className="text-[var(--pc-text-secondary)]">File size</dt>
            <dd className="tabular-nums font-semibold text-[var(--pc-text)]">{formatBytes(entry.fileSizeBytes)}</dd>
          </div>
          <div>
            <dt className="text-[var(--pc-text-secondary)]">Est. RAM</dt>
            <dd className="tabular-nums font-semibold text-[var(--pc-text)]">~{compatibility.estimatedTotalRamMb} MB</dd>
          </div>
          <div>
            <dt className="text-[var(--pc-text-secondary)]">License</dt>
            <dd className="truncate font-semibold text-[var(--pc-text)]" title={entry.license}>
              {entry.license}
            </dd>
          </div>
        </dl>

        <div className="mt-2.5 flex flex-wrap gap-1.5">
          {entry.supportedTasks.map((task) => (
            <span
              key={task}
              className="rounded-lg border border-[var(--pc-divider)] px-2 py-0.5 text-[11px] font-medium text-[var(--pc-text-secondary)]"
            >
              {task}
            </span>
          ))}
          <span className="rounded-lg border border-[var(--pc-divider)] px-2 py-0.5 text-[11px] font-medium text-[var(--pc-text-secondary)]">
            {entry.supportedLanguages.join(', ')}
          </span>
        </div>

        {(compatibility.warnings.length > 0 || entry.limitations.length > 0) && (
          <p className="mt-2 text-[11.5px] leading-snug text-[var(--pc-text-secondary)]">
            <span className="font-semibold">Note:</span>{' '}
            {[...entry.limitations, ...compatibility.warnings].slice(0, 2).join(' ')}
          </p>
        )}

        <div className="mt-3.5 flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-[var(--pc-divider)]">
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => toggleCompare(entry.id)}
              aria-pressed={comparing}
              className={`inline-flex min-h-[36px] items-center gap-1.5 rounded-full border px-3 text-[12px] font-medium transition-colors ${
                comparing
                  ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                  : 'border-[var(--pc-divider)] text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface-raised)]'
              }`}
            >
              <Scale size={13} />
              <span>{comparing ? 'Comparing' : 'Compare'}</span>
            </button>
            <a
              href={entry.sourceRepoUrl}
              target="_blank"
              rel="noopener noreferrer"
              className="inline-flex min-h-[36px] items-center gap-1 rounded-full px-2.5 text-[12px] font-medium text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface-raised)] hover:text-[var(--pc-text)]"
            >
              <ExternalLink size={13} />
              <span>Card</span>
            </a>
          </div>

          {installed ? (
            <button
              type="button"
              onClick={() => setTab('installed')}
              className="inline-flex min-h-[36px] items-center gap-1.5 rounded-full bg-emerald-500/15 px-3.5 text-[12.5px] font-semibold text-emerald-700 dark:text-emerald-300"
            >
              <CheckCircle2 size={14} />
              <span>{installed.isActive ? 'Active' : 'Installed'}</span>
            </button>
          ) : (
            <button
              type="button"
              onClick={() => requestDownload(entry)}
              className="inline-flex min-h-[36px] items-center gap-1.5 rounded-full bg-[var(--pc-accent)] px-4 text-[12.5px] font-semibold text-white transition-opacity hover:opacity-90"
            >
              <Download size={14} />
              <span>Download</span>
            </button>
          )}
        </div>
      </article>
    );
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="AI Model Hub"
      className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-0 sm:p-4"
    >
      <input
        ref={fileInputRef}
        type="file"
        accept=".gguf"
        className="hidden"
        aria-label="Select local GGUF model file"
        onChange={handleFilePicked}
      />

      <div className="flex h-full w-full flex-col overflow-hidden bg-[var(--pc-home)] sm:h-[92vh] sm:max-w-5xl sm:rounded-3xl sm:border sm:border-[var(--pc-divider)] sm:shadow-2xl">
        {/* Header */}
        <header className="flex shrink-0 items-center justify-between gap-3 border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 py-3 sm:px-6">
          <div className="min-w-0">
            <h2 className="truncate text-[18px] font-semibold text-[var(--pc-label)]">
              AI Model Hub
            </h2>
            <p className="truncate text-[12px] text-[var(--pc-text-secondary)]">
              On-device GGUF library · Inference &amp; RAG stay 100% offline
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close AI Model Hub"
            className="flex h-10 w-10 shrink-0 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <X size={20} />
          </button>
        </header>

        {/* Strict Offline-First Privacy Toggle Banner */}
        <div className="flex shrink-0 flex-wrap items-center justify-between gap-3 border-b border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-4 py-2.5 sm:px-6">
          <div className="flex min-w-0 items-center gap-2.5">
            {state.networkDiscoveryEnabled ? (
              <Wifi size={16} className="shrink-0 text-[var(--pc-accent)]" />
            ) : (
              <WifiOff size={16} className="shrink-0 text-emerald-600 dark:text-emerald-400" />
            )}
            <p className="text-[12.5px] leading-snug text-[var(--pc-text)]">
              {state.networkDiscoveryEnabled ? (
                <>
                  <strong>Model downloads enabled</strong> — HTTPS allowlist only (Hugging Face / GitHub). Zero documents leave this device.
                </>
              ) : (
                <>
                  <strong>Offline-only mode (default)</strong> — Zero network requests. Download manually or opt in to fetch models inside PdfCraft.
                </>
              )}
            </p>
          </div>
          <label className="inline-flex shrink-0 cursor-pointer items-center gap-2 text-[12.5px] font-medium text-[var(--pc-label)]">
            <input
              type="checkbox"
              checked={state.networkDiscoveryEnabled}
              onChange={(e) => {
                const enabled = e.target.checked;
                setState((prev) => ({ ...prev, networkDiscoveryEnabled: enabled }));
                setHubNotice(
                  enabled
                    ? 'Model download access enabled. AI inference and RAG remain strictly offline.'
                    : 'Switched to Offline-only mode. No model hub network calls permitted.'
                );
              }}
              className="h-4 w-4 accent-[var(--pc-accent)]"
            />
            <span>Allow model discovery &amp; downloads</span>
          </label>
        </div>

        {/* Navigation Tabs */}
        <div
          role="tablist"
          aria-label="AI Model Hub sections"
          className="no-scrollbar flex shrink-0 gap-1 overflow-x-auto border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 sm:px-6"
        >
          {(
            [
              { id: 'discover', label: 'Discover', Icon: Search },
              { id: 'recommended', label: 'Recommended', Icon: Cpu },
              { id: 'installed', label: `Installed (${state.models.length})`, Icon: CheckCircle2 },
              {
                id: 'downloads',
                label: activeDownloadsCount > 0 ? `Downloads (${activeDownloadsCount})` : 'Downloads',
                Icon: ArrowDownToLine,
              },
              { id: 'storage', label: 'Storage & History', Icon: HardDrive },
            ] as const
          ).map(({ id, label, Icon }) => {
            const active = tab === id;
            return (
              <button
                key={id}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => setTab(id)}
                className={`inline-flex min-h-[38px] shrink-0 items-center gap-1.5 rounded-full px-3.5 text-[13px] font-medium transition-colors ${
                  active
                    ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                    : 'text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface-raised)] hover:text-[var(--pc-text)]'
                }`}
              >
                <Icon size={15} />
                <span>{label}</span>
              </button>
            );
          })}
        </div>

        {/* Inline Notice Banner */}
        {hubNotice && (
          <div className="flex shrink-0 items-center justify-between gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-accent-soft)]/50 px-4 py-2 text-[12.5px] text-[var(--pc-text)] sm:px-6">
            <div className="flex items-center gap-2">
              <Info size={14} className="shrink-0 text-[var(--pc-accent)]" />
              <span>{hubNotice}</span>
            </div>
            <button
              type="button"
              onClick={() => setHubNotice(null)}
              aria-label="Dismiss notice"
              className="rounded-full p-1 hover:bg-[var(--pc-surface)]"
            >
              <X size={14} />
            </button>
          </div>
        )}

        {/* Tab Body */}
        <div className="min-h-0 flex-1 overflow-y-auto p-4 sm:p-6">
          {/* DISCOVER TAB */}
          {tab === 'discover' && (
            <div className="space-y-4">
              <div className="flex flex-col gap-2.5 sm:flex-row sm:flex-wrap sm:items-center">
                <div className="relative min-w-[200px] flex-1">
                  <Search size={15} className="absolute top-1/2 left-3 -translate-y-1/2 text-[var(--pc-text-secondary)]" />
                  <input
                    type="search"
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    placeholder="Search models, publishers, tasks, languages…"
                    className="h-10 w-full rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] pr-4 pl-9 text-[13.5px] text-[var(--pc-text)] outline-none focus:border-[var(--pc-accent)]"
                  />
                </div>
                <select
                  aria-label="Filter by category"
                  value={catFilter}
                  onChange={(e) => setCatFilter(e.target.value as AIModelCategory | 'all')}
                  className="h-10 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3.5 text-[13px] text-[var(--pc-text)]"
                >
                  <option value="all">All types</option>
                  <option value="llm">LLM</option>
                  <option value="embedding">Embedding</option>
                </select>
                <select
                  aria-label="Filter by publisher"
                  value={publisherFilter}
                  onChange={(e) => setPublisherFilter(e.target.value)}
                  className="h-10 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3.5 text-[13px] text-[var(--pc-text)]"
                >
                  <option value="all">All publishers</option>
                  {publishers.map((p) => (
                    <option key={p} value={p}>{p}</option>
                  ))}
                </select>
                <select
                  aria-label="Filter by quantization"
                  value={quantFilter}
                  onChange={(e) => setQuantFilter(e.target.value)}
                  className="h-10 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3.5 text-[13px] text-[var(--pc-text)]"
                >
                  <option value="all">All quants</option>
                  {quants.map((q) => (
                    <option key={q} value={q}>{q}</option>
                  ))}
                </select>
                <label className="inline-flex h-10 cursor-pointer items-center gap-2 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3.5 text-[12.5px] text-[var(--pc-text)]">
                  <input
                    type="checkbox"
                    checked={compatibleOnly}
                    onChange={(e) => setCompatibleOnly(e.target.checked)}
                    className="h-3.5 w-3.5 accent-[var(--pc-accent)]"
                  />
                  <span>Compatible only</span>
                </label>
              </div>

              {compareIds.length > 0 && (
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-2xl border border-[var(--pc-accent)]/40 bg-[var(--pc-accent-soft)]/50 px-4 py-2.5">
                  <span className="text-[13px] font-medium text-[var(--pc-label)]">
                    {compareIds.length} {compareIds.length === 1 ? 'model' : 'models'} selected for comparison
                  </span>
                  <div className="flex gap-2">
                    <button
                      type="button"
                      onClick={() => setCompareOpen((v) => !v)}
                      className="rounded-full bg-[var(--pc-accent)] px-3.5 py-1.5 text-[12.5px] font-semibold text-white"
                    >
                      {compareOpen ? 'Hide table' : 'Compare side by side'}
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        setCompareIds([]);
                        setCompareOpen(false);
                      }}
                      className="rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-1.5 text-[12.5px] font-medium text-[var(--pc-text-secondary)]"
                    >
                      Clear
                    </button>
                  </div>
                </div>
              )}

              {compareOpen && compareEntries.length > 0 && (
                <div className="overflow-x-auto rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)]">
                  <table className="w-full min-w-[560px] text-left text-[12.5px]">
                    <thead className="border-b border-[var(--pc-divider)] bg-[var(--pc-surface-raised)]">
                      <tr>
                        <th className="p-3 font-semibold text-[var(--pc-text-secondary)]">Attribute</th>
                        {compareEntries.map(({ entry }) => (
                          <th key={entry.id} className="p-3 font-semibold text-[var(--pc-label)]">{entry.name}</th>
                        ))}
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-[var(--pc-divider)]">
                      <tr>
                        <td className="p-3 text-[var(--pc-text-secondary)]">Size / Quant</td>
                        {compareEntries.map(({ entry }) => (
                          <td key={entry.id} className="p-3 tabular-nums text-[var(--pc-text)]">
                            {formatBytes(entry.fileSizeBytes)} · {entry.quantization}
                          </td>
                        ))}
                      </tr>
                      <tr>
                        <td className="p-3 text-[var(--pc-text-secondary)]">Est. Runtime RAM</td>
                        {compareEntries.map(({ entry, compatibility }) => (
                          <td key={entry.id} className="p-3 tabular-nums text-[var(--pc-text)]">
                            ~{compatibility.estimatedTotalRamMb} MB
                          </td>
                        ))}
                      </tr>
                      <tr>
                        <td className="p-3 text-[var(--pc-text-secondary)]">Architecture</td>
                        {compareEntries.map(({ entry }) => (
                          <td key={entry.id} className="p-3 text-[var(--pc-text)]">{entry.architecture}</td>
                        ))}
                      </tr>
                      <tr>
                        <td className="p-3 text-[var(--pc-text-secondary)]">Languages</td>
                        {compareEntries.map(({ entry }) => (
                          <td key={entry.id} className="p-3 text-[var(--pc-text)]">{entry.supportedLanguages.join(', ')}</td>
                        ))}
                      </tr>
                      <tr>
                        <td className="p-3 text-[var(--pc-text-secondary)]">License</td>
                        {compareEntries.map(({ entry }) => (
                          <td key={entry.id} className="p-3 text-[var(--pc-text)]">{entry.license}</td>
                        ))}
                      </tr>
                    </tbody>
                  </table>
                </div>
              )}

              <div className="grid grid-cols-1 gap-3 lg:grid-cols-2">
                {filteredCatalog.map((item) => renderModelCard(item, false))}
              </div>
              {filteredCatalog.length === 0 && (
                <p className="py-10 text-center text-[13.5px] text-[var(--pc-text-secondary)]">
                  No catalog models match your search filters.
                </p>
              )}

              <section className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4">
                <h3 className="text-[13px] font-semibold text-[var(--pc-label)]">Verified Model Sources</h3>
                <div className="mt-2 grid grid-cols-1 gap-2 sm:grid-cols-2">
                  {AI_MODEL_SOURCES.map((src) => (
                    <div key={src.id} className="rounded-xl bg-[var(--pc-surface-raised)] p-3 text-[12px]">
                      <div className="flex items-center justify-between gap-2">
                        <span className="font-semibold text-[var(--pc-text)]">{src.name}</span>
                        <a
                          href={src.termsUrl}
                          target="_blank"
                          rel="noopener noreferrer"
                          className="inline-flex items-center gap-1 text-[var(--pc-accent)] hover:underline"
                        >
                          Terms <ExternalLink size={11} />
                        </a>
                      </div>
                      <p className="mt-1 text-[var(--pc-text-secondary)]">{src.description}</p>
                    </div>
                  ))}
                </div>
              </section>
            </div>
          )}

          {/* RECOMMENDED TAB */}
          {tab === 'recommended' && (
            <div className="space-y-4">
              <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4">
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div>
                    <h3 className="text-[15px] font-semibold text-[var(--pc-label)]">
                      Device Suitability Profile: {profileLabel(effectiveDevice.recommendedProfile)}
                    </h3>
                    <p className="mt-1 text-[12.5px] text-[var(--pc-text-secondary)]">
                      {effectiveDevice.totalRamGb} GB RAM (~{effectiveDevice.availableRamGb} GB est. free) ·{' '}
                      {effectiveDevice.cpuCores} CPU cores · {effectiveDevice.availableStorageMb} MB free storage
                    </p>
                  </div>
                  <div className="flex flex-wrap gap-1.5" role="group" aria-label="Simulate hardware profile">
                    {(['low-resource', 'balanced', 'performance'] as AIResourceProfile[]).map((p) => {
                      const selected = (profileOverride ?? baseDeviceProfile.recommendedProfile) === p;
                      return (
                        <button
                          key={p}
                          type="button"
                          onClick={() => setProfileOverride(p)}
                          className={`rounded-full px-3 py-1 text-[12px] font-medium transition-colors ${
                            selected
                              ? 'bg-[var(--pc-accent)] text-white'
                              : 'border border-[var(--pc-divider)] text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface-raised)]'
                          }`}
                        >
                          {profileLabel(p)}
                        </button>
                      );
                    })}
                  </div>
                </div>
                <p className="mt-2.5 text-[12px] text-[var(--pc-text-secondary)]">
                  RAM estimates include weights, runtime overhead, compute scratch buffers, and KV cache scaled by context window.
                </p>
                {effectiveDevice.warnings.length > 0 && (
                  <ul className="mt-2 space-y-1 text-[12px] text-amber-700 dark:text-amber-300">
                    {effectiveDevice.warnings.map((w) => (
                      <li key={w} className="flex items-start gap-1.5">
                        <AlertTriangle size={13} className="mt-0.5 shrink-0" />
                        <span>{w}</span>
                      </li>
                    ))}
                  </ul>
                )}
              </div>

              <div className="grid grid-cols-1 gap-3 lg:grid-cols-2">
                {recommendedCatalog.map((item) => renderModelCard(item, true))}
              </div>
            </div>
          )}

          {/* INSTALLED TAB */}
          {tab === 'installed' && (
            <div className="space-y-4">
              <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4">
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div>
                    <h3 className="text-[15px] font-semibold text-[var(--pc-label)]">
                      Manual Offline Model Import
                    </h3>
                    <p className="mt-0.5 text-[12.5px] text-[var(--pc-text-secondary)]">
                      Pick a standalone <code className="rounded bg-[var(--pc-surface-raised)] px-1">.gguf</code> file downloaded externally. Shares the exact same safety, header, license, and SHA-256 pipeline as in-app downloads.
                    </p>
                  </div>
                  <button
                    type="button"
                    onClick={() => triggerManualPicker(null)}
                    className="inline-flex min-h-[40px] shrink-0 items-center gap-2 rounded-full bg-[var(--pc-accent)] px-4 text-[13px] font-semibold text-white hover:opacity-90"
                  >
                    <Upload size={15} />
                    <span>Import Local Model (.gguf)</span>
                  </button>
                </div>

                <div className="mt-3 flex flex-col gap-2 sm:flex-row sm:items-center">
                  <input
                    type="text"
                    value={expectedShaInput}
                    onChange={(e) => setExpectedShaInput(e.target.value)}
                    placeholder="Optional: paste expected SHA-256 checksum (64 hex chars)"
                    className="h-9 flex-1 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3 font-mono text-[12px] text-[var(--pc-text)] outline-none focus:border-[var(--pc-accent)]"
                  />
                </div>

                {importProgress && (
                  <div className="mt-3 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3">
                    <div className="flex items-center justify-between gap-2 text-[12.5px]">
                      <span className="font-medium text-[var(--pc-text)]">{importProgress.message}</span>
                      <button
                        type="button"
                        onClick={() => importAbortRef.current?.abort()}
                        className="font-semibold text-rose-600 hover:underline dark:text-rose-400"
                      >
                        Cancel
                      </button>
                    </div>
                    <div className="mt-2 h-2 overflow-hidden rounded-full bg-[var(--pc-divider)]">
                      <div
                        className="h-full rounded-full bg-[var(--pc-accent)] transition-all"
                        style={{ width: `${importProgress.percent}%` }}
                      />
                    </div>
                  </div>
                )}

                {importError && (
                  <div
                    role="alert"
                    className="mt-3 flex items-start gap-2 rounded-xl border border-rose-500/40 bg-rose-500/10 p-3 text-[12.5px] text-rose-800 dark:text-rose-200"
                  >
                    <AlertTriangle size={15} className="mt-0.5 shrink-0" />
                    <span>{importError}</span>
                  </div>
                )}

                {importNote && (
                  <div className="mt-3 flex items-start gap-2 rounded-xl border border-amber-500/40 bg-amber-500/10 p-3 text-[12.5px] text-amber-800 dark:text-amber-200">
                    <Info size={15} className="mt-0.5 shrink-0" />
                    <span>{importNote}</span>
                  </div>
                )}
              </div>

              {state.models.length === 0 ? (
                <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-[var(--pc-divider)] bg-[var(--pc-surface)] px-6 py-12 text-center">
                  <FolderOpen size={30} className="text-[var(--pc-text-secondary)]" />
                  <p className="mt-3 text-[15px] font-semibold text-[var(--pc-label)]">No models installed yet</p>
                  <p className="mt-1 max-w-md text-[13px] text-[var(--pc-text-secondary)]">
                    Import a verified <code className="rounded bg-[var(--pc-surface-raised)] px-1">.gguf</code> file manually, or opt in to downloads from the Discover tab.
                  </p>
                </div>
              ) : (
                <div className="space-y-3">
                  {state.models.map((m) => {
                    const badge = compatLabel(m.compatibility.state);
                    const activatable = canActivateModel(m);
                    const report = healthReports[m.id];

                    return (
                      <article
                        key={m.id}
                        className={`rounded-2xl border bg-[var(--pc-surface)] p-4 ${
                          m.isActive ? 'border-[var(--pc-accent)]' : 'border-[var(--pc-divider)]'
                        }`}
                      >
                        <div className="flex flex-wrap items-start justify-between gap-2">
                          <div className="min-w-0">
                            <div className="flex flex-wrap items-center gap-2">
                              <h3 className="text-[15px] font-semibold text-[var(--pc-label)]">{m.displayName}</h3>
                              {m.isActive && (
                                <span className="rounded-full bg-[var(--pc-accent)] px-2.5 py-0.5 text-[11px] font-semibold text-white">
                                  Active {m.category.toUpperCase()}
                                </span>
                              )}
                              <span className={`rounded-full px-2 py-0.5 text-[11px] font-semibold ${badge.tone}`}>
                                {badge.label}
                              </span>
                            </div>
                            <p className="mt-0.5 truncate text-[12px] text-[var(--pc-text-secondary)]">
                              {m.fileName} · {m.origin === 'manual-import' ? 'Manual import' : 'Downloaded'} · {m.architecture} · {m.quantization} · GGUF v{m.ggufVersion}
                            </p>
                          </div>
                        </div>

                        <dl className="mt-3 grid grid-cols-2 gap-x-3 gap-y-1.5 rounded-xl bg-[var(--pc-surface-raised)] p-2.5 text-[12px] sm:grid-cols-4">
                          <div>
                            <dt className="text-[var(--pc-text-secondary)]">Size</dt>
                            <dd className="tabular-nums font-semibold text-[var(--pc-text)]">{formatBytes(m.fileSizeBytes)}</dd>
                          </div>
                          <div>
                            <dt className="text-[var(--pc-text-secondary)]">Est. RAM</dt>
                            <dd className="tabular-nums font-semibold text-[var(--pc-text)]">~{m.compatibility.estimatedTotalRamMb} MB</dd>
                          </div>
                          <div>
                            <dt className="text-[var(--pc-text-secondary)]">Context</dt>
                            <dd className="tabular-nums font-semibold text-[var(--pc-text)]">{m.contextLength ?? 'Unknown'}</dd>
                          </div>
                          <div>
                            <dt className="text-[var(--pc-text-secondary)]">SHA-256</dt>
                            <dd className="truncate font-mono text-[11px] font-semibold text-[var(--pc-text)]" title={m.sha256}>
                              {m.sha256.slice(0, 12)}…{m.sha256VerifiedAgainstCatalog ? ' ✓' : ''}
                            </dd>
                          </div>
                        </dl>

                        {report && (
                          <div
                            className={`mt-2.5 rounded-xl p-2.5 text-[12px] ${
                              report.ok
                                ? 'bg-emerald-500/10 text-emerald-800 dark:text-emerald-200'
                                : 'bg-rose-500/10 text-rose-800 dark:text-rose-200'
                            }`}
                          >
                            <strong>{report.ok ? 'Health check passed:' : 'Health check failed:'}</strong>{' '}
                            {report.ok
                              ? 'File intact, GGUF header valid, SHA-256 verified, architecture supported.'
                              : report.issues.join(' ')}
                          </div>
                        )}

                        <div className="mt-3 flex flex-wrap items-center gap-2 border-t border-[var(--pc-divider)] pt-3">
                          {m.isActive ? (
                            <button
                              type="button"
                              onClick={() => handleDeactivate(m.id)}
                              className="min-h-[36px] rounded-full border border-[var(--pc-divider)] px-3.5 text-[12.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                            >
                              Deactivate
                            </button>
                          ) : (
                            <button
                              type="button"
                              disabled={!activatable}
                              onClick={() => handleActivate(m.id)}
                              title={activatable ? 'Set as active local model' : 'Model cannot be activated (incompatible or failed health check)'}
                              className="min-h-[36px] rounded-full bg-[var(--pc-accent)] px-3.5 text-[12.5px] font-semibold text-white disabled:cursor-not-allowed disabled:opacity-45"
                            >
                              Activate
                            </button>
                          )}
                          <button
                            type="button"
                            onClick={() => handleHealthCheck(m)}
                            disabled={checkingHealthId === m.id}
                            className="inline-flex min-h-[36px] items-center gap-1.5 rounded-full border border-[var(--pc-divider)] px-3 text-[12.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                          >
                            <Activity size={13} />
                            <span>{checkingHealthId === m.id ? 'Checking…' : 'Health Check'}</span>
                          </button>
                          <button
                            type="button"
                            onClick={() => triggerManualPicker(m.id)}
                            className="min-h-[36px] rounded-full border border-[var(--pc-divider)] px-3 text-[12.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                          >
                            Replace
                          </button>
                          {m.previousVersion && (
                            <button
                              type="button"
                              onClick={() => handleRestorePrevious(m.id)}
                              className="inline-flex min-h-[36px] items-center gap-1.5 rounded-full border border-[var(--pc-divider)] px-3 text-[12.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                            >
                              <RotateCcw size={13} />
                              <span>Restore prev</span>
                            </button>
                          )}
                          <button
                            type="button"
                            onClick={() => setRemoveCandidate(m)}
                            className="ml-auto inline-flex min-h-[36px] items-center gap-1.5 rounded-full border border-rose-500/30 px-3 text-[12.5px] font-medium text-rose-600 hover:bg-rose-500/10 dark:text-rose-400"
                          >
                            <Trash2 size={13} />
                            <span>Remove</span>
                          </button>
                        </div>
                      </article>
                    );
                  })}
                </div>
              )}
            </div>
          )}

          {/* DOWNLOADS TAB */}
          {tab === 'downloads' && (
            <div className="space-y-4">
              <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3.5 text-[12.5px] text-[var(--pc-text-secondary)]">
                <strong className="text-[var(--pc-label)]">Resumable HTTPS downloads:</strong> Partial downloads are never marked installed until completed and verified through the same GGUF + SHA-256 pipeline. If browser CORS blocks a direct host download, save the <code className="rounded bg-[var(--pc-surface-raised)] px-1">.gguf</code> externally and use <strong>Installed → Import Local Model</strong> (Android uses native OkHttp Range downloads).
              </div>

              {state.downloads.length === 0 ? (
                <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-[var(--pc-divider)] bg-[var(--pc-surface)] px-6 py-12 text-center">
                  <ArrowDownToLine size={30} className="text-[var(--pc-text-secondary)]" />
                  <p className="mt-3 text-[15px] font-semibold text-[var(--pc-label)]">Download queue is empty</p>
                  <p className="mt-1 text-[13px] text-[var(--pc-text-secondary)]">
                    Models you download from Discover or Recommended appear here with progress, speed, pause/resume, and SHA-256 verification.
                  </p>
                </div>
              ) : (
                <div className="space-y-3">
                  {state.downloads.map((task) => {
                    const pct =
                      task.expectedBytes > 0
                        ? Math.min(100, Math.round((task.transferredBytes / task.expectedBytes) * 100))
                        : 0;
                    return (
                      <div
                        key={task.id}
                        className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4"
                      >
                        <div className="flex flex-wrap items-start justify-between gap-2">
                          <div className="min-w-0">
                            <h4 className="text-[14.5px] font-semibold text-[var(--pc-label)]">{task.modelName}</h4>
                            <p className="truncate text-[12px] text-[var(--pc-text-secondary)]">
                              {task.fileName} · {task.status.toUpperCase()}
                            </p>
                          </div>
                          <span className="tabular-nums text-[12.5px] font-semibold text-[var(--pc-text)]">{pct}%</span>
                        </div>

                        <div className="mt-2.5 h-2 overflow-hidden rounded-full bg-[var(--pc-surface-raised)]">
                          <div
                            className={`h-full rounded-full transition-all ${
                              task.status === 'failed'
                                ? 'bg-rose-500'
                                : task.status === 'installed'
                                  ? 'bg-emerald-500'
                                  : 'bg-[var(--pc-accent)]'
                            }`}
                            style={{ width: `${pct}%` }}
                          />
                        </div>

                        <div className="mt-2 flex flex-wrap items-center justify-between gap-2 text-[12px] text-[var(--pc-text-secondary)]">
                          <span className="tabular-nums">
                            {formatBytes(task.transferredBytes) || '0 B'} / {formatBytes(task.expectedBytes) || '—'}
                          </span>
                          <span className="tabular-nums">
                            {formatSpeed(task.speedBytesPerSec)} · ETA {formatEta(task.etaSeconds)}
                          </span>
                        </div>

                        {task.error && (
                          <p className="mt-2 rounded-xl bg-rose-500/10 p-2.5 text-[12px] text-rose-700 dark:text-rose-300">
                            {task.error}
                          </p>
                        )}

                        <div className="mt-3 flex flex-wrap gap-2">
                          {task.status === 'downloading' && (
                            <button
                              type="button"
                              onClick={() => downloadManagerRef.current?.pauseDownload(task)}
                              className="inline-flex min-h-[34px] items-center gap-1.5 rounded-full border border-[var(--pc-divider)] px-3 text-[12px] font-medium text-[var(--pc-text)]"
                            >
                              <Pause size={13} /> Pause
                            </button>
                          )}
                          {(task.status === 'paused' || task.status === 'queued') && (
                            <button
                              type="button"
                              onClick={() => void handleResumeTask(task)}
                              className="inline-flex min-h-[34px] items-center gap-1.5 rounded-full bg-[var(--pc-accent)] px-3.5 text-[12px] font-semibold text-white"
                            >
                              <Play size={13} /> {task.status === 'paused' ? 'Resume' : 'Start'}
                            </button>
                          )}
                          {task.status === 'failed' && (
                            <button
                              type="button"
                              onClick={() => {
                                const reset = downloadManagerRef.current!.retryDownload(task);
                                void handleResumeTask(reset);
                              }}
                              className="inline-flex min-h-[34px] items-center gap-1.5 rounded-full bg-[var(--pc-accent)] px-3.5 text-[12px] font-semibold text-white"
                            >
                              <RotateCcw size={13} /> Retry
                            </button>
                          )}
                          {(task.status === 'downloading' || task.status === 'paused' || task.status === 'queued') && (
                            <button
                              type="button"
                              onClick={() => downloadManagerRef.current?.cancelDownload(task)}
                              className="inline-flex min-h-[34px] items-center gap-1.5 rounded-full border border-rose-500/30 px-3 text-[12px] font-medium text-rose-600 dark:text-rose-400"
                            >
                              <X size={13} /> Cancel
                            </button>
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          )}

          {/* STORAGE & HISTORY TAB */}
          {tab === 'storage' && (
            <div className="space-y-5">
              <section className="grid grid-cols-2 gap-3 sm:grid-cols-4">
                <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3.5">
                  <p className="text-[12px] text-[var(--pc-text-secondary)]">Installed</p>
                  <p className="mt-1 tabular-nums text-[20px] font-semibold text-[var(--pc-label)]">
                    {storageSummary.installedCount}
                  </p>
                </div>
                <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3.5">
                  <p className="text-[12px] text-[var(--pc-text-secondary)]">Models total</p>
                  <p className="mt-1 tabular-nums text-[20px] font-semibold text-[var(--pc-label)]">
                    {formatBytes(storageSummary.totalModelBytes) || '0 MB'}
                  </p>
                </div>
                <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3.5">
                  <p className="text-[12px] text-[var(--pc-text-secondary)]">Staging / partial</p>
                  <p className="mt-1 tabular-nums text-[20px] font-semibold text-[var(--pc-label)]">
                    {formatBytes(storageSummary.stagingBytes) || '0 B'}
                  </p>
                </div>
                <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3.5">
                  <p className="text-[12px] text-[var(--pc-text-secondary)]">Free headroom</p>
                  <p className="mt-1 tabular-nums text-[20px] font-semibold text-[var(--pc-label)]">
                    {(storageSummary.availableStorageMb / 1024).toFixed(1)} GB
                  </p>
                </div>
              </section>

              <section className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4">
                <h3 className="flex items-center gap-2 text-[14px] font-semibold text-[var(--pc-label)]">
                  <History size={15} className="text-[var(--pc-accent)]" />
                  Model Activity History
                </h3>
                {state.history.length === 0 ? (
                  <p className="mt-3 text-[13px] text-[var(--pc-text-secondary)]">No model events recorded yet.</p>
                ) : (
                  <ul className="mt-3 divide-y divide-[var(--pc-divider)]">
                    {state.history.map((ev) => (
                      <li key={ev.id} className="flex flex-wrap items-start justify-between gap-2 py-2.5 text-[12.5px]">
                        <div className="min-w-0">
                          <span className="font-semibold capitalize text-[var(--pc-label)]">{ev.action}</span>{' '}
                          <span className="text-[var(--pc-text)]">· {ev.modelName}</span>
                          <p className="mt-0.5 text-[12px] text-[var(--pc-text-secondary)]">{ev.detail}</p>
                        </div>
                        <span className="shrink-0 tabular-nums text-[11.5px] text-[var(--pc-text-secondary)]">
                          {formatWhen(ev.timestamp)}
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

      {/* Explicit Remove Confirmation Modal */}
      {removeCandidate && (
        <div
          role="alertdialog"
          aria-modal="true"
          aria-label="Confirm model removal"
          className="fixed inset-0 z-[60] flex items-center justify-center bg-black/50 p-4"
        >
          <div className="w-full max-w-md rounded-3xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-6 shadow-2xl">
            <h3 className="text-[17px] font-semibold text-[var(--pc-label)]">Remove local model?</h3>
            <p className="mt-2 text-[13.5px] leading-relaxed text-[var(--pc-text-secondary)]">
              Remove <strong>{removeCandidate.displayName}</strong> ({removeCandidate.fileName},{' '}
              {formatBytes(removeCandidate.fileSizeBytes) || '0 B'}) from app-private storage? You can re-import or re-download it later.
            </p>
            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setRemoveCandidate(null)}
                className="min-h-[40px] rounded-full border border-[var(--pc-divider)] px-4 text-[13px] font-medium text-[var(--pc-text)]"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => void handleConfirmRemove()}
                className="min-h-[40px] rounded-full bg-rose-600 px-4 text-[13px] font-semibold text-white hover:bg-rose-700"
              >
                Remove model
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Large Download Confirmation Modal */}
      {largeDownloadConfirm && (
        <div
          role="alertdialog"
          aria-modal="true"
          aria-label="Confirm large model download"
          className="fixed inset-0 z-[60] flex items-center justify-center bg-black/50 p-4"
        >
          <div className="w-full max-w-md rounded-3xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-6 shadow-2xl">
            <div className="flex items-start gap-2.5">
              <ShieldCheck size={20} className="mt-0.5 shrink-0 text-[var(--pc-accent)]" />
              <div>
                <h3 className="text-[17px] font-semibold text-[var(--pc-label)]">Download large model?</h3>
                <p className="mt-1.5 text-[13.5px] leading-relaxed text-[var(--pc-text-secondary)]">
                  <strong>{largeDownloadConfirm.name}</strong> is approximately{' '}
                  <strong>{formatBytes(largeDownloadConfirm.fileSizeBytes)}</strong> and requires about{' '}
                  <strong>
                    {formatBytes(Math.ceil(largeDownloadConfirm.fileSizeBytes * 2.2))}
                  </strong>{' '}
                  free space during safe installation. Continue?
                </p>
              </div>
            </div>
            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setLargeDownloadConfirm(null)}
                className="min-h-[40px] rounded-full border border-[var(--pc-divider)] px-4 text-[13px] font-medium text-[var(--pc-text)]"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => void executeDownload(largeDownloadConfirm)}
                className="min-h-[40px] rounded-full bg-[var(--pc-accent)] px-4 text-[13px] font-semibold text-white"
              >
                Download
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
