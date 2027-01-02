import { useEffect, useMemo, useRef, useState } from 'react';
import {
  Activity,
  AlertCircle,
  CheckCircle2,
  ChevronDown,
  FileDiff,
  FileOutput,
  FolderOpen,
  Info,
  Loader2,
  RefreshCw,
  ShieldCheck,
  Sparkles,
  X,
  XCircle,
} from 'lucide-react';
import { getCapabilitiesForFormat } from '../document/capabilities';
import type { ConversionJobSnapshot } from '../document/conversionQueue';
import { compareDocuments, type DocumentComparisonReport } from '../document/documentCompare';
import { ALL_DOCUMENT_FORMATS, type DocumentFormat } from '../document/types';
import { getSupportedConvertTargets, getWorkspaceForFormat, inferFormatFromFileName } from '../document/workspaceRouter';
import { extractPdfTexts } from '../lib/pdfEngine';
import { loadDocBytes } from '../lib/storage';
import type { StoredDocMeta } from '../types';
import { formatBytes } from '../theme';

function formatColorClasses(format: DocumentFormat): string {
  switch (format) {
    case 'docx':
    case 'odt':
      return 'bg-blue-500/12 text-blue-700 dark:text-blue-300';
    case 'xlsx':
    case 'ods':
    case 'tsv':
    case 'csv':
      return 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300';
    case 'pptx':
    case 'odp':
      return 'bg-amber-500/12 text-amber-700 dark:text-amber-300';
    case 'epub':
      return 'bg-violet-500/12 text-violet-700 dark:text-violet-300';
    case 'rtf':
    case 'xml':
    case 'json':
      return 'bg-slate-500/14 text-slate-700 dark:text-slate-300';
    default:
      return 'bg-rose-500/12 text-rose-700 dark:text-rose-300';
  }
}

function resolveDocFormat(doc: StoredDocMeta): DocumentFormat {
  const raw = (doc.format || inferFormatFromFileName(doc.name)).toLowerCase();
  if (ALL_DOCUMENT_FORMATS.includes(raw as DocumentFormat)) {
    return raw as DocumentFormat;
  }
  return 'pdf';
}

export interface SharedWorkspaceBarProps {
  activeDoc: StoredDocMeta;
  libraryDocs: StoredDocMeta[];
  jobs: readonly ConversionJobSnapshot[];
  onSwitchDoc: (doc: StoredDocMeta) => void;
  onStartConvert: (doc: StoredDocMeta, targetFormat: DocumentFormat) => void;
  onOpenCompare: (doc: StoredDocMeta) => void;
  onOpenInfo: (doc: StoredDocMeta) => void;
  onOpenJobs: () => void;
  aiOpen?: boolean;
  onToggleAi?: () => void;
}

/**
 * Compact shared document bar rendered cleanly above every native workspace
 * (PDF, DOCX, XLSX, PPTX). Preserves each editor's own full native toolbar.
 */
