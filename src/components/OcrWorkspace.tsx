/**
 * PC-020: Fully Offline OCR Studio Workspace.
 *
 * - Runs locally with zero cloud APIs and zero silent model downloads.
 * - Priority languages: English (eng — built-in basic Latin), Hindi (hin — pack
 *   required), Gujarati (guj — pack required) + extensible local pack importer
 *   supporting `.pcocr` JSON packs and Tesseract `.traineddata` containers.
 * - Supports scanned image(s) AND PDFs from device or PdfCraft library.
 * - Sequential multi-page background execution with live progress, cancellation,
 *   low-memory buffer release, confidence-colored boxes, text correction,
 *   copy/TXT export, and searchable PDF generation saved straight to library.
 */

import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Copy,
  Download,
  FileSearch,
  FileText,
  FolderOpen,
  Languages,
  Loader2,
  Play,
  RotateCcw,
  ShieldCheck,
  Square,
  Trash2,
  Upload,
  X,
} from 'lucide-react';
import { downloadBytes } from '../lib/pdfEngine';
import { loadDocBytes } from '../lib/storage';
import { fileToPixelBuffer } from '../scanner/canvasBridge';
import type { PixelBuffer } from '../scanner/imageProcessing';
import type { StoredDocMeta } from '../types';
import {
  getBrowserEnglishTemplates,
  loadInstalledOcrPacks,
  removeImportedOcrPack,
  renderPdfPageForOcr,
  saveImportedOcrPack,
} from '../ocr/ocrBrowserBridge';
import {
  createOcrCancellationToken,
  runOcrBatchJob,
  type OcrCancellationToken,
  type OcrJobProgress,
} from '../ocr/ocrEngine';
import {
  OCR_UNCERTAIN_THRESHOLD,
  canRunOcrForLanguage,
  evaluateOcrMemoryBudget,
  generateSearchablePdfBytes,
  parseOcrPageRange,
  validateLanguagePackBytes,
  type OcrLanguagePackMeta,
  type OcrPageResult,
  type PcocrPackPayload,
} from '../ocr/ocrModel';

type OcrTab = 'recognize' | 'languages';

interface SourcePageItem {
  pageNumber: number;
  label: string;
  imageDataUrl?: string;
  file?: File;
}

export interface OcrWorkspaceProps {
  libraryDocs: StoredDocMeta[];
  initialDoc?: StoredDocMeta | null;
  onClose: () => void;
  onSavedPdf: (name: string, bytes: Uint8Array) => Promise<void>;
  onShowToast: (msg: string) => void;
}

function confidenceColorClasses(conf: number): { stroke: string; fill: string; badge: string } {
  if (conf >= 82) {
    return {
      stroke: '#16a34a',
      fill: 'rgba(22,163,74,0.12)',
      badge: 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300',
    };
  }
  if (conf >= OCR_UNCERTAIN_THRESHOLD) {
    return {
      stroke: '#d97706',
      fill: 'rgba(217,119,6,0.14)',
      badge: 'bg-amber-500/12 text-amber-800 dark:text-amber-300',
    };
  }
  return {
    stroke: '#dc2626',
    fill: 'rgba(220,38,38,0.16)',
    badge: 'bg-rose-500/12 text-rose-700 dark:text-rose-300',
  };
}

