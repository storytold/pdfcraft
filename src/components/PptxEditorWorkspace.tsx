import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  AlignCenter,
  AlignLeft,
  AlignRight,
  ArrowDown,
  ArrowDownToLine,
  ArrowLeft,
  ArrowUp,
  ArrowUpToLine,
  Bold,
  Copy,
  Download,
  FileDown,
  History,
  Image as ImageIcon,
  Italic,
  Layers,
  List,
  Play,
  Plus,
  Presentation,
  Redo2,
  Replace,
  Save,
  Search,
  Shapes,
  SlidersHorizontal,
  StickyNote,
  Table2,
  Trash2,
  Type,
  Underline,
  Undo2,
  X,
} from 'lucide-react';
import {
  PPTX_LAYOUT_LABELS,
  PPTX_SHAPE_LABELS,
  PPTX_TRANSITION_LABELS,
  SLIDE_SIZE_16_9,
  SLIDE_SIZE_4_3,
  SLIDE_SIZE_A4_LANDSCAPE,
  addObjectToSlide,
  addSlideToPresentation,
  applyLayoutToSlide,
  computePresentationStats,
  createPptxHistory,
  createStarterPresentation,
  deleteObjectFromSlide,
  deleteSlideFromPresentation,
  duplicateObjectOnSlide,
  duplicateSlideInPresentation,
  emuToInches,
  inchesToEmu,
  makeTextParagraph,
  moveSlideInPresentation,
  nextPptxId,
  normalizeHex,
  pushPptxHistory,
  redoPptxHistory,
  reorderObjectLayer,
  replaceTextInPresentation,
  setSlideDimensions,
  undoPptxHistory,
  updateObjectOnSlide,
  type PptxLayoutKind,
  type PptxObject,
  type PptxPresentation,
  type PptxShapePreset,
  type PptxTemplateKind,
  type PptxTextAlign,
  type PptxTransitionKind,
} from '../pptx/pptxModel';
import { parsePptxBytes, serializePptxBytes } from '../pptx/pptxCodec';
import { exportPptxToPdf } from '../pptx/pptxPdfExport';
import {
  appendPptxVersionCheckpoint,
  clearPptxRecoverySnapshot,
  listPptxVersionCheckpoints,
  loadPptxRecoverySnapshot,
  savePptxRecoverySnapshot,
  type PptxRecoverySnapshot,
  type PptxVersionCheckpoint,
} from '../pptx/pptxRecovery';
import { downloadBytes } from '../lib/pdfEngine';
import { loadDocBytes } from '../lib/storage';
import type { StoredDocMeta } from '../types';
import {
  PptxPresentOverlay,
  PptxSlideCanvas,
  buildMediaDataUrlMap,
} from './PptxSlideCanvas';

// --- Create PPTX Modal ---

interface CreatePptxModalProps {
  onClose: () => void;
  onCreate: (name: string, bytes: Uint8Array, pres: PptxPresentation) => Promise<void>;
}

export function CreatePptxModal({ onClose, onCreate }: CreatePptxModalProps) {
  const [title, setTitle] = useState('Untitled Presentation');
  const [template, setTemplate] = useState<PptxTemplateKind>('pitch');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const templates: Array<{ id: PptxTemplateKind; label: string; desc: string }> = [
    { id: 'pitch', label: 'Quarterly review', desc: '4 slides with title cover, KPI cards, table, and roadmap.' },
    { id: 'proposal', label: 'Project proposal', desc: 'Dark cover, two-column scope slide, and timeline table.' },
    { id: 'minimal', label: 'Minimal deck', desc: 'Clean title slide and agenda ready for quick authoring.' },
    { id: 'blank', label: 'Blank slide', desc: 'Empty widescreen 16:9 canvas with no starter content.' },
  ];

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const safeTitle = title.trim() || 'Untitled Presentation';
    setBusy(true);
    setError(null);
    try {
      const pres = createStarterPresentation(template, safeTitle);
      const bytes = await serializePptxBytes(pres);
      const fileName = safeTitle.toLowerCase().endsWith('.pptx') ? safeTitle : `${safeTitle}.pptx`;
      await onCreate(fileName, bytes, pres);
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Could not create presentation.');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      role="dialog"
      aria-label="Create new PPTX presentation"
      className="fixed inset-0 z-[70] flex items-center justify-center bg-[var(--pc-scrim)] p-4"
    >
      <form
        onSubmit={handleSubmit}
        className="w-full max-w-lg rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-6 shadow-2xl"
      >
        <div className="flex items-start justify-between gap-3">
          <div className="flex items-center gap-3">
            <span className="flex h-10 w-10 items-center justify-center rounded-xl bg-orange-500/15 text-orange-600 dark:text-orange-400">
              <Presentation size={20} />
            </span>
            <div>
              <h2 className="text-[17px] font-semibold text-[var(--pc-label)]">New presentation</h2>
              <p className="text-[12.5px] text-[var(--pc-text-secondary)]">
                Created offline as a native .pptx file.
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close modal"
            className="flex h-8 w-8 items-center justify-center rounded-lg text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]"
          >
            <X size={18} />
          </button>
        </div>

        <label className="mt-5 block text-[12.5px] font-semibold text-[var(--pc-text-secondary)]">
          Title
          <input
            type="text"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            placeholder="Quarterly Review"
            className="mt-1.5 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3 text-[14px] font-normal text-[var(--pc-label)] outline-none focus:border-[var(--pc-accent)]"
          />
        </label>

        <fieldset className="mt-4">
          <legend className="text-[12.5px] font-semibold text-[var(--pc-text-secondary)]">
            Starter template
          </legend>
          <div className="mt-2 grid grid-cols-1 gap-2 sm:grid-cols-2">
            {templates.map((t) => (
              <button
                key={t.id}
                type="button"
                onClick={() => setTemplate(t.id)}
                className={`rounded-xl border p-3 text-left transition-colors ${
                  template === t.id
                    ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)]'
                    : 'border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] hover:bg-[var(--pc-pressed)]'
                }`}
              >
                <div className="text-[13.5px] font-semibold text-[var(--pc-label)]">{t.label}</div>
                <div className="mt-0.5 text-[12px] leading-snug text-[var(--pc-text-secondary)]">
                  {t.desc}
                </div>
              </button>
            ))}
          </div>
        </fieldset>

        {error && (
          <p className="mt-3 rounded-lg bg-red-500/10 px-3 py-2 text-[12.5px] text-red-600 dark:text-red-400">
            {error}
          </p>
        )}

        <div className="mt-6 flex items-center justify-end gap-2">
          <button
            type="button"
            onClick={onClose}
            className="h-10 rounded-full border border-[var(--pc-divider)] px-4 text-[13.5px] font-semibold text-[var(--pc-text)] hover:bg-[var(--pc-pressed)] whitespace-nowrap"
          >
            Cancel
          </button>
          <button
            type="submit"
            disabled={busy}
            className="h-10 rounded-full bg-[var(--pc-accent)] px-5 text-[13.5px] font-semibold text-white hover:opacity-95 disabled:opacity-50 whitespace-nowrap"
          >
            {busy ? 'Creating…' : 'Create PPTX'}
          </button>
        </div>
      </form>
    </div>
  );
}

// --- PPTX Editor Workspace ---

const SWATCH_COLORS = ['0F172A', '334155', '64748B', 'FFFFFF', 'F1F5F9', '2563EB', '0F766E', 'D97706', 'DC2626', 'E2E8F0'];
const BG_SWATCHES = ['FFFFFF', 'F8FAFC', 'EFF6FF', 'FEF3C7', 'ECFDF5', '0F172A', '1E293B'];

export interface PptxEditorWorkspaceProps {
  docMeta: StoredDocMeta;
  onClose: () => void;
  onSaveCopy: (name: string, bytes: Uint8Array, detail: string) => Promise<void>;
  onOverwriteSource: (doc: StoredDocMeta, bytes: Uint8Array, detail: string) => Promise<void>;
  onSaveExportedPdf: (name: string, bytes: Uint8Array) => Promise<void>;
  onShowToast: (msg: string) => void;
}

