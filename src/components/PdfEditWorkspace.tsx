import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  CheckCircle2,
  CopyPlus,
  FilePlus2,
  ImagePlus,
  Info,
  Merge,
  Redo2,
  RotateCcw,
  RotateCw,
  Save,
  Scissors,
  ShieldCheck,
  Trash2,
  Type,
  Undo2,
  X,
} from 'lucide-react';
import type { PDFDocumentProxy } from 'pdfjs-dist';
import type { StoredDocMeta } from '../types';
import { combinePdfs, openPdfJsDoc } from '../lib/pdfEngine';
import {
  applyEditWorkspaceCore,
  executeTransactionalPdfSave,
  extractPdfPagesCore,
  readPdfMetadataCore,
  splitPdfByRangesCore,
} from '../lib/pdfEditCore';
import { createId, loadDocBytes } from '../lib/storage';
import { getModificationWarningForSignedPdf } from '../security/pdfSignatureCore';
import {
  EDIT_LIMITS,
  TEXT_EDITING_DISCLOSURE,
  buildSaveCopyName,
  clearEditRecovery,
  createHistoryStack,
  createInitialEditState,
  deletePagePlanItem,
  duplicatePagePlanItem,
  isEditStateDirty,
  loadEditRecovery,
  movePagePlanItem,
  parsePageRanges,
  pushHistoryState,
  redoHistoryState,
  remapObjectsForPageDelete,
  remapObjectsForPageInsert,
  remapObjectsForPageMove,
  rotatePagePlanItem,
  saveEditRecovery,
  summarizeEditDirtyState,
  undoHistoryState,
  type EditHistoryStack,
  type EditObject,
  type EditRecoveryRecord,
  type EditWorkspaceState,
  type EditWorkspaceTab,
  type PageNumberPosition,
  type ValidationReport,
} from '../editor/editModel';
import { EditWorkspaceObjectsCanvas } from './EditWorkspaceObjectsCanvas';

export interface PdfEditWorkspaceProps {
  doc: StoredDocMeta;
  allDocs: StoredDocMeta[];
  initialPageIndex?: number;
  initialTab?: EditWorkspaceTab;
  onClose: () => void;
  onCreateCopy: (name: string, bytes: Uint8Array, detail?: string) => Promise<void>;
  onOverwriteSource: (doc: StoredDocMeta, bytes: Uint8Array, detail?: string) => Promise<void>;
  onShowToast: (msg: string) => void;
}