export function OcrWorkspace({
  libraryDocs,
  initialDoc,
  onClose,
  onSavedPdf,
  onShowToast,
}: OcrWorkspaceProps) {
  const [tab, setTab] = useState<OcrTab>('recognize');
  const [catalog, setCatalog] = useState<OcrLanguagePackMeta[]>([]);
  const [packPayloads, setPackPayloads] = useState<Record<string, PcocrPackPayload>>({});
  const [selectedLang, setSelectedLang] = useState<string>('eng');

  // Source document or images
  const [sourceKind, setSourceKind] = useState<'none' | 'pdf' | 'images'>('none');
  const [sourceName, setSourceName] = useState<string>('');
  const [pdfBytes, setPdfBytes] = useState<Uint8Array | null>(null);
  const [totalPages, setTotalPages] = useState<number>(0);
  const [imageItems, setImageItems] = useState<SourcePageItem[]>([]);
  const [pageRangeInput, setPageRangeInput] = useState<string>('all');

  // Job & results state
  const [job, setJob] = useState<OcrJobProgress | null>(null);
  const tokenRef = useRef<OcrCancellationToken | null>(null);
  const pageImagesRef = useRef<Map<number, { dataUrl: string; width: number; height: number }>>(
    new Map()
  );
  const [resultsByPage, setResultsByPage] = useState<Record<number, OcrPageResult>>({});
  const [correctionsByPage, setCorrectionsByPage] = useState<Record<number, string>>({});
  const [activePageNum, setActivePageNum] = useState<number | null>(null);
  const [showBoxes, setShowBoxes] = useState<boolean>(true);
  const [errorBanner, setErrorBanner] = useState<string | null>(null);
  const [packStatusMsg, setPackStatusMsg] = useState<string | null>(null);
  const [exportingPdf, setExportingPdf] = useState<boolean>(false);

  const fileInputRef = useRef<HTMLInputElement>(null);
  const packInputRef = useRef<HTMLInputElement>(null);

  const memoryBudget = useMemo(() => {
    const nav = typeof navigator !== 'undefined' ? (navigator as Navigator & { deviceMemory?: number }) : undefined;
    return evaluateOcrMemoryBudget({
      deviceMemoryGb: nav?.deviceMemory,
      hardwareConcurrency: nav?.hardwareConcurrency,
      pageCount: totalPages,
    });
  }, [totalPages]);

  const pdfDocs = useMemo(
    () => libraryDocs.filter((d) => !d.deletedAt && (d.format ?? 'pdf') === 'pdf'),
    [libraryDocs]
  );

  // Load local language packs from IndexedDB (zero network calls)
  const refreshPacks = useCallback(async () => {
    const loaded = await loadInstalledOcrPacks();
    setCatalog(loaded.catalog);
    setPackPayloads(loaded.payloads);
  }, []);

  useEffect(() => {
    void refreshPacks();
  }, [refreshPacks]);

  // Select initial PDF doc if launched from reader
  const loadLibraryPdf = useCallback(async (doc: StoredDocMeta) => {
    setErrorBanner(null);
    try {
      const bytes = await loadDocBytes(doc.id);
      if (!bytes) throw new Error(`Could not load "${doc.name}" bytes from local storage.`);
      setSourceKind('pdf');
      setSourceName(doc.name);
      setPdfBytes(bytes);
      setImageItems([]);
      setTotalPages(Math.max(1, doc.pageCount || 1));
      setPageRangeInput('all');
      setResultsByPage({});
      setCorrectionsByPage({});
      setActivePageNum(null);
      setJob(null);
      pageImagesRef.current.clear();
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : 'Failed to load PDF.');
    }
  }, []);

  useEffect(() => {
    if (initialDoc) void loadLibraryPdf(initialDoc);
  }, [initialDoc, loadLibraryPdf]);

  // Cleanup cancellation token on unmount
  useEffect(() => {
    const imgs = pageImagesRef.current;
    return () => {
      tokenRef.current?.cancel();
      imgs.clear();
    };
  }, []);

  const selectedMeta = useMemo(
    () => catalog.find((p) => p.code === selectedLang),
    [catalog, selectedLang]
  );
  const selectedLangRunnable = canRunOcrForLanguage(selectedMeta);

  const handleUploadSource = async (files: FileList | null) => {
    if (!files || files.length === 0) return;
    setErrorBanner(null);
    const list = Array.from(files);
    const first = list[0];

    if (first.type === 'application/pdf' || first.name.toLowerCase().endsWith('.pdf')) {
      try {
        const buf = new Uint8Array(await first.arrayBuffer());
        // Peek page count via pdf.js cleanly
        const { pageCount } = await renderPdfPageForOcr(buf, 1, 600);
        setSourceKind('pdf');
        setSourceName(first.name);
        setPdfBytes(buf);
        setImageItems([]);
        setTotalPages(pageCount);
        setPageRangeInput('all');
        setResultsByPage({});
        setCorrectionsByPage({});
        setActivePageNum(null);
        setJob(null);
        pageImagesRef.current.clear();
      } catch (err) {
        setErrorBanner(err instanceof Error ? err.message : 'Could not open PDF for OCR.');
      }
    } else {
      const imgs = list.filter((f) => f.type.startsWith('image/') || /\.(jpe?g|png|webp)$/i.test(f.name));
      if (imgs.length === 0) {
        setErrorBanner('Choose a PDF or image file (PNG, JPEG, or WebP).');
        return;
      }
      setSourceKind('images');
      setSourceName(imgs.length === 1 ? imgs[0].name : `${imgs.length} scanned images`);
      setPdfBytes(null);
      setImageItems(imgs.map((f, i) => ({ pageNumber: i + 1, label: f.name, file: f })));
      setTotalPages(imgs.length);
      setPageRangeInput('all');
      setResultsByPage({});
      setCorrectionsByPage({});
      setActivePageNum(null);
      setJob(null);
      pageImagesRef.current.clear();
    }
    if (fileInputRef.current) fileInputRef.current.value = '';
  };

  const handleImportPack = async (files: FileList | null) => {
    if (!files || files.length === 0) return;
    setErrorBanner(null);
    setPackStatusMsg(null);
    const file = files[0];
    try {
      const bytes = new Uint8Array(await file.arrayBuffer());
      const res = await validateLanguagePackBytes(file.name, bytes);
      if (!res.ok || !res.meta) {
        setErrorBanner(res.error ?? 'Invalid OCR language pack.');
        return;
      }
      await saveImportedOcrPack({
        code: res.meta.code,
        meta: res.meta,
        payload: res.payload,
        rawBytes: res.rawBytes,
      });
      await refreshPacks();
      setPackStatusMsg(
        res.meta.availability === 'imported-active'
          ? `Imported ${res.meta.name} (${res.meta.code}) — ready for offline OCR.`
          : `Verified ${res.meta.expectedAssetName} (SHA-256: ${res.meta.sha256?.slice(0, 12)}…) stored locally for native engine.`
      );
      if (res.meta.availability === 'imported-active') {
        setSelectedLang(res.meta.code);
      }
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : 'Failed to import language pack.');
    } finally {
      if (packInputRef.current) packInputRef.current.value = '';
    }
  };

  const handleDeletePack = async (code: string) => {
    try {
      await removeImportedOcrPack(code);
      await refreshPacks();
      if (selectedLang === code) setSelectedLang('eng');
      setPackStatusMsg(`Removed imported pack "${code}".`);
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : 'Failed to remove language pack.');
    }
  };

  const handleStartOcr = async () => {
    if (!selectedLangRunnable) {
      setTab('languages');
      setErrorBanner(
        `${selectedMeta?.name ?? selectedLang} assets are not bundled. Import a local language pack explicitly first (no silent downloads).`
      );
      return;
    }
    if (sourceKind === 'none' || totalPages === 0) {
      setErrorBanner('Select a scanned image or PDF first.');
      return;
    }

    let pageNumbers: number[];
    try {
      pageNumbers = parseOcrPageRange(pageRangeInput, totalPages);
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : 'Invalid page range.');
      return;
    }

    setErrorBanner(null);
    setResultsByPage({});
    setCorrectionsByPage({});
    setActivePageNum(null);
    pageImagesRef.current.clear();
    tokenRef.current?.cancel();
    const token = createOcrCancellationToken();
    tokenRef.current = token;

    const templates =
      selectedLang === 'eng' && !packPayloads.eng
        ? getBrowserEnglishTemplates()
        : packPayloads[selectedLang]?.glyphs ?? getBrowserEnglishTemplates();
    const engineId =
      packPayloads[selectedLang]
        ? `imported-pcocr-${selectedLang}`
        : 'pdfcraft-glyph-eng-v1';

    await runOcrBatchJob({
      pageNumbers,
      language: selectedLang,
      templates,
      engineId,
      maxDimensionPx: memoryBudget.maxPageDimensionPx,
      token,
      loadPageBuffer: async (pageNumber: number): Promise<PixelBuffer> => {
        if (sourceKind === 'pdf' && pdfBytes) {
          const rendered = await renderPdfPageForOcr(
            pdfBytes,
            pageNumber,
            memoryBudget.maxPageDimensionPx
          );
          pageImagesRef.current.set(pageNumber, {
            dataUrl: rendered.imageDataUrl,
            width: rendered.buffer.width,
            height: rendered.buffer.height,
          });
          return rendered.buffer;
        }
        const item = imageItems.find((i) => i.pageNumber === pageNumber);
        if (!item?.file) throw new Error(`Image for page ${pageNumber} is missing.`);
        const loaded = await fileToPixelBuffer(item.file, memoryBudget.maxPageDimensionPx);
        pageImagesRef.current.set(pageNumber, {
          dataUrl: loaded.sourceDataUrl,
          width: loaded.buffer.width,
          height: loaded.buffer.height,
        });
        return loaded.buffer;
      },
      onProgress: (progress) => {
        setJob(progress);
        if (progress.results.length > 0) {
          const map: Record<number, OcrPageResult> = {};
          for (const r of progress.results) map[r.pageNumber] = r;
          setResultsByPage((prev) => ({ ...prev, ...map }));
          setActivePageNum((prev) => prev ?? progress.results[0].pageNumber);
        }
      },
    });
  };

  const handleCancelOcr = () => {
    tokenRef.current?.cancel();
  };

  const resultPages = useMemo(
    () => Object.values(resultsByPage).sort((a, b) => a.pageNumber - b.pageNumber),
    [resultsByPage]
  );

  const activeResult = useMemo(
    () =>
      (activePageNum !== null ? resultsByPage[activePageNum] : null) ??
      resultPages[0] ??
      null,
    [activePageNum, resultsByPage, resultPages]
  );

  const activeText = activeResult
    ? (correctionsByPage[activeResult.pageNumber] ?? activeResult.text)
    : '';

  const activeImage = activeResult ? pageImagesRef.current.get(activeResult.pageNumber) : undefined;

  const fullDocumentText = useMemo(
    () =>
      resultPages
        .map((p) => {
          const txt = correctionsByPage[p.pageNumber] ?? p.text;
          return resultPages.length > 1 ? `--- Page ${p.pageNumber} ---\n${txt}` : txt;
        })
        .join('\n\n'),
    [resultPages, correctionsByPage]
  );

  const handleCopyText = async () => {
    if (!fullDocumentText.trim()) return;
    try {
      await navigator.clipboard.writeText(fullDocumentText);
      onShowToast('Copied extracted OCR text.');
    } catch {
      onShowToast('Clipboard unavailable in this browser.');
    }
  };

  const handleDownloadTxt = () => {
    if (!fullDocumentText.trim()) return;
    const base = sourceName.replace(/\.[^.]+$/, '') || 'ocr-extract';
    const bytes = new TextEncoder().encode(fullDocumentText);
    downloadBytes(bytes, `${base}-ocr.txt`, 'text/plain;charset=utf-8');
  };

  const handleSaveSearchablePdf = async () => {
    if (resultPages.length === 0 || exportingPdf) return;
    setErrorBanner(null);
    setExportingPdf(true);
    try {
      const inputs = resultPages.map((p) => {
        const img = pageImagesRef.current.get(p.pageNumber);
        if (!img) throw new Error(`Preview image for page ${p.pageNumber} was released.`);
        return {
          imageDataUrl: img.dataUrl,
          imageWidth: img.width,
          imageHeight: img.height,
          ocr: p,
          correctedText: correctionsByPage[p.pageNumber],
        };
      });
      const base = sourceName.replace(/\.[^.]+$/, '') || 'Scanned Document';
      const outName = `${base} (searchable).pdf`;
      const out = await generateSearchablePdfBytes(inputs, outName);
      if (out.warnings.length > 0) {
        onShowToast(out.warnings[0]);
      }
      await onSavedPdf(outName, out.bytes);
      onClose();
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : 'Failed to build searchable PDF.');
    } finally {
      setExportingPdf(false);
    }
  };

  const isRunning = job?.status === 'running';

  // Escape closes workspace
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        if (isRunning) handleCancelOcr();
        else onClose();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [isRunning, onClose]);

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Offline OCR"
      data-testid="ocr-workspace"
      className="fixed inset-0 z-50 flex flex-col overflow-hidden bg-[var(--pc-surface-container)] text-[var(--pc-text)]"
    >
      <input
        ref={fileInputRef}
        data-testid="ocr-source-input"
        type="file"
        accept="application/pdf,.pdf,image/png,image/jpeg,image/webp"
        multiple
        className="hidden"
        onChange={(e) => void handleUploadSource(e.target.files)}
      />
      <input
        ref={packInputRef}
        data-testid="ocr-pack-input"
        type="file"
        accept=".pcocr,.json,.traineddata"
        className="hidden"
        onChange={(e) => void handleImportPack(e.target.files)}
      />

      {/* Header */}
      <header className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 sm:px-4">
        <div className="flex min-w-0 items-center gap-2.5">
          <button
            type="button"
            onClick={() => {
              if (isRunning) handleCancelOcr();
              onClose();
            }}
            aria-label="Close OCR"
            className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg border border-[var(--pc-divider)] hover:bg-[var(--pc-pressed)]"
          >
            <X size={16} />
          </button>
          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <FileSearch size={16} className="shrink-0 text-[var(--pc-button)]" />
              <h1 className="truncate text-[14.5px] font-semibold">Offline OCR</h1>
              <span className="hidden rounded bg-emerald-500/12 px-1.5 py-0.5 text-[10.5px] font-semibold text-emerald-700 sm:inline-flex dark:text-emerald-300">
                No silent downloads
              </span>
            </div>
            <p className="truncate text-[11.5px] text-[var(--pc-text-secondary)]">
              {sourceName ? `${sourceName} • ${totalPages} page(s)` : 'Extract text & create searchable PDFs locally'}
            </p>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <div className="inline-flex rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-0.5">
            <button
              type="button"
              onClick={() => setTab('recognize')}
              className={`rounded-md px-2.5 py-1 text-[12px] font-medium transition ${
                tab === 'recognize'
                  ? 'bg-[var(--pc-surface)] text-[var(--pc-text)] shadow-xs'
                  : 'text-[var(--pc-text-secondary)]'
              }`}
            >
              Recognize
            </button>
            <button
              type="button"
              onClick={() => setTab('languages')}
              className={`flex items-center gap-1 rounded-md px-2.5 py-1 text-[12px] font-medium transition ${
                tab === 'languages'
                  ? 'bg-[var(--pc-surface)] text-[var(--pc-text)] shadow-xs'
                  : 'text-[var(--pc-text-secondary)]'
              }`}
            >
              <Languages size={13} />
              Language packs
            </button>
          </div>

          <button
            type="button"
            disabled={resultPages.length === 0 || exportingPdf}
            onClick={() => void handleSaveSearchablePdf()}
            className="flex h-8 items-center gap-1.5 rounded-lg bg-[var(--pc-button)] px-3 text-[12px] font-semibold text-white transition hover:opacity-95 disabled:opacity-45"
          >
            {exportingPdf ? <Loader2 size={14} className="animate-spin" /> : <FileText size={14} />}
            Save Searchable PDF
          </button>
        </div>
      </header>

      {/* Banners */}
      {errorBanner && (
        <div
          role="alert"
          className="flex shrink-0 items-center justify-between gap-2 border-b border-amber-500/30 bg-amber-500/10 px-4 py-2 text-[12.5px] text-amber-900 dark:text-amber-200"
        >
          <div className="flex items-center gap-2">
            <AlertTriangle size={15} className="shrink-0" />
            <span>{errorBanner}</span>
          </div>
          <button type="button" onClick={() => setErrorBanner(null)} aria-label="Dismiss error">
            <X size={14} />
          </button>
        </div>
      )}
      {packStatusMsg && (
        <div className="flex shrink-0 items-center justify-between gap-2 border-b border-emerald-500/25 bg-emerald-500/10 px-4 py-2 text-[12.5px] text-emerald-900 dark:text-emerald-200">
          <div className="flex items-center gap-2">
            <CheckCircle2 size={15} className="shrink-0" />
            <span>{packStatusMsg}</span>
          </div>
          <button type="button" onClick={() => setPackStatusMsg(null)} aria-label="Dismiss status">
            <X size={14} />
          </button>
        </div>
      )}

      {tab === 'languages' ? (
        <div className="flex-1 overflow-y-auto p-4 sm:p-6">
          <div className="mx-auto max-w-4xl space-y-5">
            <div className="flex flex-wrap items-start justify-between gap-3 rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4">
              <div className="max-w-xl space-y-1">
                <h2 className="flex items-center gap-2 text-[15px] font-semibold">
                  <ShieldCheck size={17} className="text-emerald-600" />
                  Explicit Offline Language Packs
                </h2>
                <p className="text-[12.5px] leading-relaxed text-[var(--pc-text-secondary)]">
                  PdfCraft never downloads OCR models silently. Only packs built into this app or
                  explicitly imported by you from local storage are available. Languages without
                  verified assets are honestly marked <strong>Assets required</strong>.
                </p>
              </div>
              <button
                type="button"
                onClick={() => packInputRef.current?.click()}
                className="flex items-center gap-2 rounded-lg bg-[var(--pc-button)] px-4 py-2 text-[12.5px] font-semibold text-white hover:opacity-95"
              >
                <Upload size={14} />
                Import local pack
              </button>
            </div>

            <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
              {catalog.map((pack) => {
                const runnable = canRunOcrForLanguage(pack);
                const isImported = pack.format === 'pcocr' || pack.format === 'traineddata';
                const badge =
                  pack.availability === 'built-in-basic'
                    ? { label: 'Built-in basic', cls: 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300' }
                    : pack.availability === 'imported-active'
                      ? { label: 'Imported (active)', cls: 'bg-blue-500/12 text-blue-700 dark:text-blue-300' }
                      : pack.availability === 'imported-native-pending'
                        ? { label: 'Native pack verified', cls: 'bg-amber-500/12 text-amber-800 dark:text-amber-300' }
                        : { label: 'Assets required', cls: 'bg-slate-500/14 text-slate-700 dark:text-slate-300' };

                return (
                  <div
                    key={pack.code}
                    data-testid={`ocr-pack-${pack.code}`}
                    className="flex flex-col justify-between gap-3 rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4"
                  >
                    <div className="space-y-2">
                      <div className="flex items-start justify-between gap-2">
                        <div>
                          <h3 className="text-[14px] font-semibold">
                            {pack.name}{' '}
                            <span className="font-normal text-[var(--pc-text-secondary)]">
                              ({pack.code})
                            </span>
                          </h3>
                          <p className="text-[11.5px] text-[var(--pc-text-secondary)]">
                            {pack.nativeName} • {pack.script} script
                          </p>
                        </div>
                        <span className={`shrink-0 rounded px-1.5 py-0.5 text-[10.5px] font-semibold ${badge.cls}`}>
                          {badge.label}
                        </span>
                      </div>

                      <p className="text-[11.5px] leading-relaxed text-[var(--pc-text-secondary)]">
                        {pack.notes}
                      </p>
                      <div className="space-y-0.5 text-[11px] text-[var(--pc-text-secondary)]">
                        <div>Asset: {pack.expectedAssetName} (~{pack.approxNativeSizeMb} MB)</div>
                        <div className="truncate" title={pack.license}>License: {pack.license}</div>
                        {pack.sha256 && (
                          <div className="font-mono text-[10.5px]">
                            SHA-256: {pack.sha256.slice(0, 16)}…
                          </div>
                        )}
                      </div>
                    </div>

                    <div className="flex items-center gap-2 pt-1">
                      {runnable && (
                        <button
                          type="button"
                          onClick={() => {
                            setSelectedLang(pack.code);
                            setTab('recognize');
                          }}
                          className="flex flex-1 items-center justify-center gap-1 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] py-1.5 text-[12px] font-medium hover:bg-[var(--pc-pressed)]"
                        >
                          {selectedLang === pack.code && <Check size={13} />}
                          {selectedLang === pack.code ? 'Selected' : 'Use'}
                        </button>
                      )}
                      {isImported && (
                        <button
                          type="button"
                          onClick={() => void handleDeletePack(pack.code)}
                          aria-label={`Remove ${pack.name} pack`}
                          className="flex h-8 w-8 items-center justify-center rounded-lg border border-[var(--pc-divider)] text-rose-600 hover:bg-rose-500/12"
                        >
                          <Trash2 size={14} />
                        </button>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          </div>
        </div>
      ) : (
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden lg:flex-row">
          {/* Left Controls */}
          <aside className="flex max-h-[38vh] w-full shrink-0 flex-col gap-2.5 overflow-y-auto border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3 lg:max-h-none lg:w-76 lg:gap-3.5 lg:border-r lg:border-b-0 lg:p-4">
            <section className="space-y-2">
              <h2 className="text-[11.5px] font-semibold uppercase tracking-wide text-[var(--pc-text-secondary)]">
                Source
              </h2>
              <button
                type="button"
                onClick={() => fileInputRef.current?.click()}
                className="flex w-full items-center justify-center gap-2 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] py-2 text-[12.5px] font-medium hover:bg-[var(--pc-pressed)]"
              >
                <FolderOpen size={15} />
                Choose PDF or image(s)
              </button>

              {pdfDocs.length > 0 && (
                <label className="block space-y-1 text-[12px]">
                  <span className="text-[var(--pc-text-secondary)]">Or pick from library</span>
                  <select
                    value={sourceKind === 'pdf' ? sourceName : ''}
                    onChange={(e) => {
                      const found = pdfDocs.find((d) => d.name === e.target.value);
                      if (found) void loadLibraryPdf(found);
                    }}
                    className="w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1.5 text-[12px]"
                  >
                    <option value="">Select PDF…</option>
                    {pdfDocs.map((d) => (
                      <option key={d.id} value={d.name}>
                        {d.name} ({d.pageCount}p)
                      </option>
                    ))}
                  </select>
                </label>
              )}
            </section>

            <section className="space-y-2 border-t border-[var(--pc-divider)] pt-3">
              <div className="flex items-center justify-between">
                <h2 className="text-[11.5px] font-semibold uppercase tracking-wide text-[var(--pc-text-secondary)]">
                  Language
                </h2>
                <button
                  type="button"
                  onClick={() => setTab('languages')}
                  className="text-[11.5px] font-medium text-[var(--pc-button)] hover:underline"
                >
                  Manage packs
                </button>
              </div>
              <select
                value={selectedLang}
                onChange={(e) => setSelectedLang(e.target.value)}
                className="w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1.5 text-[12.5px]"
              >
                {catalog.slice(0, 3).map((p) => (
                  <option key={p.code} value={p.code}>
                    {p.name} ({p.code}) —{' '}
                    {canRunOcrForLanguage(p) ? 'Ready offline' : 'Assets required'}
                  </option>
                ))}
                {catalog.slice(3).map((p) => (
                  <option key={p.code} value={p.code}>
                    {p.name} ({p.code}) —{' '}
                    {canRunOcrForLanguage(p) ? 'Ready offline' : 'Assets required'}
                  </option>
                ))}
              </select>

              {!selectedLangRunnable && selectedMeta && (
                <p className="rounded-lg bg-amber-500/10 p-2 text-[11.5px] leading-relaxed text-amber-900 dark:text-amber-200">
                  <strong>{selectedMeta.name}</strong> ({selectedMeta.expectedAssetName}) is not
                  bundled. Import a local pack explicitly under Language packs.
                </p>
              )}
            </section>

            <section className="space-y-2 border-t border-[var(--pc-divider)] pt-3">
              <label className="block space-y-1 text-[12px]">
                <span className="font-semibold uppercase tracking-wide text-[11.5px] text-[var(--pc-text-secondary)]">
                  Page range
                </span>
                <input
                  type="text"
                  value={pageRangeInput}
                  onChange={(e) => setPageRangeInput(e.target.value)}
                  placeholder="all or 1-3, 5"
                  className="w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1.5 text-[12.5px]"
                />
              </label>

              <div className="rounded-lg bg-[var(--pc-surface-raised)] p-2 text-[11px] leading-relaxed text-[var(--pc-text-secondary)]">
                <strong>Memory profile:</strong> {memoryBudget.profile} (≤{memoryBudget.maxPageDimensionPx}px, ~{memoryBudget.estimatedPeakBufferMb} MB peak, sequential release).
              </div>

              {isRunning ? (
                <button
                  type="button"
                  onClick={handleCancelOcr}
                  className="flex w-full items-center justify-center gap-2 rounded-lg bg-rose-600 py-2 text-[12.5px] font-semibold text-white hover:bg-rose-500"
                >
                  <Square size={13} />
                  Cancel OCR
                </button>
              ) : (
                <button
                  type="button"
                  disabled={sourceKind === 'none'}
                  onClick={() => void handleStartOcr()}
                  className="flex w-full items-center justify-center gap-2 rounded-lg bg-[var(--pc-button)] py-2 text-[12.5px] font-semibold text-white hover:opacity-95 disabled:opacity-45"
                >
                  <Play size={14} />
                  Run Offline OCR
                </button>
              )}

              {job && (
                <div data-testid="ocr-job-progress" className="space-y-1.5 pt-1">
                  <div className="flex justify-between text-[11.5px]">
                    <span className="truncate font-medium">{job.phase}</span>
                    <span className="tabular-nums text-[var(--pc-text-secondary)]">
                      {job.completedPages}/{job.totalPages}
                    </span>
                  </div>
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--pc-surface-container)]">
                    <div
                      className={`h-full transition-all ${
                        job.status === 'cancelled'
                          ? 'bg-amber-500'
                          : job.status === 'failed'
                            ? 'bg-rose-500'
                            : 'bg-[var(--pc-button)]'
                      }`}
                      style={{
                        width: `${Math.round((job.completedPages / Math.max(1, job.totalPages)) * 100)}%`,
                      }}
                    />
                  </div>
                </div>
              )}
            </section>

            {resultPages.length > 0 && (
              <section className="space-y-2 border-t border-[var(--pc-divider)] pt-3">
                <h2 className="text-[11.5px] font-semibold uppercase tracking-wide text-[var(--pc-text-secondary)]">
                  Processed pages
                </h2>
                <div className="space-y-1">
                  {resultPages.map((p) => {
                    const conf = confidenceColorClasses(p.averageConfidence);
                    const active = activeResult?.pageNumber === p.pageNumber;
                    return (
                      <button
                        key={p.pageNumber}
                        type="button"
                        onClick={() => setActivePageNum(p.pageNumber)}
                        className={`flex w-full items-center justify-between rounded-lg border px-2.5 py-1.5 text-[12px] transition ${
                          active
                            ? 'border-[var(--pc-button)] bg-[var(--pc-button)]/8 font-semibold'
                            : 'border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] hover:bg-[var(--pc-pressed)]'
                        }`}
                      >
                        <span>Page {p.pageNumber}</span>
                        <span className={`rounded px-1.5 py-0.5 text-[10.5px] font-semibold ${conf.badge}`}>
                          {p.averageConfidence}%
                        </span>
                      </button>
                    );
                  })}
                </div>
              </section>
            )}
          </aside>

          {/* Right Split: Visual Preview with Boxes + Editable Text Correction */}
          <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
            {activeResult ? (
              <div className="flex min-h-0 flex-1 flex-col overflow-hidden xl:flex-row">
                {/* Preview stage */}
                <div className="flex min-h-[180px] flex-1 flex-col overflow-hidden border-b border-[var(--pc-divider)] xl:border-r xl:border-b-0">
                  <div className="flex shrink-0 items-center justify-between gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3 py-1.5 text-[12px]">
                    <div className="flex items-center gap-2">
                      <span className="font-semibold">Page {activeResult.pageNumber}</span>
                      <span
                        className={`rounded px-1.5 py-0.5 text-[10.5px] font-semibold ${
                          confidenceColorClasses(activeResult.averageConfidence).badge
                        }`}
                      >
                        {activeResult.averageConfidence}% avg confidence
                      </span>
                      {activeResult.uncertainWordCount > 0 && (
                        <span className="text-[11px] text-amber-700 dark:text-amber-300">
                          {activeResult.uncertainWordCount} uncertain
                        </span>
                      )}
                    </div>
                    <label className="flex cursor-pointer items-center gap-1.5 text-[11.5px]">
                      <input
                        type="checkbox"
                        checked={showBoxes}
                        onChange={(e) => setShowBoxes(e.target.checked)}
                      />
                      Show boxes
                    </label>
                  </div>

                  <div className="flex min-h-0 flex-1 items-center justify-center overflow-hidden bg-[var(--pc-surface-container)] p-3">
                    {activeImage && (
                      <div
                        data-testid="ocr-preview-frame"
                        style={{
                          aspectRatio: `${activeResult.width} / ${activeResult.height}`,
                        }}
                        className="relative max-h-full max-w-full overflow-hidden rounded-lg border border-[var(--pc-divider)] bg-white shadow-md"
                      >
                        <img
                          src={activeImage.dataUrl}
                          alt={`OCR page ${activeResult.pageNumber}`}
                          width={activeImage.width}
                          height={activeImage.height}
                          className="block h-full w-full"
                        />
                        {showBoxes && (
                          <svg
                            viewBox={`0 0 ${activeResult.width} ${activeResult.height}`}
                            preserveAspectRatio="none"
                            className="pointer-events-none absolute inset-0 h-full w-full"
                          >
                            {activeResult.lines.flatMap((line) =>
                              line.words.map((w, wi) => {
                                const c = confidenceColorClasses(w.confidence);
                                return (
                                  <rect
                                    key={`${line.bbox.y}-${w.bbox.x}-${wi}`}
                                    x={w.bbox.x}
                                    y={w.bbox.y}
                                    width={w.bbox.w}
                                    height={w.bbox.h}
                                    fill={c.fill}
                                    stroke={c.stroke}
                                    strokeWidth={Math.max(1, activeResult.width * 0.002)}
                                  />
                                );
                              })
                            )}
                          </svg>
                        )}
                      </div>
                    )}
                  </div>
                </div>

                {/* Editable Text Correction Panel */}
                <div className="flex min-h-[180px] flex-1 flex-col bg-[var(--pc-surface)] xl:max-w-md">
                  <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3 py-1.5 text-[12px]">
                    <span className="font-semibold">Extracted text &amp; corrections</span>
                    <div className="flex items-center gap-1">
                      <button
                        type="button"
                        onClick={() =>
                          setCorrectionsByPage((prev) => {
                            const next = { ...prev };
                            delete next[activeResult.pageNumber];
                            return next;
                          })
                        }
                        title="Reset to raw OCR output"
                        className="flex h-7 items-center gap-1 rounded border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 text-[11px] hover:bg-[var(--pc-pressed)]"
                      >
                        <RotateCcw size={11} />
                        Reset
                      </button>
                      <button
                        type="button"
                        onClick={() => void handleCopyText()}
                        className="flex h-7 items-center gap-1 rounded border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 text-[11px] hover:bg-[var(--pc-pressed)]"
                      >
                        <Copy size={11} />
                        Copy
                      </button>
                      <button
                        type="button"
                        onClick={handleDownloadTxt}
                        className="flex h-7 items-center gap-1 rounded border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 text-[11px] hover:bg-[var(--pc-pressed)]"
                      >
                        <Download size={11} />
                        TXT
                      </button>
                    </div>
                  </div>

                  <textarea
                    data-testid="ocr-text-editor"
                    value={activeText}
                    onChange={(e) =>
                      setCorrectionsByPage((prev) => ({
                        ...prev,
                        [activeResult.pageNumber]: e.target.value,
                      }))
                    }
                    placeholder="Recognized text appears here for review and correction…"
                    className="min-h-0 flex-1 resize-none bg-[var(--pc-surface)] p-3 font-mono text-[12.5px] leading-relaxed focus:outline-none"
                  />

                  <div className="shrink-0 border-t border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3 py-2 text-[11px] text-[var(--pc-text-secondary)]">
                    Engine: {activeResult.engineId} • {activeResult.lines.length} line(s) •{' '}
                    {activeResult.processingMs} ms
                    {activeResult.warnings[0] ? ` • ${activeResult.warnings[0]}` : ''}
                  </div>
                </div>
              </div>
            ) : (
              <div className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center">
                <div className="flex h-14 w-14 items-center justify-center rounded-2xl bg-[var(--pc-surface)] shadow-xs">
                  <FileSearch size={28} className="text-[var(--pc-button)]" />
                </div>
                <h2 className="text-[16px] font-semibold">Run OCR completely offline</h2>
                <p className="max-w-md text-[13px] leading-relaxed text-[var(--pc-text-secondary)]">
                  Select a scanned image or PDF, verify your language pack (English built-in;
                  Hindi &amp; Gujarati require explicit local packs), and extract editable text or
                  generate a searchable PDF with zero cloud calls.
                </p>
                <div className="flex flex-wrap justify-center gap-2 pt-1">
                  <button
                    type="button"
                    onClick={() => fileInputRef.current?.click()}
                    className="flex items-center gap-2 rounded-full bg-[var(--pc-button)] px-5 py-2 text-[13px] font-semibold text-white hover:opacity-95"
                  >
                    <FolderOpen size={15} />
                    Choose PDF or image
                  </button>
                  <button
                    type="button"
                    onClick={() => setTab('languages')}
                    className="flex items-center gap-2 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 py-2 text-[13px] font-medium hover:bg-[var(--pc-pressed)]"
                  >
                    <Languages size={15} />
                    Language packs
                  </button>
                </div>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