export function SharedWorkspaceBar({
  activeDoc,
  libraryDocs,
  jobs,
  onSwitchDoc,
  onStartConvert,
  onOpenCompare,
  onOpenInfo,
  onOpenJobs,
  aiOpen = false,
  onToggleAi,
}: SharedWorkspaceBarProps) {
  const activeFormat = resolveDocFormat(activeDoc);
  const route = getWorkspaceForFormat(activeFormat);
  const convertTargets = useMemo(() => getSupportedConvertTargets(activeFormat), [activeFormat]);
  const [switcherOpen, setSwitcherOpen] = useState(false);
  const [convertOpen, setConvertOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);

  const runningJobs = jobs.filter((j) => j.status === 'running' || j.status === 'queued').length;
  const failedJobs = jobs.filter((j) => j.status === 'failed').length;

  useEffect(() => {
    if (!switcherOpen && !convertOpen) return;
    const onOutside = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setSwitcherOpen(false);
        setConvertOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        setSwitcherOpen(false);
        setConvertOpen(false);
      }
    };
    window.addEventListener('mousedown', onOutside);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('mousedown', onOutside);
      window.removeEventListener('keydown', onKey);
    };
  }, [switcherOpen, convertOpen]);

  const otherDocs = useMemo(
    () =>
      libraryDocs
        .filter((d) => !d.deletedAt)
        .sort((a, b) => (b.openedAt || b.updatedAt) - (a.openedAt || a.updatedAt))
        .slice(0, 12),
    [libraryDocs]
  );

  return (
    <div
      ref={menuRef}
      data-testid="shared-workspace-bar"
      className="no-print relative z-30 flex h-9 shrink-0 items-center justify-between gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 text-[12px] sm:px-3"
    >
      {/* Left: Format badge + Quick document switcher */}
      <div className="flex min-w-0 flex-1 items-center gap-1.5 sm:gap-2">
        <span
          className={`inline-flex shrink-0 items-center rounded px-1.5 py-0.5 text-[10.5px] font-bold tracking-wide uppercase ${formatColorClasses(activeFormat)}`}
        >
          {activeFormat}
        </span>

        <div className="relative min-w-0 flex-1 sm:flex-initial">
          <button
            type="button"
            onClick={() => {
              setSwitcherOpen((v) => !v);
              setConvertOpen(false);
            }}
            aria-expanded={switcherOpen}
            aria-label="Switch open document"
            className="flex h-7 max-w-full items-center gap-1 overflow-hidden rounded-md px-1.5 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-pressed)] sm:max-w-[280px]"
          >
            <FolderOpen size={13} className="shrink-0 text-[var(--pc-text-secondary)]" />
            <span className="min-w-0 truncate">{activeDoc.name}</span>
            <ChevronDown size={13} className="shrink-0 text-[var(--pc-text-secondary)]" />
          </button>

          {switcherOpen && (
            <div
              role="menu"
              aria-label="Recent documents"
              className="absolute top-8 left-0 z-50 w-72 max-w-[85vw] overflow-hidden rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] py-1 shadow-xl"
            >
              <div className="border-b border-[var(--pc-divider)] px-3 py-1.5 text-[11px] font-semibold text-[var(--pc-text-secondary)]">
                Switch workspace document
              </div>
              <div className="max-h-64 overflow-y-auto py-1">
                {otherDocs.length === 0 ? (
                  <div className="px-3 py-3 text-[12px] text-[var(--pc-text-secondary)]">No documents in library.</div>
                ) : (
                  otherDocs.map((doc) => {
                    const fmt = resolveDocFormat(doc);
                    const isActive = doc.id === activeDoc.id;
                    return (
                      <button
                        key={doc.id}
                        type="button"
                        role="menuitem"
                        onClick={() => {
                          setSwitcherOpen(false);
                          if (!isActive) onSwitchDoc(doc);
                        }}
                        className={`flex w-full items-center gap-2 px-3 py-2 text-left text-[12.5px] transition-colors hover:bg-[var(--pc-surface-raised)] ${
                          isActive ? 'bg-[var(--pc-accent-soft)]/60 font-semibold text-[var(--pc-accent)]' : 'text-[var(--pc-text)]'
                        }`}
                      >
                        <span
                          className={`inline-flex w-10 shrink-0 justify-center rounded py-0.5 text-[9.5px] font-bold uppercase ${formatColorClasses(fmt)}`}
                        >
                          {fmt}
                        </span>
                        <span className="min-w-0 flex-1 truncate">{doc.name}</span>
                        <span className="shrink-0 text-[10.5px] text-[var(--pc-text-tertiary)]">
                          {formatBytes(doc.size)}
                        </span>
                      </button>
                    );
                  })
                )}
              </div>
            </div>
          )}
        </div>

        <span className="hidden truncate text-[11.5px] text-[var(--pc-text-tertiary)] lg:inline">
          · {route.label}
        </span>
      </div>

      {/* Right: Shared actions (Convert, Compare, Info, Background Jobs) */}
      <div className="flex shrink-0 items-center gap-1">
        {convertTargets.length > 0 && (
          <div className="relative">
            {convertTargets.length === 1 ? (
              <button
                type="button"
                onClick={() => onStartConvert(activeDoc, convertTargets[0]!)}
                className="flex h-7 items-center gap-1 rounded-md px-2 text-[11.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-pressed)] whitespace-nowrap"
                title={`Convert ${activeFormat.toUpperCase()} to ${convertTargets[0]!.toUpperCase()} in background`}
              >
                <FileOutput size={13} />
                <span className="hidden sm:inline">Convert → {convertTargets[0]!.toUpperCase()}</span>
                <span className="sm:hidden">{convertTargets[0]!.toUpperCase()}</span>
              </button>
            ) : (
              <>
                <button
                  type="button"
                  onClick={() => {
                    setConvertOpen((v) => !v);
                    setSwitcherOpen(false);
                  }}
                  aria-expanded={convertOpen}
                  className="flex h-7 items-center gap-1 rounded-md px-2 text-[11.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-pressed)] whitespace-nowrap"
                >
                  <FileOutput size={13} />
                  <span className="hidden sm:inline">Convert</span>
                  <ChevronDown size={12} />
                </button>
                {convertOpen && (
                  <div
                    role="menu"
                    aria-label="Conversion targets"
                    className="absolute top-8 right-0 z-50 w-44 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] py-1 shadow-xl"
                  >
                    {convertTargets.map((target) => (
                      <button
                        key={target}
                        type="button"
                        role="menuitem"
                        onClick={() => {
                          setConvertOpen(false);
                          onStartConvert(activeDoc, target);
                        }}
                        className="flex w-full items-center justify-between px-3 py-2 text-left text-[12.5px] text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                      >
                        <span>Convert to {target.toUpperCase()}</span>
                        <span className="text-[10.5px] text-[var(--pc-text-tertiary)]">Copy</span>
                      </button>
                    ))}
                  </div>
                )}
              </>
            )}
          </div>
        )}

        <button
          type="button"
          onClick={() => onOpenCompare(activeDoc)}
          aria-label="Compare documents"
          className="flex h-7 items-center gap-1 rounded-md px-2 text-[11.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-pressed)] whitespace-nowrap"
        >
          <FileDiff size={13} />
          <span className="hidden sm:inline">Compare</span>
        </button>

        {onToggleAi && (
          <button
            type="button"
            onClick={onToggleAi}
            aria-pressed={aiOpen}
            aria-label="Toggle local assistant panel"
            className={`flex h-7 items-center gap-1 rounded-md px-2 text-[11.5px] font-medium whitespace-nowrap ${
              aiOpen
                ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                : 'text-[var(--pc-text)] hover:bg-[var(--pc-pressed)]'
            }`}
          >
            <Sparkles size={13} />
            <span className="hidden sm:inline">Assistant</span>
          </button>
        )}

        <button
          type="button"
          onClick={() => onOpenInfo(activeDoc)}
          aria-label="Format capabilities and info"
          className="flex h-7 items-center gap-1 rounded-md px-2 text-[11.5px] font-medium text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)] whitespace-nowrap"
        >
          <Info size={13} />
          <span className="hidden md:inline">Info</span>
        </button>

        {(jobs.length > 0 || runningJobs > 0) && (
          <button
            type="button"
            onClick={onOpenJobs}
            aria-label={`Background tasks (${jobs.length})`}
            className={`flex h-7 items-center gap-1 rounded-md px-2 text-[11.5px] font-semibold whitespace-nowrap ${
              failedJobs > 0
                ? 'bg-rose-500/12 text-rose-700 dark:text-rose-300'
                : runningJobs > 0
                  ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                  : 'text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]'
            }`}
          >
            {runningJobs > 0 ? <Loader2 size={13} className="animate-spin" /> : <Activity size={13} />}
            <span className="tabular-nums">
              {runningJobs > 0
                ? `${runningJobs} running`
                : `${jobs.length} ${jobs.length === 1 ? 'job' : 'jobs'}`}
            </span>
          </button>
        )}
      </div>
    </div>
  );
}