export function PdfEditWorkspace({
  doc,
  allDocs,
  initialPageIndex = 0,
  initialTab = 'objects',
  onClose,
  onCreateCopy,
  onOverwriteSource,
  onShowToast,
}: PdfEditWorkspaceProps) {
  const [sourceBytes, setSourceBytes] = useState<Uint8Array | null>(null);
  const [pdfDoc, setPdfDoc] = useState<PDFDocumentProxy | null>(null);
  const [sourcePageCount, setSourcePageCount] = useState(Math.max(1, doc.pageCount || 1));
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);

  const [history, setHistory] = useState<EditHistoryStack>(() =>
    createHistoryStack(createInitialEditState(doc.pageCount || 1))
  );
  const state = history.present;

  const [tab, setTab] = useState<EditWorkspaceTab>(initialTab);
  const [activePage, setActivePage] = useState(
    Math.max(0, Math.min(initialPageIndex, Math.max(0, (doc.pageCount || 1) - 1)))
  );
  const [selectedObjectId, setSelectedObjectId] = useState<string | null>(null);
  const [recoveryCandidate, setRecoveryCandidate] = useState<EditRecoveryRecord | null>(null);

  // Split & Merge tab state
  const [rangeSpec, setRangeSpec] = useState(`1-${Math.max(1, Math.min(2, doc.pageCount || 1))}`);
  const [extractSelected, setExtractSelected] = useState<number[]>([0]);
  const [mergeTargetId, setMergeTargetId] = useState<string>('');
  const [splitBusy, setSplitBusy] = useState(false);

  // Transactional Save dialog state
  const [saveDialogOpen, setSaveDialogOpen] = useState(false);
  const [saveMode, setSaveMode] = useState<'save_copy' | 'overwrite_source'>('save_copy');
  const [copyName, setCopyName] = useState(() => buildSaveCopyName(doc.name));
  const [overwriteConfirmed, setOverwriteConfirmed] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [lastValidation, setLastValidation] = useState<ValidationReport | null>(null);

  const imgInputRef = useRef<HTMLInputElement>(null);

  // Load source bytes, pdf.js document, existing metadata, and check recovery journal
  useEffect(() => {
    let active = true;
    let openedDoc: PDFDocumentProxy | null = null;
    (async () => {
      try {
        setLoading(true);
        const bytes = await loadDocBytes(doc.id);
        if (!bytes) throw new Error('Could not load document bytes from local storage.');
        const loaded = await openPdfJsDoc(bytes);
        openedDoc = loaded;
        const meta = await readPdfMetadataCore(bytes).catch(() => ({
          title: '',
          author: doc.author ?? '',
          subject: doc.subject ?? '',
          keywords: (doc.keywords ?? []).join(', '),
          creator: 'PdfCraft',
          pageCount: loaded.numPages,
        }));
        if (!active) {
          await loaded.destroy();
          return;
        }
        setSourceBytes(bytes);
        setPdfDoc(loaded);
        setSourcePageCount(loaded.numPages);
        setActivePage((p) => Math.max(0, Math.min(p, Math.max(0, loaded.numPages - 1))));
        setRangeSpec(loaded.numPages >= 2 ? `1-1, 2-${loaded.numPages}` : '1-1');
        setHistory(
          createHistoryStack(
            createInitialEditState(loaded.numPages, {
              title: meta.title,
              author: meta.author,
              subject: meta.subject,
              keywords: meta.keywords,
              creator: meta.creator || 'PdfCraft',
            })
          )
        );
        const rec = loadEditRecovery(doc.id);
        if (rec && rec.state && rec.state.plan?.length > 0) {
          setRecoveryCandidate(rec);
        }
      } catch (err) {
        if (active) {
          setLoadError(err instanceof Error ? err.message : 'Unable to open PDF for editing.');
        }
      } finally {
        if (active) setLoading(false);
      }
    })();

    return () => {
      active = false;
      openedDoc?.destroy().catch(() => undefined);
    };
  }, [doc.id, doc.author, doc.subject, doc.keywords]);

  const dirtySummary = useMemo(
    () => summarizeEditDirtyState(state, sourcePageCount),
    [state, sourcePageCount]
  );
  const isDirty = isEditStateDirty(state, sourcePageCount);
  const signedPdfWarning = useMemo(
    () => (sourceBytes ? getModificationWarningForSignedPdf(sourceBytes) : null),
    [sourceBytes]
  );

  // Persist interrupted-operation recovery journal whenever state changes
  useEffect(() => {
    if (loading || !isDirty) return;
    const t = setTimeout(() => {
      saveEditRecovery({
        docId: doc.id,
        docName: doc.name,
        sourceVersion: doc.version ?? 1,
        savedAt: Date.now(),
        state,
        dirtySummary,
      });
    }, 350);
    return () => clearTimeout(t);
  }, [doc.id, doc.name, doc.version, state, dirtySummary, isDirty, loading]);

  const commit = (updater: (prev: EditWorkspaceState) => EditWorkspaceState) => {
    setHistory((h) => pushHistoryState(h, updater(h.present)));
  };

  const selectedObject = useMemo(
    () => state.objects.find((o) => o.id === selectedObjectId) ?? null,
    [state.objects, selectedObjectId]
  );

  const handleAddText = () => {
    const id = createId();
    const obj: EditObject = {
      id,
      pageIndex: activePage,
      kind: 'text',
      x: 0.12,
      y: 0.14,
      w: 0.42,
      h: 0.08,
      opacity: 1,
      text: 'Added text',
      color: '#111827',
      fontSize: 16,
      bold: false,
    };
    commit((prev) => ({ ...prev, objects: [...prev.objects, obj] }));
    setSelectedObjectId(id);
  };

  const handleAddTextPatch = () => {
    const id = createId();
    const obj: EditObject = {
      id,
      pageIndex: activePage,
      kind: 'text_patch',
      x: 0.12,
      y: 0.26,
      w: 0.44,
      h: 0.07,
      opacity: 1,
      text: 'Replacement text',
      color: '#111827',
      backgroundColor: '#ffffff',
      fontSize: 13,
      bold: false,
    };
    commit((prev) => ({ ...prev, objects: [...prev.objects, obj] }));
    setSelectedObjectId(id);
  };

  const handleInsertImageFile = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    if (!['image/png', 'image/jpeg'].includes(file.type)) {
      onShowToast('Choose a PNG or JPEG image to insert into a PDF.');
      return;
    }
    if (file.size > EDIT_LIMITS.maxImageBytes) {
      onShowToast('Image exceeds the 12 MiB limit.');
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      const dataUrl = typeof reader.result === 'string' ? reader.result : '';
      if (!dataUrl) return;
      const id = createId();
      const obj: EditObject = {
        id,
        pageIndex: activePage,
        kind: 'image',
        x: 0.2,
        y: 0.3,
        w: 0.34,
        h: 0.22,
        opacity: 1,
        dataUrl,
        label: file.name,
      };
      commit((prev) => ({ ...prev, objects: [...prev.objects, obj] }));
      setSelectedObjectId(id);
      setTab('objects');
    };
    reader.readAsDataURL(file);
  };

  const handleUpdateObject = (id: string, patch: Partial<EditObject>) => {
    setHistory((h) => ({
      ...h,
      present: {
        ...h.present,
        objects: h.present.objects.map((o) =>
          o.id === id ? ({ ...o, ...patch } as EditObject) : o
        ),
      },
    }));
  };

  const handleDeleteObject = (id: string) => {
    commit((prev) => ({
      ...prev,
      objects: prev.objects.filter((o) => o.id !== id),
    }));
    if (selectedObjectId === id) setSelectedObjectId(null);
  };

  // Page operations
  const handleMovePage = (idx: number, dir: -1 | 1) => {
    const nextIdx = idx + dir;
    if (nextIdx < 0 || nextIdx >= state.plan.length) return;
    commit((prev) => ({
      ...prev,
      plan: movePagePlanItem(prev.plan, idx, nextIdx),
      objects: remapObjectsForPageMove(prev.objects, idx, nextIdx),
    }));
    setActivePage(nextIdx);
  };

  const handleDuplicatePage = (idx: number) => {
    commit((prev) => ({
      ...prev,
      plan: duplicatePagePlanItem(prev.plan, idx, `pg-dup-${createId().slice(0, 8)}`),
      objects: remapObjectsForPageInsert(prev.objects, idx + 1),
    }));
    onShowToast(`Duplicated page ${idx + 1}`);
  };

  const handleRotatePage = (idx: number, delta: number) => {
    commit((prev) => ({
      ...prev,
      plan: rotatePagePlanItem(prev.plan, idx, delta),
    }));
  };

  const handleDeletePage = (idx: number) => {
    if (state.plan.length <= 1) return;
    commit((prev) => ({
      ...prev,
      plan: deletePagePlanItem(prev.plan, idx),
      objects: remapObjectsForPageDelete(prev.objects, idx),
    }));
    setActivePage((p) => Math.max(0, Math.min(p, state.plan.length - 2)));
  };

  const handleInsertBlankPage = () => {
    commit((prev) => ({
      ...prev,
      plan: [
        ...prev.plan.slice(0, activePage + 1),
        { id: `pg-blank-${createId().slice(0, 8)}`, kind: 'blank', rotateDelta: 0 },
        ...prev.plan.slice(activePage + 1),
      ],
      objects: remapObjectsForPageInsert(prev.objects, activePage + 1),
    }));
    setActivePage(activePage + 1);
  };

  // Split / Extract / Merge (always save as new copies — never overwrite source!)
  const handleExtractPages = async () => {
    if (!sourceBytes || extractSelected.length === 0) return;
    setSplitBusy(true);
    try {
      const sorted = [...extractSelected].sort((a, b) => a - b);
      const out = await extractPdfPagesCore(sourceBytes, sorted);
      const label = sorted.map((p) => p + 1).join(',');
      const stem = doc.name.replace(/\.pdf$/i, '');
      await onCreateCopy(`${stem} (extracted p${label}).pdf`, out, `Extracted ${sorted.length} pages`);
      onShowToast(`Saved extracted pages as a new PDF`);
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'Failed to extract pages.');
    } finally {
      setSplitBusy(false);
    }
  };

  const handleSplitRanges = async () => {
    if (!sourceBytes) return;
    const parsed = parsePageRanges(rangeSpec, sourcePageCount);
    if (!parsed.ok) {
      onShowToast(parsed.error);
      return;
    }
    setSplitBusy(true);
    try {
      const parts = await splitPdfByRangesCore(sourceBytes, rangeSpec, doc.name);
      for (const part of parts) {
        await onCreateCopy(part.name, part.bytes, `Split part (${part.pageCount} pages)`);
      }
      onShowToast(`Created ${parts.length} split PDF copies`);
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'Split failed.');
    } finally {
      setSplitBusy(false);
    }
  };

  const handleMergeWithDoc = async () => {
    if (!sourceBytes || !mergeTargetId) return;
    const other = allDocs.find((d) => d.id === mergeTargetId);
    if (!other) return;
    setSplitBusy(true);
    try {
      const otherBytes = await loadDocBytes(other.id);
      if (!otherBytes) throw new Error(`Could not load "${other.name}".`);
      const merged = await combinePdfs([sourceBytes, otherBytes]);
      const stem = doc.name.replace(/\.pdf$/i, '');
      await onCreateCopy(`${stem} + ${other.name}`, merged, `Merged with ${other.name}`);
      onShowToast(`Saved merged copy`);
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'Merge failed.');
    } finally {
      setSplitBusy(false);
    }
  };

  // Transactional Save Commit
  const handleTransactionalSave = async () => {
    if (!sourceBytes) return;
    setSaving(true);
    setSaveError(null);
    setLastValidation(null);
    try {
      const result = await executeTransactionalPdfSave({
        request: {
          mode: saveMode,
          overwriteConfirmed,
          sourceName: doc.name,
          copyName,
        },
        expectedPageCount: state.plan.length,
        buildBytes: () =>
          applyEditWorkspaceCore(sourceBytes, state, {
            currentPageIndex: activePage,
          }),
        commit: async (targetName, outBytes, mode) => {
          if (mode === 'save_copy') {
            await onCreateCopy(targetName, outBytes, dirtySummary || 'Edited copy');
          } else {
            await onOverwriteSource(doc, outBytes, dirtySummary || 'Edited source');
          }
        },
      });
      clearEditRecovery(doc.id);
      setLastValidation(result.report);
      onShowToast(
        result.mode === 'save_copy'
          ? `Saved validated copy: ${result.targetName}`
          : `Updated ${result.targetName} (validated)`
      );
      setTimeout(() => {
        setSaveDialogOpen(false);
        onClose();
      }, 650);
    } catch (err) {
      setSaveError(err instanceof Error ? err.message : 'Save failed.');
    } finally {
      setSaving(false);
    }
  };

  const mergeCandidates = allDocs.filter(
    (d) => !d.deletedAt && d.id !== doc.id && (d.format || 'pdf') === 'pdf'
  );
  const rangePreview = parsePageRanges(rangeSpec, sourcePageCount);

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="PDF Editing Workspace"
      data-ready={!loading && !loadError ? 'true' : 'false'}
      className="fixed inset-0 z-50 flex flex-col bg-[var(--pc-desk)] text-[var(--pc-text)]"
    >
      <input
        ref={imgInputRef}
        type="file"
        accept="image/png,image/jpeg"
        className="hidden"
        onChange={handleInsertImageFile}
      />

      {/* Top Workspace Bar */}
      <header className="flex h-14 shrink-0 items-center gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-toolbar)] px-3 shadow-xs">
        <button
          type="button"
          onClick={onClose}
          aria-label="Close edit workspace"
          className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
        >
          <X size={20} />
        </button>
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-[14.5px] font-semibold text-[var(--pc-label)]">
            <span className="sm:hidden">Edit PDF</span>
            <span className="hidden sm:inline">
              Edit Workspace · {doc.name.replace(/\.pdf$/i, '')}
            </span>
          </h2>
          <p className="truncate text-[11px] text-[var(--pc-text-secondary)]">
            {dirtySummary ? `Unsaved: ${dirtySummary}` : 'Source untouched until saved'}
          </p>
        </div>

        <button
          type="button"
          disabled={history.past.length === 0}
          onClick={() => setHistory((h) => undoHistoryState(h))}
          aria-label="Undo edit"
          className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)] disabled:opacity-30"
        >
          <Undo2 size={18} />
        </button>
        <button
          type="button"
          disabled={history.future.length === 0}
          onClick={() => setHistory((h) => redoHistoryState(h))}
          aria-label="Redo edit"
          className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)] disabled:opacity-30"
        >
          <Redo2 size={18} />
        </button>
        <button
          type="button"
          disabled={loading || !!loadError}
          onClick={() => {
            setSaveError(null);
            setLastValidation(null);
            setOverwriteConfirmed(false);
            setSaveMode('save_copy');
            setCopyName(buildSaveCopyName(doc.name));
            setSaveDialogOpen(true);
          }}
          className="ml-1 flex h-9 items-center gap-1.5 rounded-full bg-[var(--pc-button)] px-4 text-[13px] font-semibold text-white shadow-sm hover:opacity-95 disabled:opacity-40"
        >
          <Save size={15} />
          <span>Save…</span>
        </button>
      </header>

      {/* Interrupted-Session Recovery Banner */}
      {recoveryCandidate && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-amber-500/30 bg-amber-500/10 px-4 py-2 text-[12.5px] text-amber-900 dark:text-amber-200">
          <div className="flex items-center gap-2">
            <AlertTriangle size={15} className="shrink-0" />
            <span>
              Unsaved session found ({recoveryCandidate.dirtySummary || 'draft edits'} from{' '}
              {new Date(recoveryCandidate.savedAt).toLocaleString()}).
            </span>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => {
                setHistory(createHistoryStack(recoveryCandidate.state));
                setRecoveryCandidate(null);
                onShowToast('Recovered unsaved edit session');
              }}
              className="rounded-full bg-amber-600 px-3 py-1 text-[12px] font-semibold text-white hover:bg-amber-700"
            >
              Recover
            </button>
            <button
              type="button"
              onClick={() => {
                clearEditRecovery(doc.id);
                setRecoveryCandidate(null);
              }}
              className="rounded-full border border-amber-600/40 px-3 py-1 text-[12px] font-medium"
            >
              Discard
            </button>
          </div>
        </div>
      )}

      {/* Honest Text-Editing Disclosure */}
      <div className="flex items-start gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 py-1.5 text-[11.5px] text-[var(--pc-text-secondary)]">
        <Info size={14} className="mt-0.5 shrink-0 text-[var(--pc-accent)]" />
        <span className="line-clamp-2 sm:line-clamp-none">{TEXT_EDITING_DISCLOSURE}</span>
      </div>

      {/* Digital Signature Invalidation Warning */}
      {signedPdfWarning && (
        <div
          role="alert"
          className="flex items-start gap-2 border-b border-amber-500/40 bg-amber-500/12 px-4 py-1.5 text-[11.5px] text-[var(--pc-text)]"
        >
          <AlertTriangle size={14} className="mt-0.5 shrink-0 text-amber-600" />
          <span>{signedPdfWarning}</span>
        </div>
      )}

      {/* Main Responsive Workspace Body */}
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden lg:flex-row">
        {/* Left/Top Tool Tabs */}
        <nav
          aria-label="Edit workspace sections"
          className="flex shrink-0 gap-1 overflow-x-auto border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] p-2 lg:w-44 lg:flex-col lg:border-r lg:border-b-0"
        >
          {(
            [
              { id: 'objects', label: 'Objects' },
              { id: 'pages', label: `Pages (${state.plan.length})` },
              { id: 'decorate', label: 'Watermark' },
              { id: 'metadata', label: 'Metadata' },
              { id: 'split_merge', label: 'Split & Merge' },
            ] as const
          ).map((t) => (
            <button
              key={t.id}
              type="button"
              aria-pressed={tab === t.id}
              onClick={() => setTab(t.id)}
              className={`shrink-0 rounded-xl px-3 py-2 text-left text-[13px] font-medium transition-colors ${
                tab === t.id
                  ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                  : 'text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface-raised)] hover:text-[var(--pc-text)]'
              }`}
            >
              {t.label}
            </button>
          ))}
        </nav>

        {/* Center Live Edit Preview */}
        <main className="flex min-h-0 min-w-0 flex-1 flex-col items-center overflow-auto px-3 py-4">
          {loading ? (
            <div className="py-20 text-[14px] text-[var(--pc-text-secondary)]">
              Preparing live edit preview…
            </div>
          ) : loadError ? (
            <div className="max-w-md rounded-2xl border border-[var(--pc-red)]/30 bg-[var(--pc-surface)] p-6 text-center">
              <p className="text-[14px] font-medium text-[var(--pc-red)]">{loadError}</p>
            </div>
          ) : (
            <>
              <div className="mb-3 flex items-center gap-2">
                <button
                  type="button"
                  disabled={activePage <= 0}
                  onClick={() => setActivePage((p) => Math.max(0, p - 1))}
                  aria-label="Previous preview page"
                  className="rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-1.5 disabled:opacity-30"
                >
                  <ArrowLeft size={16} />
                </button>
                <span className="min-w-[88px] text-center text-[12.5px] font-medium tabular-nums">
                  Page {activePage + 1} / {state.plan.length}
                </span>
                <button
                  type="button"
                  disabled={activePage >= state.plan.length - 1}
                  onClick={() => setActivePage((p) => Math.min(state.plan.length - 1, p + 1))}
                  aria-label="Next preview page"
                  className="rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-1.5 disabled:opacity-30"
                >
                  <ArrowRight size={16} />
                </button>
              </div>

              <EditWorkspaceObjectsCanvas
                pdfDoc={pdfDoc}
                state={state}
                activePageIndex={activePage}
                selectedObjectId={selectedObjectId}
                onSelectObject={setSelectedObjectId}
                onUpdateObject={handleUpdateObject}
                onDeleteObject={handleDeleteObject}
              />
            </>
          )}
        </main>

        {/* Right / Bottom Inspector Panel */}
        <aside className="max-h-[42vh] shrink-0 overflow-y-auto border-t border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4 lg:max-h-none lg:w-80 lg:border-t-0 lg:border-l">
          {tab === 'objects' && (
            <div className="space-y-4">
              <div className="grid grid-cols-1 gap-2">
                <button
                  type="button"
                  disabled={loading || !!loadError}
                  onClick={handleAddText}
                  className="flex items-center gap-2 rounded-xl border border-[var(--pc-divider)] px-3 py-2 text-[13px] font-medium hover:bg-[var(--pc-surface-raised)] disabled:opacity-40"
                >
                  <Type size={16} className="text-[var(--pc-accent)]" />
                  Add text block
                </button>
                <button
                  type="button"
                  disabled={loading || !!loadError}
                  onClick={handleAddTextPatch}
                  className="flex items-center gap-2 rounded-xl border border-[var(--pc-divider)] px-3 py-2 text-[13px] font-medium hover:bg-[var(--pc-surface-raised)] disabled:opacity-40"
                >
                  <Type size={16} className="text-amber-600" />
                  Cover &amp; replace text patch
                </button>
                <button
                  type="button"
                  disabled={loading || !!loadError}
                  onClick={() => imgInputRef.current?.click()}
                  className="flex items-center gap-2 rounded-xl border border-[var(--pc-divider)] px-3 py-2 text-[13px] font-medium hover:bg-[var(--pc-surface-raised)] disabled:opacity-40"
                >
                  <ImagePlus size={16} className="text-emerald-600" />
                  Insert image (PNG / JPEG)
                </button>
              </div>

              {selectedObject ? (
                <div className="space-y-3 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3">
                  <div className="flex items-center justify-between">
                    <span className="text-[12px] font-semibold uppercase tracking-wide text-[var(--pc-text-secondary)]">
                      Selected: {selectedObject.kind.replace('_', ' ')}
                    </span>
                    <button
                      type="button"
                      onClick={() => handleDeleteObject(selectedObject.id)}
                      className="text-[var(--pc-red)]"
                      aria-label="Remove object"
                    >
                      <Trash2 size={15} />
                    </button>
                  </div>

                  {selectedObject.kind !== 'image' && (
                    <>
                      <label className="block text-[12px]">
                        <span className="text-[var(--pc-text-secondary)]">Text content</span>
                        <textarea
                          rows={2}
                          value={selectedObject.text}
                          onChange={(e) => handleUpdateObject(selectedObject.id, { text: e.target.value })}
                          className="mt-1 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 py-1.5 text-[13px]"
                        />
                      </label>
                      <div className="grid grid-cols-2 gap-2">
                        <label className="block text-[12px]">
                          <span className="text-[var(--pc-text-secondary)]">Size (pt)</span>
                          <input
                            type="number"
                            min={6}
                            max={96}
                            value={selectedObject.fontSize}
                            onChange={(e) =>
                              handleUpdateObject(selectedObject.id, {
                                fontSize: Math.max(6, Math.min(96, Number(e.target.value) || 12)),
                              })
                            }
                            className="mt-1 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 py-1 text-[13px]"
                          />
                        </label>
                        <label className="block text-[12px]">
                          <span className="text-[var(--pc-text-secondary)]">Color</span>
                          <input
                            type="color"
                            value={selectedObject.color}
                            onChange={(e) => handleUpdateObject(selectedObject.id, { color: e.target.value })}
                            className="mt-1 h-8 w-full rounded border border-[var(--pc-divider)] bg-[var(--pc-surface)]"
                          />
                        </label>
                      </div>
                      <label className="flex items-center gap-2 text-[12.5px]">
                        <input
                          type="checkbox"
                          checked={selectedObject.bold}
                          onChange={(e) => handleUpdateObject(selectedObject.id, { bold: e.target.checked })}
                          className="accent-[var(--pc-accent)]"
                        />
                        Bold weight
                      </label>
                      {selectedObject.kind === 'text_patch' && (
                        <label className="block text-[12px]">
                          <span className="text-[var(--pc-text-secondary)]">Cover background</span>
                          <input
                            type="color"
                            value={selectedObject.backgroundColor}
                            onChange={(e) =>
                              handleUpdateObject(selectedObject.id, {
                                backgroundColor: e.target.value,
                              })
                            }
                            className="mt-1 h-8 w-full rounded border border-[var(--pc-divider)] bg-[var(--pc-surface)]"
                          />
                        </label>
                      )}
                    </>
                  )}

                  <label className="block text-[12px]">
                    <div className="flex justify-between text-[var(--pc-text-secondary)]">
                      <span>Opacity</span>
                      <span>{Math.round(selectedObject.opacity * 100)}%</span>
                    </div>
                    <input
                      type="range"
                      min={0.1}
                      max={1}
                      step={0.05}
                      value={selectedObject.opacity}
                      onChange={(e) =>
                        handleUpdateObject(selectedObject.id, { opacity: Number(e.target.value) })
                      }
                      className="mt-1 w-full accent-[var(--pc-accent)]"
                    />
                  </label>
                </div>
              ) : (
                <p className="text-[12.5px] text-[var(--pc-text-secondary)]">
                  Add a text block, overlay patch, or image, then drag directly on the page preview to position or resize.
                </p>
              )}
            </div>
          )}

          {tab === 'pages' && (
            <div className="space-y-4">
              <button
                type="button"
                onClick={handleInsertBlankPage}
                className="flex w-full items-center justify-center gap-2 rounded-xl border border-[var(--pc-divider)] px-3 py-2 text-[13px] font-medium hover:bg-[var(--pc-surface-raised)]"
              >
                <FilePlus2 size={16} className="text-[var(--pc-accent)]" />
                Insert blank after page {activePage + 1}
              </button>

              <div className="space-y-2">
                {state.plan.map((item, idx) => (
                  <div
                    key={item.id}
                    className={`flex items-center justify-between rounded-xl border px-2.5 py-2 text-[12.5px] ${
                      idx === activePage
                        ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)]'
                        : 'border-[var(--pc-divider)]'
                    }`}
                  >
                    <button
                      type="button"
                      onClick={() => setActivePage(idx)}
                      className="min-w-0 flex-1 truncate text-left font-medium"
                    >
                      {idx + 1}. {item.kind === 'blank' ? 'Blank page' : `Source p${item.sourceIndex + 1}`}
                      {item.rotateDelta !== 0 ? ` · ${item.rotateDelta}°` : ''}
                    </button>
                    <div className="flex items-center gap-0.5">
                      <button
                        type="button"
                        disabled={idx === 0}
                        onClick={() => handleMovePage(idx, -1)}
                        aria-label={`Move page ${idx + 1} up`}
                        className="rounded p-1 hover:bg-[var(--pc-pressed)] disabled:opacity-30"
                      >
                        <ArrowLeft size={13} />
                      </button>
                      <button
                        type="button"
                        disabled={idx === state.plan.length - 1}
                        onClick={() => handleMovePage(idx, 1)}
                        aria-label={`Move page ${idx + 1} down`}
                        className="rounded p-1 hover:bg-[var(--pc-pressed)] disabled:opacity-30"
                      >
                        <ArrowRight size={13} />
                      </button>
                      <button
                        type="button"
                        onClick={() => handleRotatePage(idx, -90)}
                        aria-label={`Rotate page ${idx + 1} left`}
                        className="rounded p-1 hover:bg-[var(--pc-pressed)]"
                      >
                        <RotateCcw size={13} />
                      </button>
                      <button
                        type="button"
                        onClick={() => handleRotatePage(idx, 90)}
                        aria-label={`Rotate page ${idx + 1} right`}
                        className="rounded p-1 hover:bg-[var(--pc-pressed)]"
                      >
                        <RotateCw size={13} />
                      </button>
                      <button
                        type="button"
                        onClick={() => handleDuplicatePage(idx)}
                        aria-label={`Duplicate page ${idx + 1}`}
                        className="rounded p-1 hover:bg-[var(--pc-pressed)]"
                      >
                        <CopyPlus size={13} />
                      </button>
                      <button
                        type="button"
                        disabled={state.plan.length <= 1}
                        onClick={() => handleDeletePage(idx)}
                        aria-label={`Delete page ${idx + 1}`}
                        className="rounded p-1 text-[var(--pc-red)] hover:bg-[var(--pc-pressed)] disabled:opacity-30"
                      >
                        <Trash2 size={13} />
                      </button>
                    </div>
                  </div>
                ))}
              </div>

              <div className="rounded-xl border border-[var(--pc-divider)] p-3">
                <h3 className="mb-2 text-[12.5px] font-semibold">Crop margins (all pages)</h3>
                <div className="grid grid-cols-2 gap-2.5">
                  {(['top', 'bottom', 'left', 'right'] as const).map((side) => (
                    <label key={side} className="block text-[11.5px]">
                      <div className="flex justify-between text-[var(--pc-text-secondary)]">
                        <span className="capitalize">{side}</span>
                        <span>{state.cropAll[side]}%</span>
                      </div>
                      <input
                        type="range"
                        min={0}
                        max={35}
                        value={state.cropAll[side]}
                        onChange={(e) => {
                          const v = Number(e.target.value);
                          commit((prev) => ({ ...prev, cropAll: { ...prev.cropAll, [side]: v } }));
                        }}
                        className="mt-1 w-full accent-[var(--pc-accent)]"
                      />
                    </label>
                  ))}
                </div>
              </div>
            </div>
          )}

          {tab === 'decorate' && (
            <div className="space-y-4">
              {/* Watermark */}
              <div className="space-y-2.5 rounded-xl border border-[var(--pc-divider)] p-3">
                <label className="flex items-center justify-between text-[13px] font-semibold">
                  <span>Watermark</span>
                  <input
                    type="checkbox"
                    checked={state.watermark.enabled}
                    onChange={(e) =>
                      commit((prev) => ({
                        ...prev,
                        watermark: { ...prev.watermark, enabled: e.target.checked },
                      }))
                    }
                    className="accent-[var(--pc-accent)]"
                  />
                </label>
                {state.watermark.enabled && (
                  <>
                    <input
                      type="text"
                      aria-label="Watermark text"
                      value={state.watermark.text}
                      onChange={(e) =>
                        commit((prev) => ({
                          ...prev,
                          watermark: { ...prev.watermark, text: e.target.value },
                        }))
                      }
                      placeholder="CONFIDENTIAL"
                      className="w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1.5 text-[13px]"
                    />
                    <div className="grid grid-cols-2 gap-2 text-[11.5px]">
                      <label>
                        Opacity ({Math.round(state.watermark.opacity * 100)}%)
                        <input
                          type="range"
                          min={0.05}
                          max={0.85}
                          step={0.05}
                          value={state.watermark.opacity}
                          onChange={(e) =>
                            commit((prev) => ({
                              ...prev,
                              watermark: { ...prev.watermark, opacity: Number(e.target.value) },
                            }))
                          }
                          className="w-full accent-[var(--pc-accent)]"
                        />
                      </label>
                      <label>
                        Angle ({state.watermark.rotationDeg}°)
                        <input
                          type="range"
                          min={-90}
                          max={90}
                          step={5}
                          value={state.watermark.rotationDeg}
                          onChange={(e) =>
                            commit((prev) => ({
                              ...prev,
                              watermark: { ...prev.watermark, rotationDeg: Number(e.target.value) },
                            }))
                          }
                          className="w-full accent-[var(--pc-accent)]"
                        />
                      </label>
                    </div>
                  </>
                )}
              </div>

              {/* Headers & Footers */}
              <div className="space-y-2 rounded-xl border border-[var(--pc-divider)] p-3">
                <label className="flex items-center justify-between text-[13px] font-semibold">
                  <span>Headers &amp; footers</span>
                  <input
                    type="checkbox"
                    checked={state.headerFooter.enabled}
                    onChange={(e) =>
                      commit((prev) => ({
                        ...prev,
                        headerFooter: { ...prev.headerFooter, enabled: e.target.checked },
                      }))
                    }
                    className="accent-[var(--pc-accent)]"
                  />
                </label>
                {state.headerFooter.enabled && (
                  <div className="space-y-1.5 text-[12px]">
                    <p className="text-[11px] text-[var(--pc-text-secondary)]">
                      Tokens: <code>{'{page}'}</code>, <code>{'{total}'}</code>, <code>{'{date}'}</code>
                    </p>
                    <input
                      type="text"
                      placeholder="Header left"
                      value={state.headerFooter.headerLeft}
                      onChange={(e) =>
                        commit((p) => ({ ...p, headerFooter: { ...p.headerFooter, headerLeft: e.target.value } }))
                      }
                      className="w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1"
                    />
                    <input
                      type="text"
                      placeholder="Header center"
                      value={state.headerFooter.headerCenter}
                      onChange={(e) =>
                        commit((p) => ({ ...p, headerFooter: { ...p.headerFooter, headerCenter: e.target.value } }))
                      }
                      className="w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1"
                    />
                    <input
                      type="text"
                      placeholder="Footer left"
                      value={state.headerFooter.footerLeft}
                      onChange={(e) =>
                        commit((p) => ({ ...p, headerFooter: { ...p.headerFooter, footerLeft: e.target.value } }))
                      }
                      className="w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1"
                    />
                    <input
                      type="text"
                      placeholder="Footer right"
                      value={state.headerFooter.footerRight}
                      onChange={(e) =>
                        commit((p) => ({ ...p, headerFooter: { ...p.headerFooter, footerRight: e.target.value } }))
                      }
                      className="w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1"
                    />
                  </div>
                )}
              </div>

              {/* Page Numbers */}
              <div className="space-y-2 rounded-xl border border-[var(--pc-divider)] p-3">
                <label className="flex items-center justify-between text-[13px] font-semibold">
                  <span>Page numbers</span>
                  <input
                    type="checkbox"
                    checked={state.pageNumbers.enabled}
                    onChange={(e) =>
                      commit((prev) => ({
                        ...prev,
                        pageNumbers: { ...prev.pageNumbers, enabled: e.target.checked },
                      }))
                    }
                    className="accent-[var(--pc-accent)]"
                  />
                </label>
                {state.pageNumbers.enabled && (
                  <div className="space-y-2 text-[12px]">
                    <select
                      aria-label="Page number position"
                      value={state.pageNumbers.position}
                      onChange={(e) =>
                        commit((p) => ({
                          ...p,
                          pageNumbers: {
                            ...p.pageNumbers,
                            position: e.target.value as PageNumberPosition,
                          },
                        }))
                      }
                      className="w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1.5"
                    >
                      <option value="bottom-center">Bottom center</option>
                      <option value="bottom-right">Bottom right</option>
                      <option value="bottom-left">Bottom left</option>
                      <option value="top-center">Top center</option>
                      <option value="top-right">Top right</option>
                    </select>
                    <select
                      aria-label="Page number format"
                      value={state.pageNumbers.format}
                      onChange={(e) =>
                        commit((p) => ({
                          ...p,
                          pageNumbers: {
                            ...p.pageNumbers,
                            format: e.target.value as 'number' | 'page_n' | 'page_n_of_m',
                          },
                        }))
                      }
                      className="w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1.5"
                    >
                      <option value="page_n_of_m">Page 1 of N</option>
                      <option value="page_n">Page 1</option>
                      <option value="number">1</option>
                    </select>
                    <label className="flex items-center gap-2">
                      <input
                        type="checkbox"
                        checked={state.pageNumbers.skipFirstPage}
                        onChange={(e) =>
                          commit((p) => ({
                            ...p,
                            pageNumbers: { ...p.pageNumbers, skipFirstPage: e.target.checked },
                          }))
                        }
                        className="accent-[var(--pc-accent)]"
                      />
                      Skip cover page
                    </label>
                  </div>
                )}
              </div>
            </div>
          )}

          {tab === 'metadata' && (
            <div className="space-y-3 text-[12.5px]">
              {(
                [
                  { key: 'title', label: 'Title' },
                  { key: 'author', label: 'Author' },
                  { key: 'subject', label: 'Subject' },
                  { key: 'keywords', label: 'Keywords (comma-separated)' },
                  { key: 'creator', label: 'Creator' },
                ] as const
              ).map(({ key, label }) => (
                <label key={key} className="block">
                  <span className="text-[var(--pc-text-secondary)]">{label}</span>
                  <input
                    type="text"
                    value={state.metadata[key]}
                    onChange={(e) =>
                      commit((p) => ({
                        ...p,
                        metadata: { ...p.metadata, [key]: e.target.value },
                      }))
                    }
                    className="mt-1 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1.5 text-[13px]"
                  />
                </label>
              ))}
            </div>
          )}

          {tab === 'split_merge' && (
            <div className="space-y-4">
              {/* Split by ranges */}
              <div className="space-y-2 rounded-xl border border-[var(--pc-divider)] p-3">
                <h3 className="flex items-center gap-1.5 text-[13px] font-semibold">
                  <Scissors size={15} className="text-[var(--pc-accent)]" />
                  Split PDF (saves new copies)
                </h3>
                <input
                  type="text"
                  aria-label="Split page ranges"
                  value={rangeSpec}
                  onChange={(e) => setRangeSpec(e.target.value)}
                  placeholder="1-2, 3-4"
                  className="w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1.5 text-[13px]"
                />
                {!rangePreview.ok && (
                  <p className="text-[11.5px] text-[var(--pc-red)]">{rangePreview.error}</p>
                )}
                <button
                  type="button"
                  disabled={splitBusy || !rangePreview.ok}
                  onClick={handleSplitRanges}
                  className="w-full rounded-full bg-[var(--pc-accent)] px-3 py-1.5 text-[12.5px] font-semibold text-white disabled:opacity-40"
                >
                  Split into {rangePreview.ok ? rangePreview.ranges.length : 0} PDFs
                </button>
              </div>

              {/* Extract pages */}
              <div className="space-y-2 rounded-xl border border-[var(--pc-divider)] p-3">
                <h3 className="text-[13px] font-semibold">Extract pages</h3>
                <div className="flex flex-wrap gap-1.5">
                  {Array.from({ length: sourcePageCount }, (_, i) => {
                    const checked = extractSelected.includes(i);
                    return (
                      <button
                        key={i}
                        type="button"
                        aria-pressed={checked}
                        onClick={() =>
                          setExtractSelected((prev) =>
                            checked ? prev.filter((x) => x !== i) : [...prev, i]
                          )
                        }
                        className={`h-8 min-w-8 rounded-lg border px-2 text-[12px] font-medium ${
                          checked
                            ? 'border-[var(--pc-accent)] bg-[var(--pc-accent)] text-white'
                            : 'border-[var(--pc-divider)]'
                        }`}
                      >
                        {i + 1}
                      </button>
                    );
                  })}
                </div>
                <button
                  type="button"
                  disabled={splitBusy || extractSelected.length === 0}
                  onClick={handleExtractPages}
                  className="w-full rounded-full border border-[var(--pc-accent)] px-3 py-1.5 text-[12.5px] font-semibold text-[var(--pc-accent)] disabled:opacity-40"
                >
                  Extract {extractSelected.length} selected
                </button>
              </div>

              {/* Merge with another PDF */}
              <div className="space-y-2 rounded-xl border border-[var(--pc-divider)] p-3">
                <h3 className="flex items-center gap-1.5 text-[13px] font-semibold">
                  <Merge size={15} className="text-[var(--pc-accent)]" />
                  Merge with library PDF
                </h3>
                {mergeCandidates.length === 0 ? (
                  <p className="text-[12px] text-[var(--pc-text-secondary)]">
                    Import another PDF into your library to merge it here.
                  </p>
                ) : (
                  <>
                    <select
                      aria-label="Choose PDF to merge"
                      value={mergeTargetId}
                      onChange={(e) => setMergeTargetId(e.target.value)}
                      className="w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1.5 text-[12.5px]"
                    >
                      <option value="">Select PDF…</option>
                      {mergeCandidates.map((c) => (
                        <option key={c.id} value={c.id}>
                          {c.name} ({c.pageCount}p)
                        </option>
                      ))}
                    </select>
                    <button
                      type="button"
                      disabled={splitBusy || !mergeTargetId}
                      onClick={handleMergeWithDoc}
                      className="w-full rounded-full bg-[var(--pc-button)] px-3 py-1.5 text-[12.5px] font-semibold text-white disabled:opacity-40"
                    >
                      Merge &amp; save copy
                    </button>
                  </>
                )}
              </div>
            </div>
          )}
        </aside>
      </div>

      {/* Transactional Save Confirmation Modal */}
      {saveDialogOpen && (
        <div className="fixed inset-0 z-[60] flex items-center justify-center bg-[var(--pc-scrim)] p-4">
          <div
            role="dialog"
            aria-modal="true"
            aria-label="Save edited PDF"
            className="w-full max-w-md rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-5 shadow-2xl"
          >
            <h3 className="flex items-center gap-2 text-[17px] font-semibold text-[var(--pc-label)]">
              <ShieldCheck size={20} className="text-[var(--pc-accent)]" />
              Save changes safely
            </h3>
            <p className="mt-1 text-[12.5px] text-[var(--pc-text-secondary)]">
              Every save re-opens and validates the output PDF before committing. The source file is never overwritten silently.
            </p>

            <div className="mt-4 space-y-2.5">
              <label className="flex cursor-pointer items-start gap-2.5 rounded-xl border border-[var(--pc-divider)] p-3">
                <input
                  type="radio"
                  name="saveMode"
                  checked={saveMode === 'save_copy'}
                  onChange={() => {
                    setSaveMode('save_copy');
                    setOverwriteConfirmed(false);
                  }}
                  className="mt-1 accent-[var(--pc-accent)]"
                />
                <div className="min-w-0 flex-1">
                  <div className="text-[13.5px] font-semibold">Save a copy (recommended)</div>
                  <p className="text-[12px] text-[var(--pc-text-secondary)]">
                    Keeps “{doc.name}” unchanged.
                  </p>
                  {saveMode === 'save_copy' && (
                    <input
                      type="text"
                      aria-label="New file name"
                      value={copyName}
                      onChange={(e) => setCopyName(e.target.value)}
                      className="mt-2 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1.5 text-[13px]"
                    />
                  )}
                </div>
              </label>

              <label className="flex cursor-pointer items-start gap-2.5 rounded-xl border border-[var(--pc-divider)] p-3">
                <input
                  type="radio"
                  name="saveMode"
                  checked={saveMode === 'overwrite_source'}
                  onChange={() => setSaveMode('overwrite_source')}
                  className="mt-1 accent-[var(--pc-red)]"
                />
                <div className="min-w-0 flex-1">
                  <div className="text-[13.5px] font-semibold text-[var(--pc-red)]">
                    Overwrite original document
                  </div>
                  <p className="text-[12px] text-[var(--pc-text-secondary)]">
                    Replaces “{doc.name}” after validation passes.
                  </p>
                  {saveMode === 'overwrite_source' && (
                    <label className="mt-2 flex items-start gap-2 text-[12px] font-medium">
                      <input
                        type="checkbox"
                        checked={overwriteConfirmed}
                        onChange={(e) => setOverwriteConfirmed(e.target.checked)}
                        className="mt-0.5 accent-[var(--pc-red)]"
                      />
                      <span>I confirm I want to overwrite the source document.</span>
                    </label>
                  )}
                </div>
              </label>
            </div>

            {saveError && (
              <div className="mt-3 rounded-lg bg-[var(--pc-red)]/10 px-3 py-2 text-[12.5px] text-[var(--pc-red)]">
                {saveError}
              </div>
            )}

            {lastValidation && lastValidation.ok && (
              <div className="mt-3 flex items-center gap-2 rounded-lg bg-emerald-500/10 px-3 py-2 text-[12.5px] text-emerald-700 dark:text-emerald-300">
                <CheckCircle2 size={16} />
                <span>
                  Validated: {lastValidation.pageCount} pages,{' '}
                  {Math.round(lastValidation.byteLength / 1024)} KB.
                </span>
              </div>
            )}

            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                disabled={saving}
                onClick={() => setSaveDialogOpen(false)}
                className="rounded-full px-4 py-2 text-[13.5px] font-medium"
              >
                Cancel
              </button>
              <button
                type="button"
                disabled={saving || (saveMode === 'overwrite_source' && !overwriteConfirmed)}
                onClick={handleTransactionalSave}
                className={`rounded-full px-5 py-2 text-[13.5px] font-semibold text-white disabled:opacity-40 ${
                  saveMode === 'overwrite_source' ? 'bg-[var(--pc-red)]' : 'bg-[var(--pc-button)]'
                }`}
              >
                {saving
                  ? 'Validating & saving…'
                  : saveMode === 'overwrite_source'
                    ? 'Overwrite & validate'
                    : 'Save copy'}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
