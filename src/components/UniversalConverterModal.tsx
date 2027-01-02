import { useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Download,
  FileOutput,
  FolderPlus,
  Loader2,
  RefreshCw,
  ShieldCheck,
  Trash2,
  Upload,
  X,
  XCircle,
} from 'lucide-react';
import {
  COMPRESSION_PRESETS,
  DEFAULT_CONVERSION_OPTIONS,
  MARGIN_PRESETS,
  UNIVERSAL_CONVERTER_ACCEPT,
  buildBatchConversionSummary,
  buildConversionPreview,
  getOutputTargetsForInput,
  getTargetLabel,
  type ConversionOptions,
  type ConversionOutputTarget,
  type FidelityRating,
  type UniversalConversionResult,
} from '../conversion/conversionModel';
import { runUniversalConversion } from '../conversion/conversionPipeline';
import { createBrowserConversionBridges } from '../conversion/browserBridges';
import { createCancellationSource } from '../document/runtime';
import type { DocumentFormat } from '../document/types';
import { inferFormatFromFileName, resolveWorkspaceRoute } from '../document/workspaceRouter';
import { downloadBytes } from '../lib/pdfEngine';
import { loadDocBytes } from '../lib/storage';
import { formatBytes } from '../theme';
import type { StoredDocMeta } from '../types';

export interface ConverterQueueItem {
  id: string;
  fileName: string;
  sourceFormat: DocumentFormat;
  sourceBytes: Uint8Array;
  sourceDocId?: string;
  mimeTypeHint?: string;
  status: 'queued' | 'running' | 'completed' | 'failed' | 'cancelled';
  progress: number;
  stage: string;
  error?: string;
  result?: UniversalConversionResult;
}

interface UniversalConverterModalProps {
  open: boolean;
  libraryDocs: StoredDocMeta[];
  initialDoc?: StoredDocMeta | null;
  onClose: () => void;
  onSavePdfToLibrary: (name: string, bytes: Uint8Array, sourceName: string) => Promise<void>;
  onSaveOfficeToLibrary?: (
    format: 'docx' | 'xlsx' | 'pptx',
    name: string,
    bytes: Uint8Array,
    sourceName: string
  ) => Promise<void>;
  onToast: (message: string) => void;
}

const ALL_TARGETS: readonly ConversionOutputTarget[] = [
  'pdf',
  'original',
  'png',
  'jpg',
  'webp',
  'txt',
  'csv',
];

function ratingBadgeClass(rating: FidelityRating): string {
  switch (rating) {
    case 'high':
      return 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300';
    case 'moderate':
      return 'bg-blue-500/12 text-blue-700 dark:text-blue-300';
    case 'limited':
      return 'bg-amber-500/12 text-amber-700 dark:text-amber-300';
    case 'lossy':
      return 'bg-rose-500/12 text-rose-700 dark:text-rose-300';
  }
}