// --- Background Conversion Jobs Drawer ---

interface ConversionJobsDrawerProps {
  open: boolean;
  jobs: readonly ConversionJobSnapshot[];
  onClose: () => void;
  onCancel: (jobId: string) => void;
  onRetry: (jobId: string) => void;
  onDismiss: (jobId: string) => void;
  onClearFinished: () => void;
  onOpenOutputDoc: (docId: string) => void;
}

export function ConversionJobsDrawer({
  open,
  jobs,
  onClose,
  onCancel,
  onRetry,
  onDismiss,
  onClearFinished,
  onOpenOutputDoc,
}: ConversionJobsDrawerProps) {
  if (!open) return null;
  const hasFinished = jobs.some((j) => j.status !== 'queued' && j.status !== 'running');

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Background conversion jobs"
      className="fixed inset-0 z-[75] flex justify-end bg-[var(--pc-scrim)]"
      onClick={onClose}
    >
      <div
        className="flex h-full w-full max-w-md flex-col border-l border-[var(--pc-divider)] bg-[var(--pc-surface)] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <header className="flex h-14 shrink-0 items-center justify-between border-b border-[var(--pc-divider)] px-4">
          <div className="flex items-center gap-2">
            <Activity size={17} className="text-[var(--pc-accent)]" />
            <h2 className="text-[15px] font-semibold text-[var(--pc-label)]">Background Conversions</h2>
          </div>
          <div className="flex items-center gap-1">
            {hasFinished && (
              <button
                type="button"
                onClick={onClearFinished}
                className="rounded-md px-2 py-1 text-[12px] font-medium text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]"
              >
                Clear finished
              </button>
            )}
            <button
              type="button"
              onClick={onClose}
              aria-label="Close jobs drawer"
              className="flex h-8 w-8 items-center justify-center rounded-md text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
            >
              <X size={18} />
            </button>
          </div>
        </header>

        <div className="flex-1 space-y-2.5 overflow-y-auto p-4">
          {jobs.length === 0 ? (
            <div className="rounded-xl border border-dashed border-[var(--pc-divider)] p-6 text-center text-[13px] text-[var(--pc-text-secondary)]">
              No conversion jobs yet. Original files are always preserved when converting DOCX, XLSX, or PPTX.
            </div>
          ) : (
            jobs.map((job) => {
              const pct = Math.round(job.progress * 100);
              return (
                <div
                  key={job.id}
                  className="rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3.5"
                >
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-[13px] font-semibold text-[var(--pc-label)]">
                        {job.sourceName}
                      </div>
                      <div className="mt-0.5 text-[11.5px] text-[var(--pc-text-secondary)]">
                        {job.sourceFormat.toUpperCase()} → {job.targetFormat.toUpperCase()} · {job.stage}
                      </div>
                    </div>
                    <div className="shrink-0">
                      {job.status === 'running' || job.status === 'queued' ? (
                        <Loader2 size={16} className="animate-spin text-[var(--pc-accent)]" />
                      ) : job.status === 'completed' ? (
                        <CheckCircle2 size={16} className="text-emerald-600 dark:text-emerald-400" />
                      ) : job.status === 'cancelled' ? (
                        <XCircle size={16} className="text-[var(--pc-text-tertiary)]" />
                      ) : (
                        <AlertCircle size={16} className="text-rose-600 dark:text-rose-400" />
                      )}
                    </div>
                  </div>

                  {(job.status === 'running' || job.status === 'queued') && (
                    <div className="mt-2.5">
                      <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--pc-divider)]">
                        <div
                          className="h-full bg-[var(--pc-accent)] transition-all duration-150"
                          style={{ width: `${Math.max(4, pct)}%` }}
                        />
                      </div>
                      <div className="mt-1.5 flex items-center justify-between text-[11px] text-[var(--pc-text-tertiary)] tabular-nums">
                        <span>{pct}%</span>
                        <button
                          type="button"
                          onClick={() => onCancel(job.id)}
                          className="font-semibold text-rose-600 hover:underline dark:text-rose-400"
                        >
                          Cancel
                        </button>
                      </div>
                    </div>
                  )}

                  {job.error && (
                    <p className="mt-2 rounded-lg bg-rose-500/10 px-2.5 py-1.5 text-[11.5px] text-rose-700 dark:text-rose-300">
                      {job.error}
                    </p>
                  )}

                  {job.warnings.length > 0 && (
                    <p className="mt-2 text-[11.5px] text-amber-700 dark:text-amber-300">
                      {job.warnings.length} compatibility warning(s): {job.warnings[0]}
                    </p>
                  )}

                  {(job.status === 'completed' || job.status === 'failed' || job.status === 'cancelled') && (
                    <div className="mt-2.5 flex items-center justify-end gap-2">
                      {job.status === 'completed' && job.outputDocId && (
                        <button
                          type="button"
                          onClick={() => {
                            onOpenOutputDoc(job.outputDocId!);
                            onClose();
                          }}
                          className="rounded-lg bg-[var(--pc-accent)] px-2.5 py-1 text-[11.5px] font-semibold text-white hover:opacity-90"
                        >
                          Open {job.targetFormat.toUpperCase()}
                        </button>
                      )}
                      {(job.status === 'failed' || job.status === 'cancelled') && (
                        <button
                          type="button"
                          onClick={() => onRetry(job.id)}
                          className="flex items-center gap-1 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 py-1 text-[11.5px] font-semibold text-[var(--pc-text)] hover:bg-[var(--pc-pressed)]"
                        >
                          <RefreshCw size={12} />
                          Retry
                        </button>
                      )}
                      <button
                        type="button"
                        onClick={() => onDismiss(job.id)}
                        className="rounded-lg px-2 py-1 text-[11.5px] text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]"
                      >
                        Dismiss
                      </button>
                    </div>
                  )}
                </div>
              );
            })
          )}
        </div>
      </div>
    </div>
  );
}