export function PptxEditorWorkspace({
  docMeta,
  onClose,
  onSaveCopy,
  onOverwriteSource,
  onSaveExportedPdf,
  onShowToast,
}: PptxEditorWorkspaceProps) {
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [history, setHistory] = useState(() => createPptxHistory(createStarterPresentation('blank', docMeta.name)));
  const [activeSlideIdx, setActiveSlideIdx] = useState(0);
  const [selectedObjId, setSelectedObjId] = useState<string | null>(null);
  const [dirty, setDirty] = useState(false);
  const [draftSavedAt, setDraftSavedAt] = useState<number | null>(null);

  const [recovery, setRecovery] = useState<PptxRecoverySnapshot | null>(null);
  const [checkpoints, setCheckpoints] = useState<PptxVersionCheckpoint[]>([]);

  const [showNotes, setShowNotes] = useState(true);
  const [showInspector, setShowInspector] = useState(() =>
    typeof window !== 'undefined' ? window.innerWidth >= 1024 : true
  );
  const [showThumbs, setShowThumbs] = useState(() =>
    typeof window !== 'undefined' ? window.innerWidth >= 768 : true
  );
  const [showWarnings, setShowWarnings] = useState(false);
  const [showHistory, setShowHistory] = useState(false);
  const [showFind, setShowFind] = useState(false);
  const [showShapeMenu, setShowShapeMenu] = useState(false);
  const [showSaveModal, setShowSaveModal] = useState(false);
  const [presenting, setPresenting] = useState(false);

  const [findQuery, setFindQuery] = useState('');
  const [replaceQuery, setReplaceQuery] = useState('');
  const [saveMode, setSaveMode] = useState<'copy' | 'overwrite'>('copy');
  const [copyName, setCopyName] = useState(() => docMeta.name.replace(/\.pptx$/i, ' Copy.pptx'));
  const [includeNotesInPdf, setIncludeNotesInPdf] = useState(false);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [zoomPct, setZoomPct] = useState<'fit' | 75 | 100 | 125>('fit');
  const [stageAvailW, setStageAvailW] = useState(720);
  const [stageAvailH, setStageAvailH] = useState(440);

  const stageWrapRef = useRef<HTMLDivElement>(null);
  const imgInputRef = useRef<HTMLInputElement>(null);
  const pres = history.present;
  const activeSlide = pres.slides[Math.min(activeSlideIdx, Math.max(0, pres.slides.length - 1))];
  const selectedObj = activeSlide?.objects.find((o) => o.id === selectedObjId) ?? null;

  const mediaUrls = useMemo(() => buildMediaDataUrlMap(pres.media), [pres.media]);
  const stats = useMemo(() => computePresentationStats(pres), [pres]);

  // Load initial PPTX bytes from local storage
  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setLoadError(null);
    (async () => {
      try {
        const bytes = await loadDocBytes(docMeta.id);
        if (!bytes) {
          throw new Error('Could not load presentation bytes from local storage.');
        }
        const parsed = await parsePptxBytes(bytes);
        if (cancelled) return;
        setHistory(createPptxHistory(parsed));
        setActiveSlideIdx(0);
        setSelectedObjId(null);
        setCheckpoints(listPptxVersionCheckpoints(docMeta.id));
        const rec = loadPptxRecoverySnapshot(docMeta.id);
        if (rec && rec.savedAt > docMeta.updatedAt) {
          setRecovery(rec);
        }
      } catch (err) {
        if (!cancelled) {
          setLoadError(err instanceof Error ? err.message : 'Unable to parse PPTX file.');
        }
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [docMeta.id, docMeta.updatedAt]);

  // Responsive stage sizing
  useEffect(() => {
    const el = stageWrapRef.current;
    if (!el) return;
    const update = () => {
      const rect = el.getBoundingClientRect();
      setStageAvailW(Math.max(240, rect.width - 40));
      setStageAvailH(Math.max(180, rect.height - 40));
    };
    update();
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(update) : null;
    ro?.observe(el);
    window.addEventListener('resize', update);
    return () => {
      ro?.disconnect();
      window.removeEventListener('resize', update);
    };
  }, [showInspector, showThumbs, showNotes, loading]);

  // Autosave recovery draft on changes
  useEffect(() => {
    if (!dirty || loading) return;
    const timer = window.setTimeout(() => {
      const ok = savePptxRecoverySnapshot(docMeta.id, docMeta.name, pres);
      if (ok) setDraftSavedAt(Date.now());
    }, 650);
    return () => window.clearTimeout(timer);
  }, [dirty, docMeta.id, docMeta.name, loading, pres]);

  const commit = useCallback((next: PptxPresentation) => {
    setHistory((h) => pushPptxHistory(h, next));
    setDirty(true);
  }, []);

  // Keyboard shortcuts (Undo/Redo/Delete/Arrow nudge)
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (presenting || showSaveModal) return;
      const target = e.target as HTMLElement | null;
      const editingInput =
        target &&
        (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.tagName === 'SELECT' || target.isContentEditable);

      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'z') {
        if (editingInput) return;
        e.preventDefault();
        if (e.shiftKey) setHistory((h) => redoPptxHistory(h));
        else setHistory((h) => undoPptxHistory(h));
        return;
      }
      if (editingInput || !selectedObjId || !activeSlide) return;
      if (e.key === 'Delete' || e.key === 'Backspace') {
        e.preventDefault();
        commit(deleteObjectFromSlide(pres, activeSlideIdx, selectedObjId));
        setSelectedObjId(null);
      } else if (['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(e.key)) {
        e.preventDefault();
        const step = inchesToEmu(e.shiftKey ? 0.25 : 0.06);
        const dx = e.key === 'ArrowLeft' ? -step : e.key === 'ArrowRight' ? step : 0;
        const dy = e.key === 'ArrowUp' ? -step : e.key === 'ArrowDown' ? step : 0;
        commit(
          updateObjectOnSlide(pres, activeSlideIdx, selectedObjId, (o) => ({
            ...o,
            xEmu: o.xEmu + dx,
            yEmu: o.yEmu + dy,
          }))
        );
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [activeSlide, activeSlideIdx, commit, pres, presenting, selectedObjId, showSaveModal]);

  const slideDisplayW = useMemo(() => {
    const ratio = pres.slideWidthEmu / pres.slideHeightEmu;
    if (zoomPct !== 'fit') return Math.round(920 * (zoomPct / 100));
    return Math.round(Math.max(240, Math.min(stageAvailW, stageAvailH * ratio, 960)));
  }, [pres.slideHeightEmu, pres.slideWidthEmu, stageAvailH, stageAvailW, zoomPct]);

  const handleAddSlide = (layout: PptxLayoutKind) => {
    const { presentation, newIndex } = addSlideToPresentation(pres, layout, activeSlideIdx);
    commit(presentation);
    setActiveSlideIdx(newIndex);
    setSelectedObjId(null);
  };

  const handleDuplicateSlide = (idx: number) => {
    const { presentation, newIndex } = duplicateSlideInPresentation(pres, idx);
    commit(presentation);
    setActiveSlideIdx(newIndex);
    setSelectedObjId(null);
    onShowToast(`Duplicated slide ${idx + 1}`);
  };

  const handleDeleteSlide = (idx: number) => {
    if (pres.slides.length <= 1) {
      onShowToast('A presentation must contain at least one slide.');
      return;
    }
    const { presentation, nextIndex } = deleteSlideFromPresentation(pres, idx);
    commit(presentation);
    setActiveSlideIdx(nextIndex);
    setSelectedObjId(null);
  };

  const handleMoveSlide = (from: number, to: number) => {
    const { presentation, activeIndex } = moveSlideInPresentation(pres, from, to);
    commit(presentation);
    setActiveSlideIdx(activeIndex);
  };

  const handleAddTextBox = () => {
    const obj: PptxObject = {
      id: nextPptxId('txt'),
      kind: 'text',
      name: 'Text Box',
      xEmu: Math.round(pres.slideWidthEmu * 0.12),
      yEmu: Math.round(pres.slideHeightEmu * 0.35),
      wEmu: Math.round(pres.slideWidthEmu * 0.42),
      hEmu: Math.round(pres.slideHeightEmu * 0.18),
      paddingPt: 8,
      valign: 't',
      paragraphs: [
        makeTextParagraph('Double-click to edit text', {
          fontSizePt: 18,
          colorHex: activeSlide && normalizeHex(activeSlide.backgroundHex) === '0F172A' ? 'FFFFFF' : '0F172A',
        }),
      ],
    };
    commit(addObjectToSlide(pres, activeSlideIdx, obj));
    setSelectedObjId(obj.id);
    setShowInspector(true);
  };

  const handleAddShape = (preset: PptxShapePreset) => {
    const isLine = preset === 'line';
    const obj: PptxObject = {
      id: nextPptxId('shape'),
      kind: 'shape',
      name: PPTX_SHAPE_LABELS[preset],
      preset,
      xEmu: Math.round(pres.slideWidthEmu * 0.3),
      yEmu: Math.round(pres.slideHeightEmu * (isLine ? 0.5 : 0.32)),
      wEmu: Math.round(pres.slideWidthEmu * (isLine ? 0.4 : 0.24)),
      hEmu: Math.round(pres.slideHeightEmu * (isLine ? 0.015 : 0.22)),
      fillHex: isLine ? undefined : '2563EB',
      strokeHex: isLine ? '475569' : undefined,
      strokeWidthPt: isLine ? 2 : 0,
      valign: 'ctr',
      paragraphs: isLine ? [] : [makeTextParagraph('', { colorHex: 'FFFFFF', fontSizePt: 14, align: 'ctr' })],
    };
    commit(addObjectToSlide(pres, activeSlideIdx, obj));
    setSelectedObjId(obj.id);
    setShowShapeMenu(false);
    setShowInspector(true);
  };

  const handleAddTable = () => {
    const obj: PptxObject = {
      id: nextPptxId('tbl'),
      kind: 'table',
      name: 'Table',
      xEmu: Math.round(pres.slideWidthEmu * 0.1),
      yEmu: Math.round(pres.slideHeightEmu * 0.3),
      wEmu: Math.round(pres.slideWidthEmu * 0.8),
      hEmu: Math.round(pres.slideHeightEmu * 0.42),
      borderHex: 'CBD5E1',
      headerRow: true,
      rows: [
        [
          { text: 'Item', bold: true, fillHex: '0F172A', colorHex: 'FFFFFF', fontSizePt: 13 },
          { text: 'Owner', bold: true, fillHex: '0F172A', colorHex: 'FFFFFF', fontSizePt: 13 },
          { text: 'Status', bold: true, fillHex: '0F172A', colorHex: 'FFFFFF', fontSizePt: 13 },
        ],
        [
          { text: 'Deliverable A', fillHex: 'FFFFFF', colorHex: '0F172A', fontSizePt: 13 },
          { text: 'Team', fillHex: 'FFFFFF', colorHex: '475569', fontSizePt: 13 },
          { text: 'Active', fillHex: 'EFF6FF', colorHex: '1D4ED8', fontSizePt: 13 },
        ],
        [
          { text: 'Deliverable B', fillHex: 'F8FAFC', colorHex: '0F172A', fontSizePt: 13 },
          { text: 'Team', fillHex: 'F8FAFC', colorHex: '475569', fontSizePt: 13 },
          { text: 'Planned', fillHex: 'F8FAFC', colorHex: '475569', fontSizePt: 13 },
        ],
      ],
    };
    commit(addObjectToSlide(pres, activeSlideIdx, obj));
    setSelectedObjId(obj.id);
    setShowInspector(true);
  };

  const handleImageFilePicked = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    if (!['image/png', 'image/jpeg', 'image/webp'].includes(file.type)) {
      onShowToast('Choose a PNG, JPEG, or WebP image.');
      return;
    }
    const bytes = new Uint8Array(await file.arrayBuffer());
    const ext = file.type === 'image/png' ? 'png' : file.type === 'image/webp' ? 'webp' : 'jpeg';
    const mediaId = nextPptxId('img');
    const partName = `ppt/media/${mediaId}.${ext}`;
    const nextMedia = new Map(pres.media);
    nextMedia.set(mediaId, { id: mediaId, partName, mimeType: file.type, ext, bytes });
    const imgObj: PptxObject = {
      id: nextPptxId('pic'),
      kind: 'image',
      name: file.name.replace(/\.[^.]+$/, '') || 'Image',
      mediaId,
      altText: file.name,
      xEmu: Math.round(pres.slideWidthEmu * 0.25),
      yEmu: Math.round(pres.slideHeightEmu * 0.22),
      wEmu: Math.round(pres.slideWidthEmu * 0.45),
      hEmu: Math.round(pres.slideHeightEmu * 0.45),
    };
    const withMedia: PptxPresentation = { ...pres, media: nextMedia };
    commit(addObjectToSlide(withMedia, activeSlideIdx, imgObj));
    setSelectedObjId(imgObj.id);
    setShowInspector(true);
    onShowToast(`Inserted ${file.name}`);
  };

  const handleUpdateTextStyle = (
    updater: (run: {
      bold?: boolean;
      italic?: boolean;
      underline?: boolean;
      colorHex?: string;
      fontSizePt?: number;
      fontFamily?: string;
    }) => void,
    paraPatch?: { align?: PptxTextAlign; bullet?: boolean }
  ) => {
    if (!selectedObjId) return;
    commit(
      updateObjectOnSlide(pres, activeSlideIdx, selectedObjId, (o) => {
        if (o.kind !== 'text' && o.kind !== 'shape') return o;
        return {
          ...o,
          paragraphs: o.paragraphs.map((p) => ({
            ...p,
            ...(paraPatch?.align !== undefined ? { align: paraPatch.align } : {}),
            ...(paraPatch?.bullet !== undefined ? { bullet: paraPatch.bullet } : {}),
            runs: p.runs.map((r) => {
              const copy = { ...r };
              updater(copy);
              return copy;
            }),
          })),
        };
      })
    );
  };

  const handleExportPdf = async (downloadOnly = false) => {
    setBusyAction('pdf');
    try {
      const res = await exportPptxToPdf(pres, { includeNotesPages: includeNotesInPdf });
      const pdfName = docMeta.name.replace(/\.pptx$/i, '') + '.pdf';
      if (downloadOnly) {
        downloadBytes(res.bytes, pdfName, 'application/pdf');
        onShowToast(`Downloaded ${pdfName}`);
      } else {
        await onSaveExportedPdf(pdfName, res.bytes);
        onShowToast(`Exported ${pdfName} (${res.pageCount} pages)`);
      }
      if (res.warnings.length > 0) {
        onShowToast(res.warnings[0]!.message);
      }
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'PDF export failed.');
    } finally {
      setBusyAction(null);
    }
  };

  const handleSavePptx = async () => {
    setBusyAction('save');
    try {
      const bytes = await serializePptxBytes(pres);
      // Re-open validation check before persisting (transactional integrity)
      const verified = await parsePptxBytes(bytes);
      const detail = `${verified.slides.length} slides saved`;
      if (saveMode === 'copy') {
        const safeName = copyName.trim().toLowerCase().endsWith('.pptx')
          ? copyName.trim()
          : `${copyName.trim() || 'Presentation Copy'}.pptx`;
        await onSaveCopy(safeName, bytes, detail);
      } else {
        await onOverwriteSource(docMeta, bytes, detail);
      }
      setCheckpoints(appendPptxVersionCheckpoint(docMeta.id, saveMode === 'copy' ? 'Saved copy' : 'Saved overwrite', pres));
      clearPptxRecoverySnapshot(docMeta.id);
      setDirty(false);
      setDraftSavedAt(null);
      setShowSaveModal(false);
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'Failed to save PPTX.');
    } finally {
      setBusyAction(null);
    }
  };

  const handleDownloadPptx = async () => {
    setBusyAction('download');
    try {
      const bytes = await serializePptxBytes(pres);
      downloadBytes(
        bytes,
        docMeta.name,
        'application/vnd.openxmlformats-officedocument.presentationml.presentation'
      );
      onShowToast(`Downloaded ${docMeta.name}`);
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'Download failed.');
    } finally {
      setBusyAction(null);
    }
  };

  const handleReplaceAll = () => {
    if (!findQuery) return;
    const { presentation, replacements } = replaceTextInPresentation(pres, findQuery, replaceQuery);
    if (replacements > 0) {
      commit(presentation);
      onShowToast(`Replaced ${replacements} occurrence(s)`);
    } else {
      onShowToast('No matching text found.');
    }
  };

  const slideAspectLabel =
    pres.slideWidthEmu === SLIDE_SIZE_4_3.widthEmu && pres.slideHeightEmu === SLIDE_SIZE_4_3.heightEmu
      ? '4:3'
      : pres.slideWidthEmu === SLIDE_SIZE_A4_LANDSCAPE.widthEmu && pres.slideHeightEmu === SLIDE_SIZE_A4_LANDSCAPE.heightEmu
        ? 'A4'
        : '16:9';

  if (loading) {
    return (
      <div className="flex h-full w-full items-center justify-center bg-[var(--pc-home)] text-[var(--pc-text-secondary)]">
        Loading presentation…
      </div>
    );
  }

  if (loadError || !activeSlide) {
    return (
      <div className="flex h-full w-full flex-col items-center justify-center gap-4 bg-[var(--pc-home)] p-6 text-center">
        <AlertTriangle size={32} className="text-amber-500" />
        <div>
          <h2 className="text-[17px] font-semibold text-[var(--pc-label)]">Unable to open presentation</h2>
          <p className="mt-1 max-w-md text-[13.5px] text-[var(--pc-text-secondary)]">
            {loadError || 'No readable slides found in this PPTX file.'}
          </p>
        </div>
        <button
          type="button"
          onClick={onClose}
          className="h-10 rounded-full bg-[var(--pc-accent)] px-5 text-[13.5px] font-semibold text-white"
        >
          Back to library
        </button>
      </div>
    );
  }

  const firstRun =
    selectedObj && (selectedObj.kind === 'text' || selectedObj.kind === 'shape')
      ? selectedObj.paragraphs[0]?.runs[0]
      : undefined;
  const firstPara =
    selectedObj && (selectedObj.kind === 'text' || selectedObj.kind === 'shape')
      ? selectedObj.paragraphs[0]
      : undefined;

  return (
    <div className="flex h-full w-full flex-col overflow-hidden bg-[var(--pc-home)] text-[var(--pc-text)]">
      <input
        ref={imgInputRef}
        type="file"
        accept="image/png,image/jpeg,image/webp"
        className="hidden"
        onChange={handleImageFilePicked}
      />

      {/* Top Header */}
      <header className="flex h-14 shrink-0 items-center justify-between gap-3 border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 sm:px-4">
        <div className="flex min-w-0 items-center gap-2.5">
          <button
            type="button"
            onClick={onClose}
            aria-label="Back to library"
            className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]"
          >
            <ArrowLeft size={18} />
          </button>
          <span className="hidden h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-orange-500/15 text-orange-600 dark:text-orange-400 sm:flex">
            <Presentation size={16} />
          </span>
          <div className="min-w-0">
            <h1 className="truncate text-[14.5px] font-semibold text-[var(--pc-label)]">
              {docMeta.name}
            </h1>
            <p className="truncate text-[11.5px] text-[var(--pc-text-secondary)] tabular-nums">
              {stats.slideCount} {stats.slideCount === 1 ? 'slide' : 'slides'} · {stats.objectCount} objects
              {dirty ? (draftSavedAt ? ' · Draft saved' : ' · Unsaved') : ''}
            </p>
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          <button
            type="button"
            onClick={() => setHistory((h) => undoPptxHistory(h))}
            disabled={history.past.length === 0}
            aria-label="Undo"
            title="Undo"
            className="flex h-8 w-8 items-center justify-center rounded-lg text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)] disabled:opacity-35"
          >
            <Undo2 size={16} />
          </button>
          <button
            type="button"
            onClick={() => setHistory((h) => redoPptxHistory(h))}
            disabled={history.future.length === 0}
            aria-label="Redo"
            title="Redo"
            className="flex h-8 w-8 items-center justify-center rounded-lg text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)] disabled:opacity-35"
          >
            <Redo2 size={16} />
          </button>
          <button
            type="button"
            onClick={() => setShowFind((v) => !v)}
            aria-label="Find and replace"
            title="Find and replace"
            className={`hidden h-8 w-8 items-center justify-center rounded-lg sm:flex ${
              showFind ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]' : 'text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]'
            }`}
          >
            <Search size={15} />
          </button>
          {pres.warnings.length > 0 && (
            <button
              type="button"
              onClick={() => setShowWarnings((v) => !v)}
              aria-label="Compatibility warnings"
              className="flex h-8 items-center gap-1 rounded-lg bg-amber-500/15 px-2.5 text-[12px] font-semibold text-amber-700 hover:bg-amber-500/25 dark:text-amber-300 whitespace-nowrap"
            >
              <AlertTriangle size={14} />
              <span>{pres.warnings.length}</span>
            </button>
          )}
          <button
            type="button"
            onClick={() => setShowHistory((v) => !v)}
            aria-label="Version history"
            title="Version history"
            className="hidden h-8 w-8 items-center justify-center rounded-lg text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)] sm:flex"
          >
            <History size={15} />
          </button>
          <button
            type="button"
            onClick={() => setPresenting(true)}
            className="flex h-8 items-center gap-1.5 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 text-[12px] font-semibold text-[var(--pc-label)] hover:bg-[var(--pc-pressed)] whitespace-nowrap"
          >
            <Play size={13} />
            <span className="hidden sm:inline">Present</span>
          </button>
          <button
            type="button"
            onClick={() => void handleExportPdf(false)}
            disabled={busyAction === 'pdf'}
            className="hidden h-8 items-center gap-1.5 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 text-[12px] font-semibold text-[var(--pc-label)] hover:bg-[var(--pc-pressed)] disabled:opacity-50 sm:flex whitespace-nowrap"
          >
            <FileDown size={13} />
            <span>PDF</span>
          </button>
          <button
            type="button"
            onClick={() => {
              setSaveMode('copy');
              setCopyName(docMeta.name.replace(/\.pptx$/i, ' Copy.pptx'));
              setShowSaveModal(true);
            }}
            className="flex h-8 items-center gap-1.5 rounded-full bg-[var(--pc-accent)] px-3.5 text-[12px] font-semibold text-white hover:opacity-95 whitespace-nowrap"
          >
            <Save size={13} />
            <span>Save</span>
          </button>
        </div>
      </header>

      {/* Recovery Banner */}
      {recovery && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-amber-500/30 bg-amber-500/10 px-4 py-2 text-[12.5px] text-amber-900 dark:text-amber-200">
          <span>
            Autosaved draft from {new Date(recovery.savedAt).toLocaleTimeString()} ({recovery.slideCount}{' '}
            {recovery.slideCount === 1 ? 'slide' : 'slides'}). Recover it?
            {recovery.mediaOmitted ? ' Large embedded images are omitted from the draft.' : ''}
          </span>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => {
                setHistory(pushPptxHistory(history, recovery.presentation));
                setActiveSlideIdx(0);
                setDirty(true);
                setRecovery(null);
                onShowToast('Recovered presentation draft');
              }}
              className="rounded-lg bg-amber-600 px-3 py-1 text-[12px] font-semibold text-white hover:bg-amber-700"
            >
              Recover
            </button>
            <button
              type="button"
              onClick={() => {
                clearPptxRecoverySnapshot(docMeta.id);
                setRecovery(null);
              }}
              className="rounded-lg border border-amber-600/40 px-3 py-1 text-[12px] font-semibold hover:bg-amber-500/10"
            >
              Discard
            </button>
          </div>
        </div>
      )}

      {/* Compatibility Warnings Drawer */}
      {showWarnings && pres.warnings.length > 0 && (
        <div className="border-b border-amber-500/25 bg-[var(--pc-surface)] px-4 py-3">
          <div className="flex items-center justify-between">
            <span className="text-[12.5px] font-semibold text-[var(--pc-label)]">
              Compatibility &amp; preservation notices
            </span>
            <button
              type="button"
              onClick={() => setShowWarnings(false)}
              aria-label="Close notices"
              className="text-[var(--pc-text-secondary)] hover:text-[var(--pc-label)]"
            >
              <X size={15} />
            </button>
          </div>
          <ul className="mt-2 space-y-1 text-[12px] text-[var(--pc-text-secondary)]">
            {pres.warnings.map((w, i) => (
              <li key={i} className="flex items-start gap-2">
                <AlertTriangle size={13} className="mt-0.5 shrink-0 text-amber-500" />
                <span>{w.message}</span>
              </li>
            ))}
          </ul>
        </div>
      )}

      {/* Find & Replace Strip */}
      {showFind && (
        <div className="flex flex-wrap items-center gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 py-2">
          <input
            type="text"
            value={findQuery}
            onChange={(e) => setFindQuery(e.target.value)}
            placeholder="Find text…"
            className="h-8 w-44 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 text-[12.5px] outline-none focus:border-[var(--pc-accent)]"
          />
          <input
            type="text"
            value={replaceQuery}
            onChange={(e) => setReplaceQuery(e.target.value)}
            placeholder="Replace with…"
            className="h-8 w-44 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 text-[12.5px] outline-none focus:border-[var(--pc-accent)]"
          />
          <button
            type="button"
            onClick={handleReplaceAll}
            className="flex h-8 items-center gap-1 rounded-lg bg-[var(--pc-accent)] px-3 text-[12px] font-semibold text-white whitespace-nowrap"
          >
            <Replace size={13} />
            <span>Replace all</span>
          </button>
          <button
            type="button"
            onClick={() => setShowFind(false)}
            aria-label="Close find bar"
            className="ml-auto text-[var(--pc-text-secondary)]"
          >
            <X size={15} />
          </button>
        </div>
      )}

      {/* Main Insert & Slide Toolbar */}
      <div className="flex h-11 shrink-0 items-center gap-1 overflow-x-auto border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3">
        <button
          type="button"
          onClick={() => handleAddSlide('titleContent')}
          className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] font-semibold text-[var(--pc-label)] hover:bg-[var(--pc-pressed)] whitespace-nowrap"
        >
          <Plus size={14} />
          <span>Slide</span>
        </button>
        <div className="mx-1 h-5 w-px shrink-0 bg-[var(--pc-divider)]" />
        <button
          type="button"
          onClick={handleAddTextBox}
          className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-pressed)] whitespace-nowrap"
        >
          <Type size={14} />
          <span>Text</span>
        </button>
        <div className="relative shrink-0">
          <button
            type="button"
            onClick={() => setShowShapeMenu((v) => !v)}
            className="flex h-8 items-center gap-1 rounded-lg px-2 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-pressed)] whitespace-nowrap"
          >
            <Shapes size={14} />
            <span>Shape</span>
          </button>
          {showShapeMenu && (
            <div className="absolute left-0 top-9 z-40 grid w-48 grid-cols-2 gap-1 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-2 shadow-xl">
              {(Object.keys(PPTX_SHAPE_LABELS) as PptxShapePreset[]).map((preset) => (
                <button
                  key={preset}
                  type="button"
                  onClick={() => handleAddShape(preset)}
                  className="rounded-lg px-2 py-1.5 text-left text-[12px] text-[var(--pc-text)] hover:bg-[var(--pc-pressed)]"
                >
                  {PPTX_SHAPE_LABELS[preset]}
                </button>
              ))}
            </div>
          )}
        </div>
        <button
          type="button"
          onClick={() => imgInputRef.current?.click()}
          className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-pressed)] whitespace-nowrap"
        >
          <ImageIcon size={14} />
          <span>Image</span>
        </button>
        <button
          type="button"
          onClick={handleAddTable}
          className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-pressed)] whitespace-nowrap"
        >
          <Table2 size={14} />
          <span>Table</span>
        </button>

        <div className="mx-1 h-5 w-px shrink-0 bg-[var(--pc-divider)]" />

        <label className="flex shrink-0 items-center gap-1 text-[11.5px] text-[var(--pc-text-secondary)]">
          <span className="hidden md:inline">Layout</span>
          <select
            aria-label="Slide layout"
            value={activeSlide.layout}
            onChange={(e) => commit(applyLayoutToSlide(pres, activeSlideIdx, e.target.value as PptxLayoutKind))}
            className="h-7 rounded-md border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-1.5 text-[11.5px] text-[var(--pc-label)]"
          >
            {(Object.keys(PPTX_LAYOUT_LABELS) as PptxLayoutKind[]).map((k) => (
              <option key={k} value={k}>
                {PPTX_LAYOUT_LABELS[k]}
              </option>
            ))}
          </select>
        </label>

        <label className="flex shrink-0 items-center gap-1 text-[11.5px] text-[var(--pc-text-secondary)]">
          <span className="hidden md:inline">Size</span>
          <select
            aria-label="Slide dimensions"
            value={slideAspectLabel}
            onChange={(e) => {
              const v = e.target.value;
              const target =
                v === '4:3' ? SLIDE_SIZE_4_3 : v === 'A4' ? SLIDE_SIZE_A4_LANDSCAPE : SLIDE_SIZE_16_9;
              commit(setSlideDimensions(pres, target.widthEmu, target.heightEmu, true));
            }}
            className="h-7 rounded-md border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-1.5 text-[11.5px] text-[var(--pc-label)]"
          >
            <option value="16:9">16:9</option>
            <option value="4:3">4:3</option>
            <option value="A4">A4</option>
          </select>
        </label>

        <div className="ml-auto flex shrink-0 items-center gap-1">
          <button
            type="button"
            onClick={() => setShowThumbs((v) => !v)}
            aria-pressed={showThumbs}
            className={`flex h-8 items-center gap-1 rounded-lg px-2 text-[12px] font-medium whitespace-nowrap ${
              showThumbs ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]' : 'text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]'
            }`}
          >
            <Layers size={14} />
            <span className="hidden sm:inline">Slides</span>
          </button>
          <button
            type="button"
            onClick={() => setShowNotes((v) => !v)}
            aria-pressed={showNotes}
            className={`flex h-8 items-center gap-1 rounded-lg px-2 text-[12px] font-medium whitespace-nowrap ${
              showNotes ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]' : 'text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]'
            }`}
          >
            <StickyNote size={14} />
            <span className="hidden sm:inline">Notes</span>
          </button>
          <button
            type="button"
            onClick={() => setShowInspector((v) => !v)}
            aria-pressed={showInspector}
            className={`flex h-8 items-center gap-1 rounded-lg px-2 text-[12px] font-medium whitespace-nowrap ${
              showInspector ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]' : 'text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]'
            }`}
          >
            <SlidersHorizontal size={14} />
            <span className="hidden sm:inline">Format</span>
          </button>
        </div>
      </div>

      {/* Workspace Body */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {/* Left Slide Filmstrip */}
        {showThumbs && (
          <aside
            aria-label="Slides"
            className="flex w-36 shrink-0 flex-col border-r border-[var(--pc-divider)] bg-[var(--pc-surface)] sm:w-48"
          >
            <div className="flex-1 space-y-2.5 overflow-y-auto p-2.5">
              {pres.slides.map((slide, idx) => {
                const isActive = idx === activeSlideIdx;
                return (
                  <div key={slide.id} className="group">
                    <div className="flex items-start gap-1.5">
                      <span className="mt-1 w-4 shrink-0 text-right text-[11px] font-medium text-[var(--pc-text-secondary)] tabular-nums">
                        {idx + 1}
                      </span>
                      <button
                        type="button"
                        onClick={() => {
                          setActiveSlideIdx(idx);
                          setSelectedObjId(null);
                        }}
                        aria-label={`Select slide ${idx + 1}`}
                        className={`overflow-hidden rounded-lg border-2 transition-colors ${
                          isActive
                            ? 'border-[var(--pc-accent)] shadow-sm'
                            : 'border-[var(--pc-divider)] hover:border-[var(--pc-accent)]/50'
                        }`}
                      >
                        <PptxSlideCanvas
                          slide={slide}
                          slideWidthEmu={pres.slideWidthEmu}
                          slideHeightEmu={pres.slideHeightEmu}
                          mediaUrls={mediaUrls}
                          displayWidthPx={148}
                          interactive={false}
                        />
                      </button>
                    </div>
                    {isActive && (
                      <div className="mt-1 flex items-center justify-end gap-0.5 pr-0.5">
                        <button
                          type="button"
                          onClick={() => handleMoveSlide(idx, idx - 1)}
                          disabled={idx === 0}
                          aria-label={`Move slide ${idx + 1} up`}
                          className="flex h-6 w-6 items-center justify-center rounded text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)] disabled:opacity-30"
                        >
                          <ArrowUp size={12} />
                        </button>
                        <button
                          type="button"
                          onClick={() => handleMoveSlide(idx, idx + 1)}
                          disabled={idx === pres.slides.length - 1}
                          aria-label={`Move slide ${idx + 1} down`}
                          className="flex h-6 w-6 items-center justify-center rounded text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)] disabled:opacity-30"
                        >
                          <ArrowDown size={12} />
                        </button>
                        <button
                          type="button"
                          onClick={() => handleDuplicateSlide(idx)}
                          aria-label={`Duplicate slide ${idx + 1}`}
                          className="flex h-6 w-6 items-center justify-center rounded text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]"
                        >
                          <Copy size={12} />
                        </button>
                        <button
                          type="button"
                          onClick={() => handleDeleteSlide(idx)}
                          disabled={pres.slides.length <= 1}
                          aria-label={`Delete slide ${idx + 1}`}
                          className="flex h-6 w-6 items-center justify-center rounded text-red-500 hover:bg-red-500/10 disabled:opacity-30"
                        >
                          <Trash2 size={12} />
                        </button>
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
            <div className="border-t border-[var(--pc-divider)] p-2">
              <button
                type="button"
                onClick={() => handleAddSlide('titleContent')}
                className="flex h-8 w-full items-center justify-center gap-1 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[12px] font-semibold text-[var(--pc-label)] hover:bg-[var(--pc-pressed)]"
              >
                <Plus size={13} />
                <span>Add slide</span>
              </button>
            </div>
          </aside>
        )}

        {/* Center Slide Stage + Speaker Notes */}
        <main className="flex min-w-0 flex-1 flex-col overflow-hidden bg-[var(--pc-home)]">
          <div
            ref={stageWrapRef}
            className="flex min-h-0 flex-1 items-center justify-center overflow-auto p-5"
          >
            <PptxSlideCanvas
              slide={activeSlide}
              slideWidthEmu={pres.slideWidthEmu}
              slideHeightEmu={pres.slideHeightEmu}
              mediaUrls={mediaUrls}
              displayWidthPx={slideDisplayW}
              interactive
              selectedObjectId={selectedObjId}
              onSelectObject={setSelectedObjId}
              onUpdateObject={(objId, updater) => {
                commit(updateObjectOnSlide(pres, activeSlideIdx, objId, updater));
              }}
              onUpdateTableCell={(objId, r, c, text) => {
                commit(
                  updateObjectOnSlide(pres, activeSlideIdx, objId, (o) => {
                    if (o.kind !== 'table') return o;
                    return {
                      ...o,
                      rows: o.rows.map((row, ri) =>
                        ri === r ? row.map((cell, ci) => (ci === c ? { ...cell, text } : cell)) : row
                      ),
                    };
                  })
                );
              }}
              className="rounded-sm shadow-lg ring-1 ring-black/10"
            />
          </div>

          {showNotes && (
            <div className="shrink-0 border-t border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 py-2">
              <div className="mb-1 flex items-center justify-between text-[11.5px] font-medium text-[var(--pc-text-secondary)]">
                <span>Speaker notes · Slide {activeSlideIdx + 1}</span>
                <span>Double-click text on slide to edit</span>
              </div>
              <textarea
                aria-label="Speaker notes"
                rows={2}
                value={activeSlide.notes}
                onChange={(e) => {
                  const nextSlides = pres.slides.map((s, idx) =>
                    idx === activeSlideIdx ? { ...s, notes: e.target.value } : s
                  );
                  commit({ ...pres, slides: nextSlides });
                }}
                placeholder="Add speaker notes for this slide…"
                className="w-full resize-none rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1.5 text-[12.5px] text-[var(--pc-label)] outline-none focus:border-[var(--pc-accent)]"
              />
            </div>
          )}

          {/* Quiet Footer */}
          <footer className="flex h-8 shrink-0 items-center justify-between border-t border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 text-[11.5px] text-[var(--pc-text-secondary)] tabular-nums">
            <span>
              Slide {activeSlideIdx + 1} of {pres.slides.length} · {slideAspectLabel} · {pres.masterCount} master / {pres.layoutCount} layouts
            </span>
            <select
              aria-label="Canvas zoom"
              value={String(zoomPct)}
              onChange={(e) => {
                const v = e.target.value;
                setZoomPct(v === 'fit' ? 'fit' : (Number(v) as 75 | 100 | 125));
              }}
              className="rounded border border-[var(--pc-divider)] bg-transparent px-1.5 py-0.5 text-[11.5px]"
            >
              <option value="fit">Fit</option>
              <option value="75">75%</option>
              <option value="100">100%</option>
              <option value="125">125%</option>
            </select>
          </footer>
        </main>

        {/* Right Format & Slide Inspector */}
        {showInspector && (
          <aside
            aria-label="Format inspector"
            className="hidden w-64 shrink-0 overflow-y-auto border-l border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3.5 lg:block"
          >
            {!selectedObj ? (
              <div className="space-y-4">
                <h2 className="text-[13px] font-semibold text-[var(--pc-label)]">Slide settings</h2>

                <div>
                  <div className="mb-1.5 text-[11.5px] font-medium text-[var(--pc-text-secondary)]">
                    Background color
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {BG_SWATCHES.map((hex) => (
                      <button
                        key={hex}
                        type="button"
                        aria-label={`Background #${hex}`}
                        onClick={() => {
                          const nextSlides = pres.slides.map((s, idx) =>
                            idx === activeSlideIdx ? { ...s, backgroundHex: hex, backgroundRawXml: undefined } : s
                          );
                          commit({ ...pres, slides: nextSlides });
                        }}
                        style={{ backgroundColor: `#${hex}` }}
                        className={`h-6 w-6 rounded-md border ${
                          normalizeHex(activeSlide.backgroundHex) === hex
                            ? 'border-[var(--pc-accent)] ring-2 ring-[var(--pc-accent)]/40'
                            : 'border-[var(--pc-divider)]'
                        }`}
                      />
                    ))}
                  </div>
                </div>

                <div>
                  <label className="block text-[11.5px] font-medium text-[var(--pc-text-secondary)]">
                    Transition
                    <select
                      aria-label="Slide transition"
                      value={activeSlide.transition.kind}
                      onChange={(e) => {
                        const kind = e.target.value as PptxTransitionKind;
                        const nextSlides = pres.slides.map((s, idx) =>
                          idx === activeSlideIdx
                            ? { ...s, transition: { kind, durationMs: s.transition.durationMs || 350 } }
                            : s
                        );
                        commit({ ...pres, slides: nextSlides });
                      }}
                      className="mt-1 h-8 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2 text-[12.5px] text-[var(--pc-label)]"
                    >
                      {(Object.keys(PPTX_TRANSITION_LABELS) as PptxTransitionKind[]).map((k) => (
                        <option key={k} value={k}>
                          {PPTX_TRANSITION_LABELS[k]}
                        </option>
                      ))}
                    </select>
                  </label>
                </div>

                {activeSlide.animations && (
                  <div className="rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-2.5 text-[11.5px] text-[var(--pc-text-secondary)]">
                    <div className="font-semibold text-[var(--pc-label)]">Animations preserved</div>
                    <p className="mt-0.5">
                      {activeSlide.animations.effectCount} effect(s) stored verbatim in slide XML.
                    </p>
                  </div>
                )}

                <div className="border-t border-[var(--pc-divider)] pt-3 text-[11.5px] text-[var(--pc-text-secondary)]">
                  Click any text box, shape, image, or table on the slide to edit position, size, layers, and style.
                </div>
              </div>
            ) : (
              <div className="space-y-4">
                <div className="flex items-center justify-between">
                  <h2 className="truncate text-[13px] font-semibold text-[var(--pc-label)]">
                    {selectedObj.name}
                  </h2>
                  <div className="flex items-center gap-0.5">
                    <button
                      type="button"
                      onClick={() => {
                        const res = duplicateObjectOnSlide(pres, activeSlideIdx, selectedObj.id);
                        commit(res.presentation);
                        if (res.newObjectId) setSelectedObjId(res.newObjectId);
                      }}
                      aria-label="Duplicate object"
                      className="flex h-7 w-7 items-center justify-center rounded text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]"
                    >
                      <Copy size={13} />
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        commit(deleteObjectFromSlide(pres, activeSlideIdx, selectedObj.id));
                        setSelectedObjId(null);
                      }}
                      aria-label="Delete object"
                      className="flex h-7 w-7 items-center justify-center rounded text-red-500 hover:bg-red-500/10"
                    >
                      <Trash2 size={13} />
                    </button>
                  </div>
                </div>

                {/* Position & Size */}
                <div className="space-y-1.5">
                  <div className="text-[11.5px] font-medium text-[var(--pc-text-secondary)]">
                    Position &amp; size (in)
                  </div>
                  <div className="grid grid-cols-2 gap-1.5">
                    {(
                      [
                        ['X', 'xEmu'],
                        ['Y', 'yEmu'],
                        ['W', 'wEmu'],
                        ['H', 'hEmu'],
                      ] as const
                    ).map(([label, key]) => (
                      <label key={key} className="flex items-center gap-1 rounded-md border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2 py-1 text-[11.5px]">
                        <span className="w-3 font-medium text-[var(--pc-text-secondary)]">{label}</span>
                        <input
                          type="number"
                          step={0.1}
                          aria-label={`Object ${label}`}
                          value={emuToInches(selectedObj[key])}
                          onChange={(e) => {
                            const val = Number(e.target.value);
                            if (!Number.isFinite(val)) return;
                            commit(
                              updateObjectOnSlide(pres, activeSlideIdx, selectedObj.id, (o) => ({
                                ...o,
                                [key]: key === 'wEmu' || key === 'hEmu' ? Math.max(inchesToEmu(0.1), inchesToEmu(val)) : inchesToEmu(val),
                              }))
                            );
                          }}
                          className="w-full bg-transparent text-right text-[12px] text-[var(--pc-label)] tabular-nums outline-none"
                        />
                      </label>
                    ))}
                  </div>
                </div>

                {/* Layer Ordering */}
                <div className="space-y-1.5">
                  <div className="text-[11.5px] font-medium text-[var(--pc-text-secondary)]">
                    Layer order
                  </div>
                  <div className="grid grid-cols-4 gap-1">
                    {(
                      [
                        ['front', 'Bring to front', ArrowUpToLine],
                        ['forward', 'Bring forward', ArrowUp],
                        ['backward', 'Send backward', ArrowDown],
                        ['back', 'Send to back', ArrowDownToLine],
                      ] as const
                    ).map(([action, label, Icon]) => (
                      <button
                        key={action}
                        type="button"
                        aria-label={label}
                        title={label}
                        onClick={() => commit(reorderObjectLayer(pres, activeSlideIdx, selectedObj.id, action))}
                        className="flex h-8 items-center justify-center rounded-md border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[var(--pc-text)] hover:bg-[var(--pc-pressed)]"
                      >
                        <Icon size={14} />
                      </button>
                    ))}
                  </div>
                </div>

                {/* Text Controls */}
                {(selectedObj.kind === 'text' || selectedObj.kind === 'shape') && (
                  <div className="space-y-2.5 border-t border-[var(--pc-divider)] pt-3">
                    <div className="text-[11.5px] font-medium text-[var(--pc-text-secondary)]">Text</div>
                    <div className="flex items-center gap-1">
                      <button
                        type="button"
                        aria-label="Bold"
                        onClick={() => handleUpdateTextStyle((r) => { r.bold = !firstRun?.bold; })}
                        className={`flex h-8 w-8 items-center justify-center rounded-md border ${
                          firstRun?.bold ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]' : 'border-[var(--pc-divider)]'
                        }`}
                      >
                        <Bold size={14} />
                      </button>
                      <button
                        type="button"
                        aria-label="Italic"
                        onClick={() => handleUpdateTextStyle((r) => { r.italic = !firstRun?.italic; })}
                        className={`flex h-8 w-8 items-center justify-center rounded-md border ${
                          firstRun?.italic ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]' : 'border-[var(--pc-divider)]'
                        }`}
                      >
                        <Italic size={14} />
                      </button>
                      <button
                        type="button"
                        aria-label="Underline"
                        onClick={() => handleUpdateTextStyle((r) => { r.underline = !firstRun?.underline; })}
                        className={`flex h-8 w-8 items-center justify-center rounded-md border ${
                          firstRun?.underline ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]' : 'border-[var(--pc-divider)]'
                        }`}
                      >
                        <Underline size={14} />
                      </button>
                      <button
                        type="button"
                        aria-label="Toggle bullets"
                        onClick={() => handleUpdateTextStyle(() => {}, { bullet: !firstPara?.bullet })}
                        className={`flex h-8 w-8 items-center justify-center rounded-md border ${
                          firstPara?.bullet ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]' : 'border-[var(--pc-divider)]'
                        }`}
                      >
                        <List size={14} />
                      </button>
                    </div>
                    <div className="flex items-center gap-1.5">
                      <input
                        type="number"
                        min={8}
                        max={96}
                        aria-label="Font size pt"
                        value={Math.round(firstRun?.fontSizePt ?? 16)}
                        onChange={(e) => {
                          const sz = Number(e.target.value);
                          if (sz >= 8 && sz <= 96) handleUpdateTextStyle((r) => { r.fontSizePt = sz; });
                        }}
                        className="h-8 w-16 rounded-md border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2 text-[12px] tabular-nums"
                      />
                      <div className="flex flex-1 gap-1">
                        {(
                          [
                            ['l', 'Align left', AlignLeft],
                            ['ctr', 'Align center', AlignCenter],
                            ['r', 'Align right', AlignRight],
                          ] as const
                        ).map(([al, lbl, Icon]) => (
                          <button
                            key={al}
                            type="button"
                            aria-label={lbl}
                            onClick={() => handleUpdateTextStyle(() => {}, { align: al })}
                            className={`flex h-8 flex-1 items-center justify-center rounded-md border ${
                              (firstPara?.align ?? 'l') === al ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]' : 'border-[var(--pc-divider)]'
                            }`}
                          >
                            <Icon size={13} />
                          </button>
                        ))}
                      </div>
                    </div>
                    <div>
                      <div className="mb-1 text-[11px] text-[var(--pc-text-secondary)]">Text color</div>
                      <div className="flex flex-wrap gap-1">
                        {SWATCH_COLORS.map((hex) => (
                          <button
                            key={hex}
                            type="button"
                            aria-label={`Text color #${hex}`}
                            onClick={() => handleUpdateTextStyle((r) => { r.colorHex = hex; })}
                            style={{ backgroundColor: `#${hex}` }}
                            className="h-5 w-5 rounded border border-[var(--pc-divider)]"
                          />
                        ))}
                      </div>
                    </div>
                    <div>
                      <div className="mb-1 text-[11px] text-[var(--pc-text-secondary)]">Fill color</div>
                      <div className="flex flex-wrap gap-1">
                        <button
                          type="button"
                          onClick={() =>
                            commit(
                              updateObjectOnSlide(pres, activeSlideIdx, selectedObj.id, (o) =>
                                o.kind === 'text' || o.kind === 'shape' ? { ...o, fillHex: undefined } : o
                              )
                            )
                          }
                          className="h-5 rounded border border-[var(--pc-divider)] px-1.5 text-[10px]"
                        >
                          None
                        </button>
                        {SWATCH_COLORS.map((hex) => (
                          <button
                            key={hex}
                            type="button"
                            aria-label={`Fill color #${hex}`}
                            onClick={() =>
                              commit(
                                updateObjectOnSlide(pres, activeSlideIdx, selectedObj.id, (o) =>
                                  o.kind === 'text' || o.kind === 'shape' ? { ...o, fillHex: hex } : o
                                )
                              )
                            }
                            style={{ backgroundColor: `#${hex}` }}
                            className="h-5 w-5 rounded border border-[var(--pc-divider)]"
                          />
                        ))}
                      </div>
                    </div>
                  </div>
                )}

                {/* Table Row/Column Controls */}
                {selectedObj.kind === 'table' && (
                  <div className="space-y-2 border-t border-[var(--pc-divider)] pt-3">
                    <div className="text-[11.5px] font-medium text-[var(--pc-text-secondary)]">Table</div>
                    <div className="grid grid-cols-2 gap-1.5">
                      <button
                        type="button"
                        onClick={() =>
                          commit(
                            updateObjectOnSlide(pres, activeSlideIdx, selectedObj.id, (o) => {
                              if (o.kind !== 'table') return o;
                              const cols = o.rows[0]?.length ?? 3;
                              return {
                                ...o,
                                rows: [...o.rows, Array.from({ length: cols }, () => ({ text: '', fontSizePt: 13, colorHex: '0F172A' }))],
                              };
                            })
                          )
                        }
                        className="h-8 rounded-md border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[12px] font-medium hover:bg-[var(--pc-pressed)]"
                      >
                        + Row
                      </button>
                      <button
                        type="button"
                        onClick={() =>
                          commit(
                            updateObjectOnSlide(pres, activeSlideIdx, selectedObj.id, (o) => {
                              if (o.kind !== 'table' || o.rows.length <= 1) return o;
                              return { ...o, rows: o.rows.slice(0, -1) };
                            })
                          )
                        }
                        className="h-8 rounded-md border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[12px] font-medium hover:bg-[var(--pc-pressed)]"
                      >
                        − Row
                      </button>
                      <button
                        type="button"
                        onClick={() =>
                          commit(
                            updateObjectOnSlide(pres, activeSlideIdx, selectedObj.id, (o) => {
                              if (o.kind !== 'table') return o;
                              return {
                                ...o,
                                rows: o.rows.map((r, ri) => [
                                  ...r,
                                  {
                                    text: ri === 0 ? 'Col' : '',
                                    fontSizePt: 13,
                                    bold: ri === 0,
                                    fillHex: ri === 0 && o.headerRow ? '0F172A' : undefined,
                                    colorHex: ri === 0 && o.headerRow ? 'FFFFFF' : '0F172A',
                                  },
                                ]),
                              };
                            })
                          )
                        }
                        className="h-8 rounded-md border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[12px] font-medium hover:bg-[var(--pc-pressed)]"
                      >
                        + Column
                      </button>
                      <button
                        type="button"
                        onClick={() =>
                          commit(
                            updateObjectOnSlide(pres, activeSlideIdx, selectedObj.id, (o) => {
                              if (o.kind !== 'table' || (o.rows[0]?.length ?? 0) <= 1) return o;
                              return { ...o, rows: o.rows.map((r) => r.slice(0, -1)) };
                            })
                          )
                        }
                        className="h-8 rounded-md border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[12px] font-medium hover:bg-[var(--pc-pressed)]"
                      >
                        − Column
                      </button>
                    </div>
                  </div>
                )}
              </div>
            )}
          </aside>
        )}
      </div>

      {/* Version History Modal */}
      {showHistory && (
        <div role="dialog" aria-label="Version history" className="fixed inset-0 z-[70] flex items-center justify-center bg-[var(--pc-scrim)] p-4">
          <div className="w-full max-w-md rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-5 shadow-2xl">
            <div className="flex items-center justify-between">
              <h2 className="text-[16px] font-semibold text-[var(--pc-label)]">Version checkpoints</h2>
              <button type="button" onClick={() => setShowHistory(false)} aria-label="Close history">
                <X size={18} />
              </button>
            </div>
            <div className="mt-3 max-h-64 space-y-2 overflow-y-auto">
              {checkpoints.length === 0 ? (
                <p className="py-6 text-center text-[13px] text-[var(--pc-text-secondary)]">
                  Save the presentation to record local checkpoints.
                </p>
              ) : (
                checkpoints.map((cp) => (
                  <div
                    key={cp.id}
                    className="flex items-center justify-between rounded-xl border border-[var(--pc-divider)] p-3"
                  >
                    <div>
                      <div className="text-[13px] font-semibold text-[var(--pc-label)]">{cp.label}</div>
                      <div className="text-[11.5px] text-[var(--pc-text-secondary)]">
                        {new Date(cp.savedAt).toLocaleString()} · {cp.slideCount} slides
                      </div>
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        commit(cp.presentation);
                        setShowHistory(false);
                        onShowToast(`Restored checkpoint: ${cp.label}`);
                      }}
                      className="rounded-lg border border-[var(--pc-divider)] px-3 py-1 text-[12px] font-semibold hover:bg-[var(--pc-pressed)]"
                    >
                      Restore
                    </button>
                  </div>
                ))
              )}
            </div>
          </div>
        </div>
      )}

      {/* Save / Export Modal */}
      {showSaveModal && (
        <div role="dialog" aria-label="Save presentation" className="fixed inset-0 z-[70] flex items-center justify-center bg-[var(--pc-scrim)] p-4">
          <div className="w-full max-w-md rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-5 shadow-2xl">
            <div className="flex items-center justify-between">
              <h2 className="text-[16px] font-semibold text-[var(--pc-label)]">Save &amp; export</h2>
              <button type="button" onClick={() => setShowSaveModal(false)} aria-label="Close save dialog">
                <X size={18} />
              </button>
            </div>

            <div className="mt-4 space-y-2">
              <label className={`flex cursor-pointer items-start gap-2.5 rounded-xl border p-3 ${saveMode === 'copy' ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)]' : 'border-[var(--pc-divider)]'}`}>
                <input
                  type="radio"
                  name="saveMode"
                  checked={saveMode === 'copy'}
                  onChange={() => setSaveMode('copy')}
                  className="mt-1"
                />
                <div className="flex-1">
                  <div className="text-[13px] font-semibold text-[var(--pc-label)]">
                    Save a copy (recommended)
                  </div>
                  <div className="text-[11.5px] text-[var(--pc-text-secondary)]">
                    Keeps your original .pptx file untouched.
                  </div>
                  {saveMode === 'copy' && (
                    <input
                      type="text"
                      value={copyName}
                      onChange={(e) => setCopyName(e.target.value)}
                      className="mt-2 h-8 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 text-[12.5px]"
                    />
                  )}
                </div>
              </label>

              <label className={`flex cursor-pointer items-start gap-2.5 rounded-xl border p-3 ${saveMode === 'overwrite' ? 'border-amber-500 bg-amber-500/10' : 'border-[var(--pc-divider)]'}`}>
                <input
                  type="radio"
                  name="saveMode"
                  checked={saveMode === 'overwrite'}
                  onChange={() => setSaveMode('overwrite')}
                  className="mt-1"
                />
                <div>
                  <div className="text-[13px] font-semibold text-[var(--pc-label)]">
                    Overwrite original
                  </div>
                  <div className="text-[11.5px] text-[var(--pc-text-secondary)]">
                    Replaces “{docMeta.name}” after validating the saved archive.
                  </div>
                </div>
              </label>
            </div>

            <label className="mt-3 flex items-center gap-2 text-[12.5px] text-[var(--pc-text-secondary)]">
              <input
                type="checkbox"
                checked={includeNotesInPdf}
                onChange={(e) => setIncludeNotesInPdf(e.target.checked)}
              />
              <span>Include speaker notes pages in PDF export</span>
            </label>

            <div className="mt-4 grid grid-cols-2 gap-2">
              <button
                type="button"
                onClick={() => void handleDownloadPptx()}
                disabled={busyAction !== null}
                className="flex h-9 items-center justify-center gap-1.5 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[12.5px] font-semibold hover:bg-[var(--pc-pressed)]"
              >
                <Download size={14} />
                <span>Download .pptx</span>
              </button>
              <button
                type="button"
                onClick={() => void handleExportPdf(false)}
                disabled={busyAction !== null}
                className="flex h-9 items-center justify-center gap-1.5 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[12.5px] font-semibold hover:bg-[var(--pc-pressed)]"
              >
                <FileDown size={14} />
                <span>Export PDF</span>
              </button>
            </div>

            <div className="mt-4 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setShowSaveModal(false)}
                className="h-9 rounded-full border border-[var(--pc-divider)] px-4 text-[13px] font-semibold"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => void handleSavePptx()}
                disabled={busyAction !== null}
                className="h-9 rounded-full bg-[var(--pc-accent)] px-5 text-[13px] font-semibold text-white disabled:opacity-50"
              >
                {busyAction === 'save' ? 'Saving…' : saveMode === 'overwrite' ? 'Confirm overwrite' : 'Save copy'}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Full-Screen Presentation Mode */}
      {presenting && (
        <PptxPresentOverlay
          presentation={pres}
          initialIndex={activeSlideIdx}
          mediaUrls={mediaUrls}
          onExit={() => setPresenting(false)}
        />
      )}
    </div>
  );
}