export function UniversalConverterModal({
  open,
  libraryDocs,
  initialDoc,
  onClose,
  onSavePdfToLibrary,
  onSaveOfficeToLibrary,
  onToast,
}: UniversalConverterModalProps) {
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const cancelRef = useRef<ReturnType<typeof createCancellationSource> | null>(null);
  const seqRef = useRef(1);

  const [items, setItems] = useState<ConverterQueueItem[]>([]);
  const [target, setTarget] = useState<ConversionOutputTarget>('pdf');
  const [options, setOptions] = useState<ConversionOptions>(DEFAULT_CONVERSION_OPTIONS);
  const [isRunning, setIsRunning] = useState(false);
  const [expandedReportId, setExpandedReportId] = useState<string | null>(null);
  const [showLibraryPicker, setShowLibraryPicker] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);

  const activeLibraryDocs = useMemo(
    () => libraryDocs.filter((d) => !d.deletedAt),
    [libraryDocs]
  );

  // Preload initialDoc when opened from SharedWorkspaceBar / FileOptionsSheet
  useEffect(() => {
    if (!open || !initialDoc) return;
    let cancelled = false;
    (async () => {
      try {
        const bytes = await loadDocBytes(initialDoc.id);
        if (cancelled || !bytes) return;
        const route = resolveWorkspaceRoute(bytes, initialDoc.name);
        setItems((prev) => {
          if (prev.some((p) => p.sourceDocId === initialDoc.id)) return prev;
          return [
            ...prev,
            {
              id: `uc-${seqRef.current++}`,
              fileName: initialDoc.name,
              sourceFormat: route.format,
              sourceBytes: bytes,
              sourceDocId: initialDoc.id,
              mimeTypeHint: route.mimeType,
              status: 'queued',
              progress: 0,
              stage: 'Ready',
            },
          ];
        });
      } catch {
        if (!cancelled) setLoadError(`Could not read "${initialDoc.name}".`);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [open, initialDoc]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [open, onClose]);

  const previewSourceFormat: DocumentFormat = items[0]?.sourceFormat ?? 'docx';
  const preview = useMemo(
    () => buildConversionPreview(previewSourceFormat, target, options),
    [previewSourceFormat, target, options]
  );

  const summary = useMemo(
    () =>
      buildBatchConversionSummary(
        items.map((it) => ({
          status: it.status,
          sourceBytes: it.sourceBytes.byteLength,
          outputBytes: it.result?.artifacts.reduce((s, a) => s + a.bytes.byteLength, 0),
          artifactCount: it.result?.artifacts.length,
        }))
      ),
    [items]
  );

  if (!open) return null;

  const handleAddFiles = async (fileList: FileList | null) => {
    if (!fileList || fileList.length === 0) return;
    setLoadError(null);
    const added: ConverterQueueItem[] = [];
    for (const file of Array.from(fileList)) {
      try {
        const bytes = new Uint8Array(await file.arrayBuffer());
        const route = resolveWorkspaceRoute(bytes, file.name, file.type);
        added.push({
          id: `uc-${seqRef.current++}`,
          fileName: file.name,
          sourceFormat: route.format,
          sourceBytes: bytes,
          mimeTypeHint: file.type || route.mimeType,
          status: 'queued',
          progress: 0,
          stage: 'Ready',
        });
      } catch (err) {
        setLoadError(err instanceof Error ? err.message : `Failed to load ${file.name}`);
      }
    }
    if (added.length > 0) setItems((prev) => [...prev, ...added]);
  };

  const handleAddLibraryDoc = async (doc: StoredDocMeta) => {
    if (items.some((i) => i.sourceDocId === doc.id)) return;
    setLoadError(null);
    const bytes = await loadDocBytes(doc.id);
    if (!bytes) {
      setLoadError(`Could not read bytes for "${doc.name}".`);
      return;
    }
    const fmt = (doc.format || inferFormatFromFileName(doc.name)) as DocumentFormat;
    setItems((prev) => [
      ...prev,
      {
        id: `uc-${seqRef.current++}`,
        fileName: doc.name,
        sourceFormat: fmt,
        sourceBytes: bytes,
        sourceDocId: doc.id,
        status: 'queued',
        progress: 0,
        stage: 'Ready',
      },
    ]);
  };

  const runQueue = async (onlyIds?: Set<string>) => {
    const pending = items.filter((it) =>
      onlyIds
        ? onlyIds.has(it.id)
        : it.status === 'queued' || it.status === 'failed' || it.status === 'cancelled'
    );
    const queue = onlyIds ? pending : pending.length > 0 ? pending : items;
    if (queue.length === 0) return;

    const csrc = createCancellationSource();
    cancelRef.current = csrc;
    setIsRunning(true);
    const bridges = createBrowserConversionBridges();

    for (const item of queue) {
      if (csrc.token.isCancelled) {
        setItems((prev) =>
          prev.map((it) =>
            it.id === item.id ? { ...it, status: 'cancelled', stage: 'Cancelled', error: 'Batch cancelled.' } : it
          )
        );
        continue;
      }

      setItems((prev) =>
        prev.map((it) =>
          it.id === item.id
            ? { ...it, status: 'running', progress: 0.05, stage: 'Starting…', error: undefined }
            : it
        )
      );

      try {
        const res = await runUniversalConversion({
          fileName: item.fileName,
          bytes: item.sourceBytes,
          mimeTypeHint: item.mimeTypeHint,
          target,
          options,
          bridges,
          cancellationToken: csrc.token,
          onProgress: (p) => {
            if (csrc.token.isCancelled) return;
            setItems((prev) =>
              prev.map((it) =>
                it.id === item.id
                  ? { ...it, progress: Math.max(it.progress, p.fraction), stage: p.stage }
                  : it
              )
            );
          },
        });
        setItems((prev) =>
          prev.map((it) =>
            it.id === item.id
              ? {
                  ...it,
                  status: 'completed',
                  progress: 1,
                  stage: res.validation.valid
                    ? `Validated (${res.artifacts.length} file${res.artifacts.length === 1 ? '' : 's'})`
                    : 'Completed with validation issues',
                  result: res,
                }
              : it
          )
        );
      } catch (err) {
        const cancelled = csrc.token.isCancelled;
        setItems((prev) =>
          prev.map((it) =>
            it.id === item.id
              ? {
                  ...it,
                  status: cancelled ? 'cancelled' : 'failed',
                  stage: cancelled ? 'Cancelled' : 'Failed',
                  error: err instanceof Error ? err.message : String(err),
                }
              : it
          )
        );
      }
    }

    cancelRef.current = null;
    setIsRunning(false);
    onToast('Batch conversion finished');
  };

  const handleCancelBatch = () => {
    cancelRef.current?.cancel('Cancelled by user.');
  };

  const handleDownloadResult = (res: UniversalConversionResult) => {
    for (const art of res.artifacts) {
      downloadBytes(art.bytes, art.fileName, art.mimeType);
    }
    onToast(`Downloaded ${res.artifacts.length} file${res.artifacts.length === 1 ? '' : 's'}`);
  };

  const handleSaveResultToLibrary = async (res: UniversalConversionResult) => {
    const primary = res.primaryArtifact;
    if (primary.format === 'pdf') {
      await onSavePdfToLibrary(primary.fileName, primary.bytes, res.sourceName);
      onToast(`Saved ${primary.fileName} to library`);
    } else if (
      onSaveOfficeToLibrary &&
      (primary.format === 'docx' || primary.format === 'xlsx' || primary.format === 'pptx')
    ) {
      await onSaveOfficeToLibrary(primary.format, primary.fileName, primary.bytes, res.sourceName);
      onToast(`Saved ${primary.fileName} to library`);
    } else {
      handleDownloadResult(res);
    }
  };

  const targetCounts = (t: ConversionOutputTarget) => {
    if (items.length === 0) return { supported: true, count: 0 };
    const count = items.filter((it) => getOutputTargetsForInput(it.sourceFormat).includes(t)).length;
    return { supported: count > 0, count };
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Universal offline document converter"
      className="fixed inset-0 z-[80] flex items-center justify-center bg-[var(--pc-scrim)] p-2 sm:p-5"
      onClick={onClose}
    >
      <div
        className="flex max-h-[94vh] w-full max-w-5xl flex-col overflow-hidden rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <header className="flex h-14 shrink-0 items-center justify-between border-b border-[var(--pc-divider)] px-4 sm:px-5">
          <div className="flex min-w-0 items-center gap-2.5">
            <FileOutput size={19} className="shrink-0 text-[var(--pc-accent)]" />
            <div className="min-w-0">
              <h2 className="truncate text-[15.5px] font-semibold text-[var(--pc-label)]">
                Universal Offline Converter
              </h2>
              <p className="hidden truncate text-[11.5px] text-[var(--pc-text-secondary)] sm:block">
                11 input formats · Batch queue · On-device only · Source files preserved
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close converter"
            className="flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
          >
            <X size={18} />
          </button>
        </header>

        <div className="grid flex-1 grid-cols-1 overflow-y-auto lg:grid-cols-[1fr_310px] lg:overflow-hidden">
          {/* Left: File Queue & Results */}
          <div className="flex flex-col border-b border-[var(--pc-divider)] p-4 sm:p-5 lg:overflow-y-auto lg:border-r lg:border-b-0">
            <div className="flex flex-wrap items-center gap-2">
              <input
                ref={fileInputRef}
                type="file"
                multiple
                accept={UNIVERSAL_CONVERTER_ACCEPT}
                className="hidden"
                onChange={(e) => {
                  void handleAddFiles(e.target.files);
                  e.target.value = '';
                }}
              />
              <button
                type="button"
                onClick={() => fileInputRef.current?.click()}
                className="flex h-9 items-center gap-1.5 rounded-full bg-[var(--pc-accent)] px-4 text-[13px] font-semibold text-white hover:opacity-90"
              >
                <Upload size={14} />
                <span>Add files</span>
              </button>
              <button
                type="button"
                onClick={() => setShowLibraryPicker((v) => !v)}
                className="flex h-9 items-center gap-1.5 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3.5 text-[13px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-pressed)]"
              >
                <FolderPlus size={14} />
                <span>From library ({activeLibraryDocs.length})</span>
              </button>
              {items.length > 0 && !isRunning && (
                <button
                  type="button"
                  onClick={() => {
                    setItems([]);
                    setExpandedReportId(null);
                  }}
                  className="ml-auto text-[12px] font-medium text-[var(--pc-text-secondary)] hover:text-[var(--pc-text)]"
                >
                  Clear queue
                </button>
              )}
            </div>

            {showLibraryPicker && (
              <div className="mt-3 max-h-44 overflow-y-auto rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-2">
                {activeLibraryDocs.length === 0 ? (
                  <div className="p-3 text-center text-[12.5px] text-[var(--pc-text-secondary)]">
                    No documents in library yet.
                  </div>
                ) : (
                  <div className="space-y-1">
                    {activeLibraryDocs.map((doc) => {
                      const fmt = (doc.format || inferFormatFromFileName(doc.name)).toUpperCase();
                      const alreadyAdded = items.some((i) => i.sourceDocId === doc.id);
                      return (
                        <button
                          key={doc.id}
                          type="button"
                          disabled={alreadyAdded}
                          onClick={() => void handleAddLibraryDoc(doc)}
                          className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-[12.5px] hover:bg-[var(--pc-surface)] disabled:opacity-50"
                        >
                          <span className="w-11 shrink-0 rounded bg-[var(--pc-accent-soft)] py-0.5 text-center text-[9.5px] font-bold text-[var(--pc-accent)]">
                            {fmt}
                          </span>
                          <span className="min-w-0 flex-1 truncate text-[var(--pc-text)]">{doc.name}</span>
                          <span className="shrink-0 text-[11px] text-[var(--pc-text-tertiary)]">
                            {alreadyAdded ? 'Added' : formatBytes(doc.size)}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>
            )}

            {loadError && (
              <div className="mt-3 rounded-xl border border-rose-500/30 bg-rose-500/10 px-3 py-2 text-[12.5px] text-rose-700 dark:text-rose-300">
                {loadError}
              </div>
            )}

            {/* Queue List */}
            <div className="mt-4 flex-1 space-y-2.5">
              {items.length === 0 ? (
                <div className="rounded-2xl border border-dashed border-[var(--pc-divider)] p-8 text-center">
                  <p className="text-[14px] font-semibold text-[var(--pc-label)]">
                    Drop or select files to convert offline
                  </p>
                  <p className="mt-1 text-[12.5px] text-[var(--pc-text-secondary)]">
                    Supports DOCX, XLSX, PPTX, TXT, CSV, Markdown, HTML, JPG, PNG, WebP, and PDF.
                  </p>
                </div>
              ) : (
                items.map((item) => {
                  const isSupported = getOutputTargetsForInput(item.sourceFormat).includes(target);
                  const res = item.result;
                  const isExpanded = expandedReportId === item.id;
                  return (
                    <div
                      key={item.id}
                      className="rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3"
                    >
                      <div className="flex items-start justify-between gap-2">
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-2">
                            <span className="shrink-0 rounded bg-[var(--pc-surface)] px-1.5 py-0.5 text-[10px] font-bold uppercase text-[var(--pc-text-secondary)] border border-[var(--pc-divider)]">
                              {item.sourceFormat}
                            </span>
                            <span className="truncate text-[13px] font-semibold text-[var(--pc-label)]">
                              {item.fileName}
                            </span>
                          </div>
                          <div className="mt-0.5 text-[11.5px] text-[var(--pc-text-secondary)]">
                            {formatBytes(item.sourceBytes.byteLength)} · {item.stage}
                            {!isSupported && item.status === 'queued' && (
                              <span className="ml-1.5 font-medium text-amber-700 dark:text-amber-300">
                                (Target unsupported)
                              </span>
                            )}
                          </div>
                        </div>

                        <div className="flex shrink-0 items-center gap-1">
                          {item.status === 'running' ? (
                            <Loader2 size={16} className="animate-spin text-[var(--pc-accent)]" />
                          ) : item.status === 'completed' ? (
                            <CheckCircle2 size={16} className="text-emerald-600 dark:text-emerald-400" />
                          ) : item.status === 'cancelled' ? (
                            <XCircle size={16} className="text-[var(--pc-text-tertiary)]" />
                          ) : item.status === 'failed' ? (
                            <AlertTriangle size={16} className="text-rose-600 dark:text-rose-400" />
                          ) : null}

                          {!isRunning && (
                            <button
                              type="button"
                              aria-label={`Remove ${item.fileName}`}
                              onClick={() => setItems((prev) => prev.filter((x) => x.id !== item.id))}
                              className="flex h-7 w-7 items-center justify-center rounded text-[var(--pc-text-tertiary)] hover:bg-[var(--pc-pressed)] hover:text-rose-600"
                            >
                              <Trash2 size={13} />
                            </button>
                          )}
                        </div>
                      </div>

                      {item.status === 'running' && (
                        <div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-[var(--pc-divider)]">
                          <div
                            className="h-full bg-[var(--pc-accent)] transition-all duration-150"
                            style={{ width: `${Math.max(5, Math.round(item.progress * 100))}%` }}
                          />
                        </div>
                      )}

                      {item.error && (
                        <div className="mt-2 rounded-lg bg-rose-500/10 px-2.5 py-1.5 text-[11.5px] text-rose-700 dark:text-rose-300">
                          {item.error}
                        </div>
                      )}

                      {(item.status === 'failed' || item.status === 'cancelled') && !isRunning && (
                        <div className="mt-2 flex justify-end">
                          <button
                            type="button"
                            onClick={() => void runQueue(new Set([item.id]))}
                            className="flex items-center gap-1 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 py-1 text-[11.5px] font-semibold text-[var(--pc-text)] hover:bg-[var(--pc-pressed)]"
                          >
                            <RefreshCw size={12} />
                            Retry
                          </button>
                        </div>
                      )}

                      {res && (
                        <div className="mt-2.5 space-y-2 border-t border-[var(--pc-divider)] pt-2">
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
                              <span
                                className={`inline-flex items-center gap-1 rounded px-1.5 py-0.5 font-semibold ${
                                  res.validation.valid
                                    ? 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300'
                                    : 'bg-rose-500/12 text-rose-700 dark:text-rose-300'
                                }`}
                              >
                                <ShieldCheck size={11} />
                                {res.validation.valid ? 'Validated' : 'Check warnings'}
                              </span>
                              <span className={`rounded px-1.5 py-0.5 font-semibold uppercase ${ratingBadgeClass(res.fidelity.rating)}`}>
                                Fidelity: {res.fidelity.rating}
                              </span>
                              <span className="text-[var(--pc-text-tertiary)] tabular-nums">
                                {formatBytes(res.fidelity.outputBytes)} ({res.fidelity.sizeRatio}×)
                              </span>
                            </div>

                            <div className="flex items-center gap-1.5">
                              <button
                                type="button"
                                onClick={() => setExpandedReportId(isExpanded ? null : item.id)}
                                className="flex items-center gap-0.5 rounded px-2 py-1 text-[11.5px] font-medium text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]"
                              >
                                Report
                                {isExpanded ? <ChevronUp size={12} /> : <ChevronDown size={12} />}
                              </button>
                              {(res.primaryArtifact.format === 'pdf' ||
                                (onSaveOfficeToLibrary &&
                                  (res.primaryArtifact.format === 'docx' ||
                                    res.primaryArtifact.format === 'xlsx' ||
                                    res.primaryArtifact.format === 'pptx'))) && (
                                <button
                                  type="button"
                                  onClick={() => void handleSaveResultToLibrary(res)}
                                  className="rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 py-1 text-[11.5px] font-semibold text-[var(--pc-text)] hover:bg-[var(--pc-pressed)]"
                                >
                                  Save copy
                                </button>
                              )}
                              <button
                                type="button"
                                onClick={() => handleDownloadResult(res)}
                                className="flex items-center gap-1 rounded-lg bg-[var(--pc-accent)] px-2.5 py-1 text-[11.5px] font-semibold text-white hover:opacity-90"
                              >
                                <Download size={12} />
                                Download
                              </button>
                            </div>
                          </div>

                          {isExpanded && (
                            <div className="space-y-1.5 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-2.5 text-[11.5px] text-[var(--pc-text-secondary)]">
                              {res.fidelity.preservedElements.length > 0 && (
                                <div>
                                  <span className="font-semibold text-emerald-700 dark:text-emerald-300">Preserved: </span>
                                  {res.fidelity.preservedElements.join('; ')}
                                </div>
                              )}
                              {res.fidelity.approximatedElements.length > 0 && (
                                <div>
                                  <span className="font-semibold text-blue-700 dark:text-blue-300">Approximated: </span>
                                  {res.fidelity.approximatedElements.join('; ')}
                                </div>
                              )}
                              {res.fidelity.droppedElements.length > 0 && (
                                <div>
                                  <span className="font-semibold text-rose-700 dark:text-rose-300">Dropped: </span>
                                  {res.fidelity.droppedElements.join('; ')}
                                </div>
                              )}
                              {res.fidelity.unsupportedElements.length > 0 && (
                                <div>
                                  <span className="font-semibold text-amber-700 dark:text-amber-300">Unsupported: </span>
                                  {res.fidelity.unsupportedElements.join('; ')}
                                </div>
                              )}
                              {res.fidelity.warnings.length > 0 && (
                                <ul className="space-y-0.5 text-amber-700 dark:text-amber-300">
                                  {res.fidelity.warnings.map((w, i) => (
                                    <li key={i}>• {w}</li>
                                  ))}
                                </ul>
                              )}
                              <div className="border-t border-[var(--pc-divider)] pt-1.5 text-[11px] text-[var(--pc-text-tertiary)]">
                                {res.fidelity.disclaimer}
                              </div>
                            </div>
                          )}
                        </div>
                      )}
                    </div>
                  );
                })
              )}
            </div>
          </div>

          {/* Right: Conversion Settings & Live Layout Preview */}
          <aside className="flex flex-col gap-4 bg-[var(--pc-surface-raised)]/40 p-4 sm:p-5 lg:overflow-y-auto">
            <div>
              <label htmlFor="pc017-target" className="block text-[12px] font-semibold text-[var(--pc-label)]">
                Output format
              </label>
              <select
                id="pc017-target"
                value={target}
                onChange={(e) => setTarget(e.target.value as ConversionOutputTarget)}
                disabled={isRunning}
                className="mt-1 h-9 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 text-[13px] text-[var(--pc-text)]"
              >
                {ALL_TARGETS.map((t) => {
                  const info = targetCounts(t);
                  return (
                    <option key={t} value={t}>
                      {getTargetLabel(t)}
                      {items.length > 0 ? ` (${info.count}/${items.length} compatible)` : ''}
                    </option>
                  );
                })}
              </select>
            </div>

            <div>
              <label htmlFor="pc017-range" className="block text-[12px] font-semibold text-[var(--pc-label)]">
                Page / sheet range <span className="font-normal text-[var(--pc-text-tertiary)]">(optional)</span>
              </label>
              <input
                id="pc017-range"
                type="text"
                value={options.pageRange ?? ''}
                onChange={(e) => setOptions((o) => ({ ...o, pageRange: e.target.value }))}
                placeholder="e.g. 1-3, 5"
                disabled={isRunning}
                className="mt-1 h-9 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 text-[13px] text-[var(--pc-text)]"
              />
            </div>

            <div className="grid grid-cols-2 gap-2.5">
              <div>
                <label htmlFor="pc017-pagesize" className="block text-[12px] font-semibold text-[var(--pc-label)]">
                  Page size
                </label>
                <select
                  id="pc017-pagesize"
                  value={options.pageSize}
                  onChange={(e) => setOptions((o) => ({ ...o, pageSize: e.target.value as ConversionOptions['pageSize'] }))}
                  disabled={isRunning}
                  className="mt-1 h-9 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 text-[12.5px] text-[var(--pc-text)]"
                >
                  <option value="auto">Auto</option>
                  <option value="letter">US Letter</option>
                  <option value="a4">A4</option>
                  <option value="legal">Legal</option>
                </select>
              </div>
              <div>
                <label htmlFor="pc017-orient" className="block text-[12px] font-semibold text-[var(--pc-label)]">
                  Orientation
                </label>
                <select
                  id="pc017-orient"
                  value={options.orientation}
                  onChange={(e) => setOptions((o) => ({ ...o, orientation: e.target.value as ConversionOptions['orientation'] }))}
                  disabled={isRunning}
                  className="mt-1 h-9 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 text-[12.5px] text-[var(--pc-text)]"
                >
                  <option value="auto">Auto</option>
                  <option value="portrait">Portrait</option>
                  <option value="landscape">Landscape</option>
                </select>
              </div>
            </div>

            <div>
              <div className="flex items-center justify-between text-[12px]">
                <span className="font-semibold text-[var(--pc-label)]">Margins</span>
                <span className="text-[var(--pc-text-tertiary)] tabular-nums">{options.marginsPt} pt</span>
              </div>
              <div className="mt-1.5 grid grid-cols-4 gap-1">
                {MARGIN_PRESETS.map((m) => (
                  <button
                    key={m.id}
                    type="button"
                    disabled={isRunning}
                    onClick={() => setOptions((o) => ({ ...o, marginsPt: m.pt }))}
                    className={`h-7 rounded-md border text-[11px] font-medium transition-colors ${
                      options.marginsPt === m.pt
                        ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                        : 'border-[var(--pc-divider)] bg-[var(--pc-surface)] text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]'
                    }`}
                  >
                    {m.label}
                  </button>
                ))}
              </div>
            </div>

            <div>
              <span className="block text-[12px] font-semibold text-[var(--pc-label)]">Compression</span>
              <div className="mt-1.5 grid grid-cols-3 gap-1">
                {COMPRESSION_PRESETS.map((p) => (
                  <button
                    key={p.id}
                    type="button"
                    disabled={isRunning}
                    onClick={() =>
                      setOptions((o) => ({
                        ...o,
                        compression: p.id,
                        imageQuality: p.defaultJpegQuality,
                      }))
                    }
                    className={`h-8 rounded-md border text-[11.5px] font-medium transition-colors ${
                      options.compression === p.id
                        ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                        : 'border-[var(--pc-divider)] bg-[var(--pc-surface)] text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]'
                    }`}
                  >
                    {p.label}
                  </button>
                ))}
              </div>
            </div>

            <div>
              <div className="flex items-center justify-between text-[12px]">
                <label htmlFor="pc017-quality" className="font-semibold text-[var(--pc-label)]">
                  Image quality
                </label>
                <span className="text-[var(--pc-text-tertiary)] tabular-nums">
                  {Math.round(options.imageQuality * 100)}%
                </span>
              </div>
              <input
                id="pc017-quality"
                type="range"
                min={0.2}
                max={1}
                step={0.05}
                value={options.imageQuality}
                disabled={isRunning}
                onChange={(e) => setOptions((o) => ({ ...o, imageQuality: Number(e.target.value) }))}
                className="mt-1.5 w-full accent-[var(--pc-accent)]"
              />
            </div>

            {/* Live Layout Preview */}
            <div className="rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3 text-[11.5px]">
              <div className="font-semibold text-[var(--pc-label)]">Output preview</div>
              {preview.pageWidthPt && preview.pageHeightPt && (
                <div className="mt-2 flex items-center gap-3">
                  <div
                    className="relative flex shrink-0 items-center justify-center rounded border border-[var(--pc-divider)] bg-white shadow-sm"
                    style={{
                      width: preview.pageWidthPt >= preview.pageHeightPt ? 68 : 48,
                      height: preview.pageWidthPt >= preview.pageHeightPt ? 48 : 68,
                    }}
                  >
                    <div
                      className="h-full w-full border border-dashed border-[var(--pc-accent)]/60 bg-[var(--pc-accent-soft)]/30"
                      style={{
                        margin: `${Math.min(10, Math.round(preview.marginsPt / 8))}px`,
                      }}
                    />
                  </div>
                  <div className="text-[11px] leading-relaxed text-[var(--pc-text-secondary)]">
                    <div>
                      {preview.pageWidthPt} × {preview.pageHeightPt} pt
                    </div>
                    <div>
                      Printable: {preview.printableWidthPt} × {preview.printableHeightPt} pt
                    </div>
                    <div>
                      {preview.compressionLabel} · {preview.qualityPercent}% quality
                    </div>
                  </div>
                </div>
              )}
              {preview.expectedWarnings.length > 0 && (
                <ul className="mt-2 space-y-1 text-amber-700 dark:text-amber-300">
                  {preview.expectedWarnings.map((w, i) => (
                    <li key={i}>• {w}</li>
                  ))}
                </ul>
              )}
              <p className="mt-2 border-t border-[var(--pc-divider)] pt-2 text-[10.5px] leading-relaxed text-[var(--pc-text-tertiary)]">
                {preview.disclaimer}
              </p>
            </div>
          </aside>
        </div>

        <footer className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-t border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 py-3 sm:px-5">
          <div className="text-[12px] text-[var(--pc-text-secondary)] tabular-nums">
            {summary.total === 0
              ? 'No files queued'
              : `${summary.completed}/${summary.total} converted${
                  summary.failed > 0 ? ` · ${summary.failed} failed` : ''
                }${summary.cancelled > 0 ? ` · ${summary.cancelled} cancelled` : ''}`}
          </div>
          <div className="flex items-center gap-2">
            {isRunning ? (
              <button
                type="button"
                onClick={handleCancelBatch}
                className="h-9 rounded-full border border-rose-500/40 bg-rose-500/10 px-4 text-[13px] font-semibold text-rose-700 hover:bg-rose-500/20 dark:text-rose-300"
              >
                Cancel batch
              </button>
            ) : (
              <button
                type="button"
                disabled={items.length === 0}
                onClick={() => void runQueue()}
                className="h-9 rounded-full bg-[var(--pc-accent)] px-5 text-[13px] font-semibold text-white hover:opacity-90 disabled:opacity-50"
              >
                {summary.total > 0 && summary.completed === summary.total
                  ? `Re-run batch (${items.length})`
                  : `Convert batch (${items.length})`}
              </button>
            )}
          </div>
        </footer>
      </div>
    </div>
  );
}