// --- Document Compare Modal ---

interface DocumentCompareModalProps {
  leftDoc: StoredDocMeta;
  libraryDocs: StoredDocMeta[];
  onClose: () => void;
}

export function DocumentCompareModal({
  leftDoc,
  libraryDocs,
  onClose,
}: DocumentCompareModalProps) {
  const candidates = useMemo(
    () =>
      libraryDocs
        .filter((d) => !d.deletedAt && d.id !== leftDoc.id)
        .sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0)),
    [libraryDocs, leftDoc.id]
  );

  const [rightDocId, setRightDocId] = useState<string>(() => candidates[0]?.id ?? '');
  const [onlyChanges, setOnlyChanges] = useState(true);
  const [comparing, setComparing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [report, setReport] = useState<DocumentComparisonReport | null>(null);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [onClose]);

  const runCompare = async () => {
    const rightDoc = candidates.find((c) => c.id === rightDocId);
    if (!rightDoc) return;
    setComparing(true);
    setError(null);
    try {
      const [leftBytes, rightBytes] = await Promise.all([
        loadDocBytes(leftDoc.id),
        loadDocBytes(rightDoc.id),
      ]);
      if (!leftBytes || !rightBytes) {
        setError('Could not load bytes for one or both documents.');
        return;
      }
      const next = await compareDocuments(
        { name: leftDoc.name, format: resolveDocFormat(leftDoc), bytes: leftBytes },
        { name: rightDoc.name, format: resolveDocFormat(rightDoc), bytes: rightBytes },
        { pdfTextExtractor: extractPdfTexts }
      );
      setReport(next);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Comparison failed.');
    } finally {
      setComparing(false);
    }
  };

  const visibleItems = useMemo(() => {
    if (!report) return [];
    return onlyChanges ? report.items.filter((it) => it.kind !== 'equal') : report.items;
  }, [onlyChanges, report]);

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Compare documents"
      className="fixed inset-0 z-[75] flex items-center justify-center bg-[var(--pc-scrim)] p-3 sm:p-6"
      onClick={onClose}
    >
      <div
        className="flex max-h-[88vh] w-full max-w-3xl flex-col overflow-hidden rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <header className="flex h-14 shrink-0 items-center justify-between border-b border-[var(--pc-divider)] px-5">
          <div className="flex items-center gap-2">
            <FileDiff size={18} className="text-[var(--pc-accent)]" />
            <h2 className="text-[16px] font-semibold text-[var(--pc-label)]">Compare Documents</h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close compare dialog"
            className="flex h-8 w-8 items-center justify-center rounded-md text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
          >
            <X size={18} />
          </button>
        </header>

        <div className="flex-1 space-y-4 overflow-y-auto p-5">
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div className="rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3">
              <div className="text-[11px] font-semibold text-[var(--pc-text-secondary)]">Base document</div>
              <div className="mt-1 flex items-center gap-2">
                <span className={`rounded px-1.5 py-0.5 text-[10px] font-bold uppercase ${formatColorClasses(resolveDocFormat(leftDoc))}`}>
                  {resolveDocFormat(leftDoc)}
                </span>
                <span className="truncate text-[13px] font-semibold text-[var(--pc-label)]">{leftDoc.name}</span>
              </div>
            </div>

            <div className="rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3">
              <label htmlFor="pc016-compare-right" className="block text-[11px] font-semibold text-[var(--pc-text-secondary)]">
                Compare against
              </label>
              {candidates.length === 0 ? (
                <div className="mt-1 text-[12.5px] text-[var(--pc-text-tertiary)]">
                  Import or save a second document first.
                </div>
              ) : (
                <select
                  id="pc016-compare-right"
                  value={rightDocId}
                  onChange={(e) => {
                    setRightDocId(e.target.value);
                    setReport(null);
                  }}
                  className="mt-1 h-8 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 text-[12.5px] text-[var(--pc-text)]"
                >
                  {candidates.map((doc) => (
                    <option key={doc.id} value={doc.id}>
                      [{resolveDocFormat(doc).toUpperCase()}] {doc.name}
                    </option>
                  ))}
                </select>
              )}
            </div>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2">
            <label className="flex items-center gap-2 text-[12.5px] text-[var(--pc-text-secondary)]">
              <input
                type="checkbox"
                checked={onlyChanges}
                onChange={(e) => setOnlyChanges(e.target.checked)}
                className="h-4 w-4 accent-[var(--pc-accent)]"
              />
              Show differences only
            </label>
            <button
              type="button"
              onClick={() => void runCompare()}
              disabled={!rightDocId || comparing}
              className="flex h-9 items-center gap-1.5 rounded-full bg-[var(--pc-accent)] px-4 text-[13px] font-semibold text-white hover:opacity-90 disabled:opacity-50"
            >
              {comparing && <Loader2 size={14} className="animate-spin" />}
              <span>{comparing ? 'Comparing…' : 'Run comparison'}</span>
            </button>
          </div>

          {error && (
            <div className="rounded-xl border border-rose-500/30 bg-rose-500/10 p-3 text-[13px] text-rose-700 dark:text-rose-300">
              {error}
            </div>
          )}

          {report && (
            <div className="space-y-3">
              <div className="flex flex-wrap items-center gap-3 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3.5 py-2.5 text-[12.5px]">
                <span className="font-semibold text-[var(--pc-label)]">
                  {report.mode === 'xlsx-structured'
                    ? 'Structured sheet/cell/formula diff'
                    : report.mode === 'pptx-structured'
                      ? 'Structured slide/notes diff'
                      : 'Text line diff'}
                </span>
                <span className="text-[var(--pc-text-secondary)] tabular-nums">
                  {report.summary.identical
                    ? 'No differences detected'
                    : `+${report.summary.added} added · −${report.summary.removed} removed · ~${report.summary.modified} modified · ${report.summary.unchanged} unchanged`}
                </span>
              </div>

              <div className="max-h-72 overflow-y-auto rounded-xl border border-[var(--pc-divider)]">
                {visibleItems.length === 0 ? (
                  <div className="p-5 text-center text-[13px] text-[var(--pc-text-secondary)]">
                    No differences matched the selected filter.
                  </div>
                ) : (
                  <div className="divide-y divide-[var(--pc-divider)]">
                    {visibleItems.map((item, idx) => (
                      <div
                        key={idx}
                        className={`px-3.5 py-2 text-[12.5px] ${
                          item.kind === 'added'
                            ? 'bg-emerald-500/8'
                            : item.kind === 'removed'
                              ? 'bg-rose-500/8'
                              : item.kind === 'modified'
                                ? 'bg-amber-500/8'
                                : ''
                        }`}
                      >
                        <div className="flex items-center justify-between gap-2">
                          <span className="font-semibold text-[var(--pc-label)]">{item.location}</span>
                          <span className="text-[10.5px] font-bold uppercase text-[var(--pc-text-tertiary)]">
                            {item.kind}
                          </span>
                        </div>
                        {item.kind === 'modified' ? (
                          <div className="mt-1 space-y-0.5 font-mono text-[11.5px]">
                            <div className="flex gap-1.5 text-rose-700 dark:text-rose-300">
                              <span aria-hidden="true" className="w-2.5 shrink-0 select-none opacity-65">−</span>
                              <span className="min-w-0 break-words">{item.before}</span>
                            </div>
                            <div className="flex gap-1.5 text-emerald-700 dark:text-emerald-300">
                              <span aria-hidden="true" className="w-2.5 shrink-0 select-none opacity-65">+</span>
                              <span className="min-w-0 break-words">{item.after}</span>
                            </div>
                          </div>
                        ) : item.kind === 'removed' ? (
                          <div className="mt-0.5 flex gap-1.5 font-mono text-[11.5px] text-rose-700 dark:text-rose-300">
                            <span aria-hidden="true" className="w-2.5 shrink-0 select-none opacity-65">−</span>
                            <span className="min-w-0 break-words">{item.before}</span>
                          </div>
                        ) : item.kind === 'added' ? (
                          <div className="mt-0.5 flex gap-1.5 font-mono text-[11.5px] text-emerald-700 dark:text-emerald-300">
                            <span aria-hidden="true" className="w-2.5 shrink-0 select-none opacity-65">+</span>
                            <span className="min-w-0 break-words">{item.after}</span>
                          </div>
                        ) : (
                          <div className="mt-0.5 truncate font-mono text-[11.5px] text-[var(--pc-text-secondary)]">
                            {item.before}
                          </div>
                        )}
                      </div>
                    ))}
                  </div>
                )}
              </div>

              {report.limitations.length > 0 && (
                <ul className="space-y-1 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)]/60 p-3 text-[11.5px] text-[var(--pc-text-secondary)]">
                  {report.limitations.map((lim, i) => (
                    <li key={i}>• {lim}</li>
                  ))}
                  {report.truncated && <li>• Large diff output truncated to 250 items for responsiveness.</li>}
                </ul>
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

// --- Format Capabilities & Info Modal ---

interface DocumentInfoModalProps {
  doc: StoredDocMeta;
  onClose: () => void;
}

export function DocumentInfoModal({ doc, onClose }: DocumentInfoModalProps) {
  const format = resolveDocFormat(doc);
  const caps = getCapabilitiesForFormat(format);
  const route = getWorkspaceForFormat(format);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [onClose]);

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Document info and capabilities"
      className="fixed inset-0 z-[75] flex items-center justify-center bg-[var(--pc-scrim)] p-4"
      onClick={onClose}
    >
      <div
        className="w-full max-w-lg overflow-hidden rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <header className="flex h-14 items-center justify-between border-b border-[var(--pc-divider)] px-5">
          <div className="flex items-center gap-2">
            <ShieldCheck size={18} className="text-[var(--pc-accent)]" />
            <h2 className="text-[16px] font-semibold text-[var(--pc-label)]">Workspace &amp; Format Info</h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close info dialog"
            className="flex h-8 w-8 items-center justify-center rounded-md text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
          >
            <X size={18} />
          </button>
        </header>

        <div className="space-y-4 p-5 text-[13px]">
          <div className="flex items-center gap-3">
            <span className={`rounded-md px-2 py-1 text-[11px] font-bold uppercase ${formatColorClasses(format)}`}>
              {format}
            </span>
            <div className="min-w-0">
              <div className="truncate font-semibold text-[var(--pc-label)]">{doc.name}</div>
              <div className="text-[12px] text-[var(--pc-text-secondary)]">
                {route.label} · {formatBytes(doc.size)} · v{doc.version ?? 1}
              </div>
            </div>
          </div>

          <div className="grid grid-cols-2 gap-2 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3 text-[12px]">
            <div>
              <span className="text-[var(--pc-text-tertiary)]">Preview: </span>
              <span className="font-semibold capitalize text-[var(--pc-label)]">{caps.preview}</span>
            </div>
            <div>
              <span className="text-[var(--pc-text-tertiary)]">Editing: </span>
              <span className="font-semibold capitalize text-[var(--pc-label)]">{caps.nativeEditing}</span>
            </div>
            <div>
              <span className="text-[var(--pc-text-tertiary)]">To PDF: </span>
              <span className="font-semibold capitalize text-[var(--pc-label)]">
                {format === 'pdf' ? 'Source' : caps.pdfConversion}
              </span>
            </div>
            <div>
              <span className="text-[var(--pc-text-tertiary)]">Search: </span>
              <span className="font-semibold capitalize text-[var(--pc-label)]">{caps.search}</span>
            </div>
            <div className="col-span-2">
              <span className="text-[var(--pc-text-tertiary)]">Export targets: </span>
              <span className="font-semibold uppercase text-[var(--pc-label)]">
                {caps.supportedExportFormats.join(', ')}
              </span>
            </div>
          </div>

          <div className="space-y-1.5">
            <div className="text-[12px] font-semibold text-[var(--pc-label)]">Honest limitations &amp; preservation</div>
            <ul className="space-y-1 text-[12px] leading-relaxed text-[var(--pc-text-secondary)]">
              {caps.limitations.map((line, i) => (
                <li key={i}>• {line}</li>
              ))}
            </ul>
          </div>
        </div>
      </div>
    </div>
  );
}
