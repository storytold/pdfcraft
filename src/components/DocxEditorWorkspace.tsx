import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  AlignCenter,
  AlignJustify,
  AlignLeft,
  AlignRight,
  ArrowDown,
  ArrowLeft,
  ArrowUp,
  Bold,
  ChevronDown,
  ChevronUp,
  Download,
  FileDown,
  FilePlus2,
  FileText,
  Highlighter,
  History,
  ImagePlus,
  Indent,
  Italic,
  List,
  ListOrdered,
  Outdent,
  Plus,
  Printer,
  Redo2,
  Replace,
  Save,
  Search,
  SeparatorHorizontal,
  Settings2,
  ShieldAlert,
  Strikethrough,
  Table2,
  Trash2,
  Underline,
  Undo2,
  X,
} from 'lucide-react';
import {
  DOCX_FONT_FAMILIES,
  DOCX_FONT_SIZES,
  DOCX_MARGIN_PRESETS,
  DOCX_PAGE_PRESETS,
  DOCX_STYLE_LABELS,
  type DocxAlignment,
  type DocxBlock,
  type DocxDocument,
  type DocxFontFamily,
  type DocxImageBlock,
  type DocxParagraph,
  type DocxParagraphStyle,
  type DocxRecoverySnapshot,
  type DocxVersionCheckpoint,
  addTableColumn,
  addTableRow,
  appendDocxVersionCheckpoint,
  applyParagraphFormatting,
  applyRunFormattingToParagraph,
  clearDocxRecoverySnapshot,
  cloneDocxDocument,
  computeDocxStats,
  countDocxMatches,
  createDocxHistory,
  createStarterDocx,
  deleteBlock,
  deleteTableColumn,
  deleteTableRow,
  extractParagraphText,
  findAndReplaceDocx,
  getStyleDefaults,
  insertBlockAfter,
  listDocxVersionCheckpoints,
  loadDocxRecoverySnapshot,
  makeParagraph,
  makeTable,
  moveBlock,
  nextDocxId,
  pushDocxHistory,
  redoDocxHistory,
  saveDocxRecoverySnapshot,
  undoDocxHistory,
  updateParagraphPlainText,
  updateTableCellText,
} from '../docx/docxModel';
import { exportDocxToPdf, parseDocxBytes, serializeDocxBytes } from '../docx/docxCodec';
import { bytesToBase64 } from '../docx/opcZip';
import { downloadBytes } from '../lib/pdfEngine';
import { loadDocBytes } from '../lib/storage';
import type { StoredDocMeta } from '../types';

interface CreateDocxModalProps {
  onClose: () => void;
  onCreate: (name: string, bytes: Uint8Array, doc: DocxDocument) => Promise<void>;
}

export function CreateDocxModal({ onClose, onCreate }: CreateDocxModalProps) {
  const [title, setTitle] = useState('Untitled Document');
  const [template, setTemplate] = useState<'blank' | 'letter' | 'report' | 'notes'>('report');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const templates: Array<{ id: 'blank' | 'letter' | 'report' | 'notes'; label: string; desc: string }> = [
    { id: 'blank', label: 'Blank document', desc: 'Clean page with editable margins and header/footer.' },
    { id: 'report', label: 'Project report', desc: 'Title, headings, bullet list, and summary table.' },
    { id: 'letter', label: 'Formal letter', desc: 'Header block, date, salutation, and signature lines.' },
    { id: 'notes', label: 'Meeting notes', desc: 'Numbered agenda and action-item tracking table.' },
  ];

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const cleanTitle = title.trim() || 'Untitled Document';
      const safeName = cleanTitle.toLowerCase().endsWith('.docx') ? cleanTitle : `${cleanTitle}.docx`;
      const doc = createStarterDocx(template, cleanTitle.replace(/\.docx$/i, ''));
      const bytes = await serializeDocxBytes(doc);
      await onCreate(safeName, bytes, doc);
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to create DOCX document.');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-4"
      role="dialog"
      aria-modal="true"
      aria-label="Create DOCX document"
    >
      <form
        onSubmit={handleSubmit}
        className="w-full max-w-lg rounded-3xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-6 shadow-2xl"
      >
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-2.5">
            <FilePlus2 size={20} className="text-[var(--pc-accent)]" />
            <h2 className="text-[18px] font-semibold text-[var(--pc-label)]">New Word Document (.docx)</h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close"
            className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <X size={18} />
          </button>
        </div>

        <label className="mt-5 block text-[13px] font-medium text-[var(--pc-text-secondary)]">
          Document title
          <input
            type="text"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            placeholder="Quarterly Summary"
            className="mt-1.5 h-11 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3.5 text-[14px] text-[var(--pc-text)]"
          />
        </label>

        <div className="mt-4">
          <p className="mb-2 text-[13px] font-medium text-[var(--pc-text-secondary)]">Template</p>
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            {templates.map((t) => (
              <button
                key={t.id}
                type="button"
                onClick={() => setTemplate(t.id)}
                className={`rounded-2xl border p-3.5 text-left transition-colors ${
                  template === t.id
                    ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)]'
                    : 'border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] hover:bg-[var(--pc-pressed)]'
                }`}
              >
                <div className="text-[14px] font-semibold text-[var(--pc-label)]">{t.label}</div>
                <div className="mt-0.5 text-[12px] text-[var(--pc-text-secondary)]">{t.desc}</div>
              </button>
            ))}
          </div>
        </div>

        {error && (
          <p className="mt-3 rounded-xl bg-[var(--pc-red-soft)] px-3 py-2 text-[12.5px] text-[var(--pc-red)]">
            {error}
          </p>
        )}

        <div className="mt-6 flex items-center justify-end gap-2">
          <button
            type="button"
            onClick={onClose}
            className="h-10 rounded-full border border-[var(--pc-divider)] px-4 text-[13.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
          >
            Cancel
          </button>
          <button
            type="submit"
            disabled={busy}
            className="h-10 rounded-full bg-[var(--pc-button)] px-5 text-[13.5px] font-semibold text-white hover:opacity-95 disabled:opacity-60"
          >
            {busy ? 'Creating…' : 'Create DOCX'}
          </button>
        </div>
      </form>
    </div>
  );
}

interface DocxEditorWorkspaceProps {
  docMeta: StoredDocMeta;
  onClose: () => void;
  onSaveCopy: (name: string, bytes: Uint8Array, detail: string) => Promise<void>;
  onOverwriteSource: (doc: StoredDocMeta, bytes: Uint8Array, detail: string) => Promise<void>;
  onSaveExportedPdf: (name: string, bytes: Uint8Array) => Promise<void>;
  onShowToast: (msg: string) => void;
}

const TEXT_COLOR_SWATCHES = ['181A1F', '0F2F63', '1D4ED8', '0F766E', 'B45309', 'B91C1C', '6B21A8'];
const HIGHLIGHT_SWATCHES: Array<{ label: string; hex: string | undefined }> = [
  { label: 'None', hex: undefined },
  { label: 'Yellow', hex: 'FFF3A3' },
  { label: 'Green', hex: 'C8F7C5' },
  { label: 'Blue', hex: 'C7DCFF' },
  { label: 'Pink', hex: 'FBC7C7' },
];

function AutoResizeParagraphInput({
  value,
  styleObj,
  placeholder,
  onFocus,
  onChange,
  onEnter,
}: {
  value: string;
  styleObj: React.CSSProperties;
  placeholder?: string;
  onFocus: () => void;
  onChange: (val: string) => void;
  onEnter?: () => void;
}) {
  const ref = useRef<HTMLTextAreaElement>(null);

  const syncHeight = useCallback(() => {
    const el = ref.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.max(24, el.scrollHeight)}px`;
  }, []);

  useEffect(() => {
    syncHeight();
  }, [syncHeight, value, styleObj.fontSize, styleObj.lineHeight, styleObj.fontFamily]);

  useEffect(() => {
    const el = ref.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(() => syncHeight());
    ro.observe(el);
    return () => ro.disconnect();
  }, [syncHeight]);

  return (
    <textarea
      ref={ref}
      rows={1}
      value={value}
      placeholder={placeholder}
      onFocus={onFocus}
      onChange={(e) => onChange(e.target.value)}
      onKeyDown={(e) => {
        if (e.key === 'Enter' && !e.shiftKey && onEnter) {
          e.preventDefault();
          onEnter();
        }
      }}
      style={styleObj}
      className="w-full resize-none overflow-hidden border-0 bg-transparent px-0 py-0 outline-none focus:ring-0"
    />
  );
}

function AutoResizeTableCellInput({
  value,
  ariaLabel,
  isHeader,
  onFocus,
  onChange,
}: {
  value: string;
  ariaLabel: string;
  isHeader?: boolean;
  onFocus: () => void;
  onChange: (val: string) => void;
}) {
  const ref = useRef<HTMLTextAreaElement>(null);

  const syncHeight = useCallback(() => {
    const el = ref.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.max(20, el.scrollHeight)}px`;
  }, []);

  useEffect(() => {
    syncHeight();
  }, [syncHeight, value]);

  useEffect(() => {
    const el = ref.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(() => syncHeight());
    ro.observe(el);
    return () => ro.disconnect();
  }, [syncHeight]);

  return (
    <textarea
      ref={ref}
      rows={1}
      aria-label={ariaLabel}
      value={value}
      onFocus={onFocus}
      onChange={(e) => onChange(e.target.value)}
      className={`block w-full min-w-0 resize-none overflow-hidden border-0 bg-transparent p-0 text-[10pt] leading-snug outline-none focus:ring-0 ${
        isHeader ? 'font-semibold text-slate-900' : 'text-slate-800'
      }`}
    />
  );
}

export function DocxEditorWorkspace({
  docMeta,
  onClose,
  onSaveCopy,
  onOverwriteSource,
  onSaveExportedPdf,
  onShowToast,
}: DocxEditorWorkspaceProps) {
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [history, setHistory] = useState(() => createDocxHistory(createStarterDocx('blank', docMeta.name)));
  const [dirty, setDirty] = useState(false);
  const [selectedBlockId, setSelectedBlockId] = useState<string | null>(null);

  // Panels & modals
  const [warningsExpanded, setWarningsExpanded] = useState(false);
  const [findOpen, setFindOpen] = useState(false);
  const [findQuery, setFindQuery] = useState('');
  const [replaceText, setReplaceText] = useState('');
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [wholeWord, setWholeWord] = useState(false);

  const [pageSetupOpen, setPageSetupOpen] = useState(false);
  const [versionsOpen, setVersionsOpen] = useState(false);
  const [versions, setVersions] = useState<DocxVersionCheckpoint[]>([]);
  const [printPreview, setPrintPreview] = useState(false);

  const [saveDialogOpen, setSaveDialogOpen] = useState(false);
  const [saveMode, setSaveMode] = useState<'copy' | 'overwrite'>('copy');
  const [saveFileName, setSaveFileName] = useState(() =>
    docMeta.name.toLowerCase().endsWith('.docx')
      ? docMeta.name.replace(/\.docx$/i, ' (edited).docx')
      : `${docMeta.name}.docx`
  );
  const [overwriteConfirmed, setOverwriteConfirmed] = useState(false);
  const [busyAction, setBusyAction] = useState<string | null>(null);

  const [recoveryCandidate, setRecoveryCandidate] = useState<DocxRecoverySnapshot | null>(null);
  const [lastAutosavedAt, setLastAutosavedAt] = useState<number | null>(null);

  const imageInputRef = useRef<HTMLInputElement>(null);
  const autosaveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const doc = history.present;

  // Load original DOCX bytes natively (NEVER converts to PDF to fake editing)
  useEffect(() => {
    let active = true;
    setLoading(true);
    setLoadError(null);

    (async () => {
      try {
        const bytes = await loadDocBytes(docMeta.id);
        if (!bytes) {
          throw new Error('Could not read document bytes from local storage.');
        }
        const parsed = await parseDocxBytes(bytes);
        if (!active) return;
        setHistory(createDocxHistory(parsed));
        setSelectedBlockId(parsed.blocks[0]?.id ?? null);
        setVersions(listDocxVersionCheckpoints(docMeta.id));
        const pending = loadDocxRecoverySnapshot(docMeta.id);
        if (pending && pending.savedAt > docMeta.updatedAt) {
          setRecoveryCandidate(pending);
        } else {
          setRecoveryCandidate(null);
        }
        setDirty(false);
      } catch (err) {
        if (!active) return;
        setLoadError(err instanceof Error ? err.message : 'Unable to parse this DOCX file.');
      } finally {
        if (active) setLoading(false);
      }
    })();

    return () => {
      active = false;
    };
  }, [docMeta.id, docMeta.updatedAt]);

  const commitDoc = useCallback((next: DocxDocument) => {
    setHistory((prev) => pushDocxHistory(prev, next));
    setDirty(true);
  }, []);

  // Safe debounced autosave to isolated recovery journal (NEVER overwrites source bytes)
  useEffect(() => {
    if (!dirty || loading) return;
    if (autosaveTimerRef.current) clearTimeout(autosaveTimerRef.current);
    autosaveTimerRef.current = setTimeout(() => {
      const ok = saveDocxRecoverySnapshot(docMeta.id, docMeta.name, doc);
      if (ok) setLastAutosavedAt(Date.now());
    }, 1200);
    return () => {
      if (autosaveTimerRef.current) clearTimeout(autosaveTimerRef.current);
    };
  }, [dirty, doc, docMeta.id, docMeta.name, loading]);

  const handleUndo = useCallback(() => {
    setHistory((prev) => undoDocxHistory(prev));
    setDirty(true);
  }, []);

  const handleRedo = useCallback(() => {
    setHistory((prev) => redoDocxHistory(prev));
    setDirty(true);
  }, []);

  // Keyboard shortcuts (capture phase so Escape closes dialogs before leaving workspace)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        if (saveDialogOpen) {
          e.preventDefault();
          e.stopImmediatePropagation();
          setSaveDialogOpen(false);
        } else if (pageSetupOpen) {
          e.preventDefault();
          e.stopImmediatePropagation();
          setPageSetupOpen(false);
        } else if (versionsOpen) {
          e.preventDefault();
          e.stopImmediatePropagation();
          setVersionsOpen(false);
        } else if (findOpen) {
          e.preventDefault();
          e.stopImmediatePropagation();
          setFindOpen(false);
        } else if (printPreview) {
          e.preventDefault();
          e.stopImmediatePropagation();
          setPrintPreview(false);
        }
        return;
      }
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'z' && !e.shiftKey) {
        if ((e.target as HTMLElement)?.tagName !== 'TEXTAREA' && (e.target as HTMLElement)?.tagName !== 'INPUT') {
          e.preventDefault();
          handleUndo();
        }
      } else if ((e.ctrlKey || e.metaKey) && (e.key.toLowerCase() === 'y' || (e.shiftKey && e.key.toLowerCase() === 'z'))) {
        if ((e.target as HTMLElement)?.tagName !== 'TEXTAREA' && (e.target as HTMLElement)?.tagName !== 'INPUT') {
          e.preventDefault();
          handleRedo();
        }
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
        e.preventDefault();
        setSaveDialogOpen(true);
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        setFindOpen(true);
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [findOpen, handleRedo, handleUndo, pageSetupOpen, printPreview, saveDialogOpen, versionsOpen]);

  const selectedBlock: DocxBlock | undefined = useMemo(
    () => doc.blocks.find((b) => b.id === selectedBlockId) ?? doc.blocks.find((b) => b.kind === 'paragraph'),
    [doc.blocks, selectedBlockId]
  );
  const selectedParagraph: DocxParagraph | null = selectedBlock?.kind === 'paragraph' ? selectedBlock : null;
  const activeRun = selectedParagraph?.runs[0];
  const stats = useMemo(() => computeDocxStats(doc), [doc]);
  const matchCount = useMemo(
    () => (findQuery ? countDocxMatches(doc, findQuery, { caseSensitive, wholeWord }) : 0),
    [caseSensitive, doc, findQuery, wholeWord]
  );

  // Split blocks into visual pages honoring explicit page breaks
  const visualPages = useMemo(() => {
    const pages: DocxBlock[][] = [[]];
    for (const block of doc.blocks) {
      if (block.kind === 'pageBreak') {
        pages.push([]);
      } else {
        if (block.kind === 'paragraph' && block.pageBreakBefore && pages[pages.length - 1]!.length > 0) {
          pages.push([]);
        }
        pages[pages.length - 1]!.push(block);
      }
    }
    return pages;
  }, [doc.blocks]);

  const handleSaveCheckpoint = (label: string) => {
    const next = appendDocxVersionCheckpoint(docMeta.id, label, doc);
    setVersions(next);
    onShowToast(`Saved checkpoint “${label}”`);
  };

  const handleInsertImage = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    if (file.type !== 'image/png' && file.type !== 'image/jpeg') {
      onShowToast('Please select a PNG or JPEG image.');
      return;
    }
    try {
      const buf = await file.arrayBuffer();
      const bytes = new Uint8Array(buf);
      const dataUrl = await new Promise<string>((resolve, reject) => {
        const r = new FileReader();
        r.onload = () => resolve(r.result as string);
        r.onerror = () => reject(r.error);
        r.readAsDataURL(file);
      });
      const dims = await new Promise<{ w: number; h: number }>((resolve) => {
        const img = new Image();
        img.onload = () => resolve({ w: img.naturalWidth || 320, h: img.naturalHeight || 200 });
        img.onerror = () => resolve({ w: 320, h: 200 });
        img.src = dataUrl;
      });
      const contentWidth = Math.max(160, doc.pageSize.widthPt - doc.margins.leftPt - doc.margins.rightPt);
      const targetW = Math.min(contentWidth, Math.max(120, Math.min(360, dims.w * 0.75)));
      const targetH = Math.round((targetW * dims.h) / Math.max(1, dims.w));
      const block: DocxImageBlock = {
        id: nextDocxId('img'),
        kind: 'image',
        relId: '',
        mediaPath: `word/media/${Date.now()}.${file.type === 'image/png' ? 'png' : 'jpeg'}`,
        mimeType: file.type,
        dataBase64: bytesToBase64(bytes),
        widthPt: Math.round(targetW),
        heightPt: Math.round(targetH),
        altText: file.name,
        alignment: 'center',
      };
      commitDoc(insertBlockAfter(doc, selectedBlockId, block));
      setSelectedBlockId(block.id);
      onShowToast(`Inserted ${file.name}`);
    } catch {
      onShowToast('Failed to insert image.');
    }
  };

  const handleConfirmSave = async () => {
    setBusyAction('save');
    try {
      const bytes = await serializeDocxBytes(doc);
      // Verify round-trip parse before committing any write
      await parseDocxBytes(bytes);

      if (saveMode === 'overwrite') {
        if (!overwriteConfirmed) {
          onShowToast('Confirm overwrite before replacing the original file.');
          return;
        }
        await onOverwriteSource(docMeta, bytes, `DOCX saved (${stats.words} words)`);
      } else {
        const name = saveFileName.trim().toLowerCase().endsWith('.docx')
          ? saveFileName.trim()
          : `${saveFileName.trim() || 'Document'}.docx`;
        await onSaveCopy(name, bytes, `Saved DOCX copy (${stats.words} words)`);
      }
      const nextVers = appendDocxVersionCheckpoint(
        docMeta.id,
        saveMode === 'overwrite' ? 'Saved (overwrite)' : `Saved copy`,
        doc
      );
      setVersions(nextVers);
      clearDocxRecoverySnapshot(docMeta.id);
      setLastAutosavedAt(null);
      setDirty(false);
      setSaveDialogOpen(false);
      setOverwriteConfirmed(false);
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'Save failed — original file untouched.');
    } finally {
      setBusyAction(null);
    }
  };

  const handleDownloadDocx = async () => {
    setBusyAction('download');
    try {
      const bytes = await serializeDocxBytes(doc);
      const name = docMeta.name.toLowerCase().endsWith('.docx') ? docMeta.name : `${docMeta.name}.docx`;
      downloadBytes(bytes, name, 'application/vnd.openxmlformats-officedocument.wordprocessingml.document');
      onShowToast(`Downloaded ${name}`);
    } catch {
      onShowToast('Could not export DOCX.');
    } finally {
      setBusyAction(null);
    }
  };

  const handleExportPdf = async (mode: 'download' | 'library') => {
    setBusyAction('pdf');
    try {
      const pdfBytes = await exportDocxToPdf(doc);
      const outName = docMeta.name.replace(/\.docx$/i, '') + '.pdf';
      if (mode === 'download') {
        downloadBytes(pdfBytes, outName, 'application/pdf');
        onShowToast(`Exported ${outName}`);
      } else {
        await onSaveExportedPdf(outName, pdfBytes);
        onShowToast(`Saved ${outName} to library`);
      }
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'PDF export failed.');
    } finally {
      setBusyAction(null);
    }
  };

  const renderPageSheet = (blocks: DocxBlock[], pageIdx: number, readOnly: boolean) => {
    const scale = 1; // logical CSS px ≈ pt (96dpi ratio kept clean & readable)
    const widthPx = Math.round(doc.pageSize.widthPt * scale);
    const minHeightPx = Math.round(doc.pageSize.heightPt * scale);

    return (
      <div
        key={`docx-page-${pageIdx}`}
        style={{
          width: '100%',
          maxWidth: `${widthPx}px`,
          minHeight: `${Math.min(minHeightPx, 860)}px`,
          paddingTop: `clamp(24px, 5vw, ${Math.max(28, doc.margins.topPt)}px)`,
          paddingRight: `clamp(20px, 5vw, ${Math.max(24, doc.margins.rightPt)}px)`,
          paddingBottom: `clamp(24px, 5vw, ${Math.max(28, doc.margins.bottomPt)}px)`,
          paddingLeft: `clamp(20px, 5vw, ${Math.max(24, doc.margins.leftPt)}px)`,
        }}
        className="mx-auto flex flex-col rounded-md border border-[var(--pc-page-edge)] bg-white text-[#181a1f] shadow-md print:border-0 print:shadow-none"
      >
        {/* Header band */}
        {(doc.header.text || doc.header.showPageNumber || (!readOnly && pageIdx === 0)) && (
          <div
            className={`mb-9 flex min-h-[20px] items-center border-b border-slate-100 pb-2 text-[11px] text-slate-500 ${
              doc.header.alignment === 'center'
                ? 'justify-center'
                : doc.header.alignment === 'right'
                  ? 'justify-end'
                  : 'justify-start'
            }`}
          >
            {readOnly ? (
              <span>
                {[doc.header.text, doc.header.showPageNumber ? `Page ${pageIdx + 1}` : '']
                  .filter(Boolean)
                  .join(' · ')}
              </span>
            ) : (
              <input
                type="text"
                aria-label="Document header"
                value={doc.header.text}
                placeholder="Header text (click to edit)…"
                onChange={(e) => commitDoc({ ...doc, header: { ...doc.header, text: e.target.value } })}
                className={`w-full bg-transparent text-[11px] text-slate-500 outline-none placeholder:text-slate-300 ${
                  doc.header.alignment === 'center'
                    ? 'text-center'
                    : doc.header.alignment === 'right'
                      ? 'text-right'
                      : 'text-left'
                }`}
              />
            )}
          </div>
        )}

        {/* Body blocks */}
        <div className="flex-1 space-y-2">
          {blocks.length === 0 && !readOnly && (
            <button
              type="button"
              onClick={() => {
                const p = makeParagraph('');
                commitDoc(insertBlockAfter(doc, null, p));
                setSelectedBlockId(p.id);
              }}
              className="rounded-lg border border-dashed border-slate-300 px-4 py-6 text-[13px] text-slate-400 hover:border-blue-400 hover:text-blue-600"
            >
              Empty page — click to add a paragraph
            </button>
          )}
          {blocks.map((block) => {
            const isSelected = !readOnly && selectedBlockId === block.id;

            if (block.kind === 'paragraph') {
              const styleDef = getStyleDefaults(block.style);
              const r0 = block.runs[0];
              const fontSizePt = r0?.fontSizePt ?? styleDef.fontSizePt;
              const fontFamily = r0?.fontFamily ?? styleDef.fontFamily ?? 'Inter';
              const bold = r0?.bold ?? styleDef.bold;
              const italic = r0?.italic ?? styleDef.italic;
              const colorHex = r0?.colorHex ?? styleDef.colorHex;
              const hlHex = r0?.highlightHex;
              const indent = (block.indentLeftPt ?? 0) + (block.list ? (block.list.level + 1) * 20 : 0);
              const cssStyle: React.CSSProperties = {
                fontFamily: `"${fontFamily}", Inter, sans-serif`,
                fontSize: `${fontSizePt}pt`,
                fontWeight: bold ? 700 : 400,
                fontStyle: italic ? 'italic' : 'normal',
                textDecoration: [r0?.underline ? 'underline' : '', r0?.strikethrough ? 'line-through' : '']
                  .filter(Boolean)
                  .join(' ') || 'none',
                color: `#${colorHex}`,
                backgroundColor: hlHex ? `#${hlHex}` : 'transparent',
                textAlign: block.alignment,
                lineHeight: block.lineSpacing ?? 1.25,
              };

              const siblingListIdx = block.list?.kind === 'numbered'
                ? (() => {
                    let count = 0;
                    for (const b of doc.blocks) {
                      if (b.id === block.id) return count + 1;
                      if (b.kind === 'paragraph' && b.list?.kind === 'numbered') count += 1;
                      else count = 0;
                    }
                    return 1;
                  })()
                : 0;

              return (
                <div
                  key={block.id}
                  onClick={() => !readOnly && setSelectedBlockId(block.id)}
                  style={{
                    paddingLeft: `${indent + (block.style === 'Quote' ? 12 : 0)}px`,
                    marginTop: `${block.spaceBeforePt ?? styleDef.spaceBeforePt}px`,
                    marginBottom: `${block.spaceAfterPt ?? styleDef.spaceAfterPt}px`,
                    borderLeft: block.style === 'Quote' ? '3px solid #94a3b8' : undefined,
                  }}
                  className={`group relative rounded px-2 py-1 -mx-2 transition-colors ${
                    isSelected ? 'ring-1 ring-blue-500/60 bg-blue-50/30' : ''
                  } ${block.style === 'Code' ? 'rounded-md bg-slate-100 px-2.5 py-1.5' : ''}`}
                >
                  <div className="flex items-start gap-2">
                    {block.list && (
                      <span
                        style={{
                          fontSize: `${fontSizePt}pt`,
                          lineHeight: block.lineSpacing ?? 1.25,
                        }}
                        className="w-4 shrink-0 select-none text-center text-slate-600"
                        aria-hidden="true"
                      >
                        {block.list.kind === 'bullet'
                          ? block.list.level === 1
                            ? '◦'
                            : block.list.level === 2
                              ? '▪'
                              : '•'
                          : `${siblingListIdx}.`}
                      </span>
                    )}
                    {readOnly ? (
                      <p style={cssStyle} className="m-0 flex-1 whitespace-pre-wrap">
                        {extractParagraphText(block) || '\u00A0'}
                      </p>
                    ) : (
                      <AutoResizeParagraphInput
                        value={extractParagraphText(block)}
                        styleObj={cssStyle}
                        placeholder={block.style === 'Heading1' ? 'Heading 1…' : 'Type here…'}
                        onFocus={() => setSelectedBlockId(block.id)}
                        onChange={(val) => commitDoc(updateParagraphPlainText(doc, block.id, val))}
                        onEnter={() => {
                          const np = makeParagraph('', {
                            list: block.list ? { ...block.list } : undefined,
                            alignment: block.alignment,
                          });
                          commitDoc(insertBlockAfter(doc, block.id, np));
                          setSelectedBlockId(np.id);
                        }}
                      />
                    )}
                  </div>

                  {isSelected && (
                    <div className="no-print absolute -top-7 right-0 z-10 flex items-center gap-0.5 rounded-lg border border-slate-200 bg-white px-1 py-0.5 shadow-sm">
                      <button
                        type="button"
                        aria-label="Move block up"
                        onClick={(e) => {
                          e.stopPropagation();
                          commitDoc(moveBlock(doc, block.id, -1));
                        }}
                        className="p-1 text-slate-500 hover:text-slate-900"
                      >
                        <ArrowUp size={13} />
                      </button>
                      <button
                        type="button"
                        aria-label="Move block down"
                        onClick={(e) => {
                          e.stopPropagation();
                          commitDoc(moveBlock(doc, block.id, 1));
                        }}
                        className="p-1 text-slate-500 hover:text-slate-900"
                      >
                        <ArrowDown size={13} />
                      </button>
                      <button
                        type="button"
                        aria-label="Delete paragraph"
                        onClick={(e) => {
                          e.stopPropagation();
                          commitDoc(deleteBlock(doc, block.id));
                        }}
                        className="p-1 text-red-500 hover:text-red-700"
                      >
                        <Trash2 size={13} />
                      </button>
                    </div>
                  )}
                </div>
              );
            }

            if (block.kind === 'table') {
              return (
                <div
                  key={block.id}
                  onClick={() => !readOnly && setSelectedBlockId(block.id)}
                  className={`relative my-3 overflow-x-auto rounded ${
                    isSelected ? 'ring-2 ring-blue-500/60' : ''
                  }`}
                >
                  <table className="w-full border-collapse text-[10.5pt]">
                    <tbody>
                      {block.rows.map((row, rIdx) => (
                        <tr key={row.id}>
                          {row.cells.map((cell, cIdx) => {
                            const val = cell.paragraphs.map(extractParagraphText).join('\n');
                            return (
                              <td
                                key={cell.id}
                                colSpan={cell.colSpan}
                                style={{
                                  backgroundColor: cell.shadingHex ? `#${cell.shadingHex}` : '#ffffff',
                                  border: `1px solid #${block.borderColorHex || 'C5CBD6'}`,
                                }}
                                className="min-w-[88px] px-2 py-1.5 align-top"
                              >
                                {readOnly ? (
                                  <span className={`whitespace-pre-wrap text-[10pt] leading-snug ${row.isHeader ? 'font-semibold' : ''}`}>{val}</span>
                                ) : (
                                  <AutoResizeTableCellInput
                                    ariaLabel={`Table cell R${rIdx + 1}C${cIdx + 1}`}
                                    value={val}
                                    isHeader={row.isHeader}
                                    onFocus={() => setSelectedBlockId(block.id)}
                                    onChange={(nextVal) =>
                                      commitDoc(updateTableCellText(doc, block.id, rIdx, cIdx, nextVal))
                                    }
                                  />
                                )}
                              </td>
                            );
                          })}
                        </tr>
                      ))}
                    </tbody>
                  </table>
                  {isSelected && (
                    <div className="no-print mt-1.5 flex flex-wrap items-center gap-1.5 text-[11.5px]">
                      <button
                        type="button"
                        onClick={() => commitDoc(addTableRow(doc, block.id))}
                        className="rounded-md border border-slate-200 bg-slate-50 px-2 py-1 font-medium text-slate-700 hover:bg-slate-100"
                      >
                        + Row
                      </button>
                      <button
                        type="button"
                        onClick={() => commitDoc(addTableColumn(doc, block.id))}
                        className="rounded-md border border-slate-200 bg-slate-50 px-2 py-1 font-medium text-slate-700 hover:bg-slate-100"
                      >
                        + Column
                      </button>
                      <button
                        type="button"
                        onClick={() => commitDoc(deleteTableRow(doc, block.id, block.rows.length - 1))}
                        className="rounded-md border border-slate-200 bg-slate-50 px-2 py-1 font-medium text-slate-600 hover:bg-slate-100"
                      >
                        − Last row
                      </button>
                      <button
                        type="button"
                        onClick={() =>
                          commitDoc(
                            deleteTableColumn(doc, block.id, (block.rows[0]?.cells.length ?? 1) - 1)
                          )
                        }
                        className="rounded-md border border-slate-200 bg-slate-50 px-2 py-1 font-medium text-slate-600 hover:bg-slate-100"
                      >
                        − Last col
                      </button>
                      <button
                        type="button"
                        onClick={() => commitDoc(deleteBlock(doc, block.id))}
                        className="ml-auto rounded-md border border-red-200 bg-red-50 px-2 py-1 font-medium text-red-700 hover:bg-red-100"
                      >
                        Delete table
                      </button>
                    </div>
                  )}
                </div>
              );
            }

            if (block.kind === 'image') {
              const src = `data:${block.mimeType};base64,${block.dataBase64}`;
              const alignClass =
                block.alignment === 'center'
                  ? 'justify-center'
                  : block.alignment === 'right'
                    ? 'justify-end'
                    : 'justify-start';
              return (
                <div
                  key={block.id}
                  onClick={() => !readOnly && setSelectedBlockId(block.id)}
                  className={`my-2 rounded p-1 ${isSelected ? 'ring-2 ring-blue-500/60' : ''}`}
                >
                  <div className={`flex ${alignClass}`}>
                    <img
                      src={src}
                      alt={block.altText}
                      style={{ width: `${Math.min(480, block.widthPt)}px`, maxWidth: '100%', height: 'auto' }}
                      className="rounded border border-slate-200"
                    />
                  </div>
                  {isSelected && (
                    <div className="no-print mt-2 flex flex-wrap items-center gap-2 rounded-lg bg-slate-50 px-2.5 py-1.5 text-[11.5px] text-slate-700">
                      <label className="flex items-center gap-1.5">
                        Width
                        <input
                          type="range"
                          min={80}
                          max={480}
                          value={block.widthPt}
                          onChange={(e) => {
                            const nextW = Number(e.target.value);
                            const ratio = block.heightPt / Math.max(1, block.widthPt);
                            const next = cloneDocxDocument(doc);
                            next.blocks = next.blocks.map((b) =>
                              b.id === block.id && b.kind === 'image'
                                ? { ...b, widthPt: nextW, heightPt: Math.round(nextW * ratio) }
                                : b
                            );
                            commitDoc(next);
                          }}
                        />
                        <span>{block.widthPt}pt</span>
                      </label>
                      <input
                        type="text"
                        aria-label="Image alt text"
                        value={block.altText}
                        onChange={(e) => {
                          const next = cloneDocxDocument(doc);
                          next.blocks = next.blocks.map((b) =>
                            b.id === block.id && b.kind === 'image' ? { ...b, altText: e.target.value } : b
                          );
                          commitDoc(next);
                        }}
                        placeholder="Alt text"
                        className="h-7 rounded border border-slate-200 bg-white px-2 text-[11.5px]"
                      />
                      <button
                        type="button"
                        onClick={() => commitDoc(deleteBlock(doc, block.id))}
                        className="ml-auto rounded border border-red-200 bg-red-50 px-2 py-0.5 text-red-700"
                      >
                        Remove
                      </button>
                    </div>
                  )}
                </div>
              );
            }

            return null;
          })}
        </div>

        {/* Footer band */}
        {(doc.footer.text || doc.footer.showPageNumber || (!readOnly && pageIdx === 0)) && (
          <div
            className={`mt-6 flex min-h-[20px] items-center border-t border-slate-100 pt-1.5 text-[11px] text-slate-500 ${
              doc.footer.alignment === 'center'
                ? 'justify-center'
                : doc.footer.alignment === 'right'
                  ? 'justify-end'
                  : 'justify-start'
            }`}
          >
            {readOnly ? (
              <span>
                {[doc.footer.text, doc.footer.showPageNumber ? `Page ${pageIdx + 1}` : '']
                  .filter(Boolean)
                  .join(' · ')}
              </span>
            ) : (
              <div className="flex w-full items-center gap-2">
                <input
                  type="text"
                  aria-label="Document footer"
                  value={doc.footer.text}
                  placeholder="Footer text (click to edit)…"
                  onChange={(e) => commitDoc({ ...doc, footer: { ...doc.footer, text: e.target.value } })}
                  className={`flex-1 bg-transparent text-[11px] text-slate-500 outline-none placeholder:text-slate-300 ${
                    doc.footer.alignment === 'center'
                      ? 'text-center'
                      : doc.footer.alignment === 'right'
                        ? 'text-right'
                        : 'text-left'
                  }`}
                />
                {doc.footer.showPageNumber && (
                  <span className="shrink-0 text-[10.5px] text-slate-400">Page {pageIdx + 1}</span>
                )}
              </div>
            )}
          </div>
        )}
      </div>
    );
  };

  const warningCount = doc.warnings.filter((w) => w.severity !== 'info').length;

  return (
    <div className="flex h-full w-full flex-col overflow-hidden bg-[var(--pc-desk)] text-[var(--pc-text)]">
      <input
        ref={imageInputRef}
        type="file"
        accept="image/png,image/jpeg"
        className="hidden"
        onChange={handleInsertImage}
      />

      {/* Top Header */}
      <header className="no-print flex h-14 shrink-0 items-center justify-between gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 sm:px-4">
        <div className="flex min-w-0 items-center gap-2">
          <button
            type="button"
            onClick={onClose}
            aria-label="Back to library"
            className="flex h-9 w-9 shrink-0 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <ArrowLeft size={19} />
          </button>
          <FileText size={18} className="hidden shrink-0 text-[var(--pc-accent)] sm:block" />
          <div className="min-w-0">
            <h1 className="truncate text-[14.5px] font-semibold text-[var(--pc-label)]">
              {docMeta.name}
            </h1>
            <p className="truncate text-[11px] text-[var(--pc-text-secondary)]">
              {stats.words} words · {visualPages.length} {visualPages.length === 1 ? 'page' : 'pages'}
              {dirty
                ? lastAutosavedAt
                  ? ' · Autosaved draft'
                  : ' · Unsaved changes'
                : ' · Native DOCX'}
            </p>
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-1 sm:gap-1.5">
          <button
            type="button"
            onClick={handleUndo}
            disabled={history.past.length === 0}
            aria-label="Undo"
            title="Undo (Ctrl+Z)"
            className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)] disabled:opacity-35"
          >
            <Undo2 size={17} />
          </button>
          <button
            type="button"
            onClick={handleRedo}
            disabled={history.future.length === 0}
            aria-label="Redo"
            title="Redo (Ctrl+Y)"
            className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)] disabled:opacity-35"
          >
            <Redo2 size={17} />
          </button>
          <button
            type="button"
            onClick={() => setFindOpen((v) => !v)}
            aria-label="Find and replace"
            title="Find & Replace (Ctrl+F)"
            className={`hidden h-9 w-9 items-center justify-center rounded-full sm:flex ${
              findOpen
                ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                : 'text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]'
            }`}
          >
            <Search size={17} />
          </button>
          <button
            type="button"
            onClick={() => setVersionsOpen((v) => !v)}
            aria-label="Version history"
            title="Version checkpoints"
            className="hidden h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)] md:flex"
          >
            <History size={17} />
          </button>
          <button
            type="button"
            onClick={() => setPrintPreview((v) => !v)}
            aria-label="Print preview"
            title="Print preview"
            className={`flex h-9 items-center gap-1 rounded-full px-2.5 text-[12.5px] font-medium ${
              printPreview
                ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                : 'text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]'
            }`}
          >
            <Printer size={16} />
            <span className="hidden lg:inline">{printPreview ? 'Edit' : 'Preview'}</span>
          </button>
          <button
            type="button"
            onClick={() => void handleExportPdf('download')}
            disabled={busyAction !== null}
            className="hidden h-9 items-center gap-1.5 rounded-full border border-[var(--pc-divider)] px-3 text-[12.5px] font-semibold text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)] sm:flex"
          >
            <FileDown size={15} />
            <span>PDF</span>
          </button>
          <button
            type="button"
            onClick={() => setSaveDialogOpen(true)}
            disabled={loading || busyAction !== null}
            className="flex h-9 items-center gap-1.5 rounded-full bg-[var(--pc-button)] px-3.5 text-[12.5px] font-semibold text-white hover:opacity-95 disabled:opacity-50"
          >
            <Save size={15} />
            <span>Save</span>
          </button>
        </div>
      </header>

      {/* Compatibility Warning Banner */}
      {!loading && !loadError && doc.warnings.length > 0 && (
        <div className="no-print shrink-0 border-b border-amber-200/80 bg-amber-50 px-3 py-2 text-[12.5px] text-amber-950 dark:border-amber-900/60 dark:bg-amber-950/50 dark:text-amber-200 sm:px-4">
          <div className="flex items-center justify-between gap-2">
            <div className="flex min-w-0 items-center gap-2">
              <AlertTriangle size={15} className="shrink-0 text-amber-600 dark:text-amber-400" />
              <span className="truncate font-medium">
                {warningCount > 0
                  ? `${warningCount} compatibility warning${warningCount === 1 ? '' : 's'} detected — untouched package parts are preserved on save.`
                  : doc.warnings[0]!.message}
              </span>
            </div>
            <button
              type="button"
              onClick={() => setWarningsExpanded((v) => !v)}
              className="flex shrink-0 items-center gap-1 text-[12px] font-semibold underline-offset-2 hover:underline"
            >
              <span>{warningsExpanded ? 'Hide' : 'Details'}</span>
              {warningsExpanded ? <ChevronUp size={14} /> : <ChevronDown size={14} />}
            </button>
          </div>
          {warningsExpanded && (
            <ul className="mt-2 space-y-1 border-t border-amber-200/60 pt-2 text-[12px] dark:border-amber-800/50">
              {doc.warnings.map((w, idx) => (
                <li key={`${w.code}-${idx}`} className="flex gap-1.5">
                  <span className="font-semibold">{w.feature}:</span>
                  <span>{w.message}</span>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}

      {/* Safe Autosave Recovery Banner */}
      {recoveryCandidate && (
        <div className="no-print flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-blue-200 bg-blue-50 px-4 py-2 text-[12.5px] text-blue-950 dark:border-blue-900/60 dark:bg-blue-950/50 dark:text-blue-200">
          <div className="flex items-center gap-2">
            <ShieldAlert size={15} className="text-blue-600 dark:text-blue-400" />
            <span>
              Autosaved draft found from {new Date(recoveryCandidate.savedAt).toLocaleTimeString()} (
              {recoveryCandidate.wordCount} words). Recover it?
            </span>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => {
                setHistory(createDocxHistory(recoveryCandidate.document));
                setDirty(true);
                setRecoveryCandidate(null);
                onShowToast('Recovered autosaved draft');
              }}
              className="rounded-full bg-blue-600 px-3 py-1 text-[12px] font-semibold text-white hover:bg-blue-700"
            >
              Recover
            </button>
            <button
              type="button"
              onClick={() => {
                clearDocxRecoverySnapshot(docMeta.id);
                setRecoveryCandidate(null);
              }}
              className="rounded-full border border-blue-300 px-3 py-1 text-[12px] font-medium hover:bg-blue-100 dark:border-blue-800"
            >
              Discard
            </button>
          </div>
        </div>
      )}

      {/* Formatting Ribbon */}
      {!loading && !loadError && !printPreview && (
        <div className="no-print no-scrollbar flex shrink-0 items-center gap-1 overflow-x-auto border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-1.5 sm:px-4">
          {/* Style */}
          <select
            aria-label="Paragraph style"
            value={selectedParagraph?.style ?? 'Normal'}
            onChange={(e) => {
              if (!selectedParagraph) return;
              const style = e.target.value as DocxParagraphStyle;
              const def = getStyleDefaults(style);
              let next = applyParagraphFormatting(doc, selectedParagraph.id, {
                style,
                spaceBeforePt: def.spaceBeforePt,
                spaceAfterPt: def.spaceAfterPt,
              });
              next = applyRunFormattingToParagraph(next, selectedParagraph.id, {
                fontSizePt: def.fontSizePt,
                bold: def.bold,
                italic: def.italic,
                colorHex: def.colorHex,
                ...(def.fontFamily ? { fontFamily: def.fontFamily } : {}),
              });
              commitDoc(next);
            }}
            className="h-8 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2 text-[12px] font-medium text-[var(--pc-text)]"
          >
            {(Object.keys(DOCX_STYLE_LABELS) as DocxParagraphStyle[]).map((st) => (
              <option key={st} value={st}>
                {DOCX_STYLE_LABELS[st]}
              </option>
            ))}
          </select>

          {/* Font family */}
          <select
            aria-label="Font family"
            value={activeRun?.fontFamily ?? 'Inter'}
            onChange={(e) => {
              if (!selectedParagraph) return;
              commitDoc(
                applyRunFormattingToParagraph(doc, selectedParagraph.id, {
                  fontFamily: e.target.value as DocxFontFamily,
                })
              );
            }}
            className="h-8 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2 text-[12px] text-[var(--pc-text)]"
          >
            {DOCX_FONT_FAMILIES.map((f) => (
              <option key={f} value={f}>
                {f}
              </option>
            ))}
          </select>

          {/* Font size */}
          <select
            aria-label="Font size"
            value={activeRun?.fontSizePt ?? getStyleDefaults(selectedParagraph?.style ?? 'Normal').fontSizePt}
            onChange={(e) => {
              if (!selectedParagraph) return;
              commitDoc(
                applyRunFormattingToParagraph(doc, selectedParagraph.id, {
                  fontSizePt: Number(e.target.value),
                })
              );
            }}
            className="h-8 w-16 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-1.5 text-[12px] text-[var(--pc-text)]"
          >
            {DOCX_FONT_SIZES.map((sz) => (
              <option key={sz} value={sz}>
                {sz}
              </option>
            ))}
          </select>

          <span className="mx-1 h-5 w-px shrink-0 bg-[var(--pc-divider)]" />

          {/* Character formatting */}
          {[
            {
              label: 'Bold',
              active: Boolean(activeRun?.bold),
              Icon: Bold,
              onClick: () =>
                selectedParagraph &&
                commitDoc(applyRunFormattingToParagraph(doc, selectedParagraph.id, { bold: !activeRun?.bold })),
            },
            {
              label: 'Italic',
              active: Boolean(activeRun?.italic),
              Icon: Italic,
              onClick: () =>
                selectedParagraph &&
                commitDoc(applyRunFormattingToParagraph(doc, selectedParagraph.id, { italic: !activeRun?.italic })),
            },
            {
              label: 'Underline',
              active: Boolean(activeRun?.underline),
              Icon: Underline,
              onClick: () =>
                selectedParagraph &&
                commitDoc(
                  applyRunFormattingToParagraph(doc, selectedParagraph.id, { underline: !activeRun?.underline })
                ),
            },
            {
              label: 'Strikethrough',
              active: Boolean(activeRun?.strikethrough),
              Icon: Strikethrough,
              onClick: () =>
                selectedParagraph &&
                commitDoc(
                  applyRunFormattingToParagraph(doc, selectedParagraph.id, {
                    strikethrough: !activeRun?.strikethrough,
                  })
                ),
            },
          ].map(({ label, active, Icon, onClick }) => (
            <button
              key={label}
              type="button"
              onClick={onClick}
              aria-label={label}
              aria-pressed={active}
              title={label}
              className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-lg ${
                active
                  ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                  : 'text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]'
              }`}
            >
              <Icon size={15} />
            </button>
          ))}

          {/* Text Color quick cycle */}
          <label
            title="Text color"
            className="flex h-8 cursor-pointer items-center gap-1 rounded-lg px-1.5 text-[11px] hover:bg-[var(--pc-surface-raised)]"
          >
            <span className="font-bold text-[var(--pc-text)]">A</span>
            <span
              className="h-2.5 w-2.5 rounded-full border border-slate-300"
              style={{ backgroundColor: `#${activeRun?.colorHex ?? '181A1F'}` }}
            />
            <select
              aria-label="Text color"
              value={activeRun?.colorHex ?? '181A1F'}
              onChange={(e) =>
                selectedParagraph &&
                commitDoc(applyRunFormattingToParagraph(doc, selectedParagraph.id, { colorHex: e.target.value }))
              }
              className="sr-only"
            >
              {TEXT_COLOR_SWATCHES.map((hex) => (
                <option key={hex} value={hex}>
                  #{hex}
                </option>
              ))}
            </select>
          </label>

          {/* Highlight */}
          <button
            type="button"
            title="Toggle highlight"
            aria-label="Highlight text"
            onClick={() => {
              if (!selectedParagraph) return;
              const current = activeRun?.highlightHex;
              const idx = HIGHLIGHT_SWATCHES.findIndex((s) => s.hex === current);
              const next = HIGHLIGHT_SWATCHES[(idx + 1) % HIGHLIGHT_SWATCHES.length]!.hex;
              commitDoc(applyRunFormattingToParagraph(doc, selectedParagraph.id, { highlightHex: next }));
            }}
            className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-lg ${
              activeRun?.highlightHex
                ? 'bg-yellow-200 text-slate-900'
                : 'text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]'
            }`}
          >
            <Highlighter size={15} />
          </button>

          <span className="mx-1 h-5 w-px shrink-0 bg-[var(--pc-divider)]" />

          {/* Alignment */}
          {(
            [
              ['left', AlignLeft, 'Align left'],
              ['center', AlignCenter, 'Align center'],
              ['right', AlignRight, 'Align right'],
              ['justify', AlignJustify, 'Justify'],
            ] as const
          ).map(([align, Icon, label]) => (
            <button
              key={align}
              type="button"
              aria-label={label}
              title={label}
              onClick={() =>
                selectedParagraph &&
                commitDoc(applyParagraphFormatting(doc, selectedParagraph.id, { alignment: align as DocxAlignment }))
              }
              className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-lg ${
                selectedParagraph?.alignment === align
                  ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                  : 'text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]'
              }`}
            >
              <Icon size={15} />
            </button>
          ))}

          <span className="mx-1 h-5 w-px shrink-0 bg-[var(--pc-divider)]" />

          {/* Lists & indent */}
          <button
            type="button"
            aria-label="Bullet list"
            title="Bullet list"
            onClick={() => {
              if (!selectedParagraph) return;
              const nextList =
                selectedParagraph.list?.kind === 'bullet' ? undefined : { kind: 'bullet' as const, level: 0 as const };
              commitDoc(applyParagraphFormatting(doc, selectedParagraph.id, { list: nextList }));
            }}
            className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-lg ${
              selectedParagraph?.list?.kind === 'bullet'
                ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                : 'text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]'
            }`}
          >
            <List size={15} />
          </button>
          <button
            type="button"
            aria-label="Numbered list"
            title="Numbered list"
            onClick={() => {
              if (!selectedParagraph) return;
              const nextList =
                selectedParagraph.list?.kind === 'numbered'
                  ? undefined
                  : { kind: 'numbered' as const, level: 0 as const };
              commitDoc(applyParagraphFormatting(doc, selectedParagraph.id, { list: nextList }));
            }}
            className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-lg ${
              selectedParagraph?.list?.kind === 'numbered'
                ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                : 'text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]'
            }`}
          >
            <ListOrdered size={15} />
          </button>
          <button
            type="button"
            aria-label="Increase indent"
            title="Increase indent"
            onClick={() => {
              if (!selectedParagraph) return;
              if (selectedParagraph.list) {
                const lvl = Math.min(2, selectedParagraph.list.level + 1) as 0 | 1 | 2;
                commitDoc(
                  applyParagraphFormatting(doc, selectedParagraph.id, { list: { ...selectedParagraph.list, level: lvl } })
                );
              } else {
                commitDoc(
                  applyParagraphFormatting(doc, selectedParagraph.id, {
                    indentLeftPt: Math.min(180, (selectedParagraph.indentLeftPt ?? 0) + 18),
                  })
                );
              }
            }}
            className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <Indent size={15} />
          </button>
          <button
            type="button"
            aria-label="Decrease indent"
            title="Decrease indent"
            onClick={() => {
              if (!selectedParagraph) return;
              if (selectedParagraph.list) {
                const lvl = Math.max(0, selectedParagraph.list.level - 1) as 0 | 1 | 2;
                commitDoc(
                  applyParagraphFormatting(doc, selectedParagraph.id, { list: { ...selectedParagraph.list, level: lvl } })
                );
              } else {
                commitDoc(
                  applyParagraphFormatting(doc, selectedParagraph.id, {
                    indentLeftPt: Math.max(0, (selectedParagraph.indentLeftPt ?? 0) - 18),
                  })
                );
              }
            }}
            className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <Outdent size={15} />
          </button>

          <span className="mx-1 h-5 w-px shrink-0 bg-[var(--pc-divider)]" />

          {/* Insert elements */}
          <button
            type="button"
            onClick={() => {
              const p = makeParagraph('');
              commitDoc(insertBlockAfter(doc, selectedBlockId, p));
              setSelectedBlockId(p.id);
            }}
            className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
          >
            <Plus size={14} />
            <span>Para</span>
          </button>
          <button
            type="button"
            onClick={() => {
              const t = makeTable([
                ['Header 1', 'Header 2', 'Header 3'],
                ['', '', ''],
                ['', '', ''],
              ]);
              commitDoc(insertBlockAfter(doc, selectedBlockId, t));
              setSelectedBlockId(t.id);
            }}
            className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
          >
            <Table2 size={14} />
            <span>Table</span>
          </button>
          <button
            type="button"
            onClick={() => imageInputRef.current?.click()}
            className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
          >
            <ImagePlus size={14} />
            <span>Image</span>
          </button>
          <button
            type="button"
            onClick={() => {
              const pb = { id: nextDocxId('pb'), kind: 'pageBreak' as const };
              commitDoc(insertBlockAfter(doc, selectedBlockId, pb));
              setSelectedBlockId(null);
            }}
            className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
          >
            <SeparatorHorizontal size={14} />
            <span>Break</span>
          </button>
          <button
            type="button"
            onClick={() => setPageSetupOpen((v) => !v)}
            aria-label="Page setup and margins"
            className={`flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] font-medium ${
              pageSetupOpen
                ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                : 'text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]'
            }`}
          >
            <Settings2 size={14} />
            <span>Layout</span>
          </button>
          <span className="mx-1 h-5 w-px shrink-0 bg-[var(--pc-divider)] md:hidden" />
          <button
            type="button"
            onClick={() => setFindOpen((v) => !v)}
            aria-label="Find and replace"
            className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)] sm:hidden"
          >
            <Search size={14} />
            <span>Find</span>
          </button>
          <button
            type="button"
            onClick={() => setVersionsOpen((v) => !v)}
            aria-label="Version history"
            className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)] md:hidden"
          >
            <History size={14} />
            <span>History</span>
          </button>
          <button
            type="button"
            onClick={() => void handleExportPdf('download')}
            disabled={busyAction !== null}
            className="flex h-8 shrink-0 items-center gap-1 rounded-lg px-2 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)] sm:hidden"
          >
            <FileDown size={14} />
            <span>PDF</span>
          </button>
        </div>
      )}

      {/* Find & Replace Bar */}
      {findOpen && !printPreview && (
        <div className="no-print flex flex-wrap items-center gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-4 py-2 text-[12.5px]">
          <input
            type="text"
            aria-label="Find text"
            value={findQuery}
            onChange={(e) => setFindQuery(e.target.value)}
            placeholder="Find…"
            className="h-8 w-40 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 text-[12.5px]"
          />
          <input
            type="text"
            aria-label="Replace text"
            value={replaceText}
            onChange={(e) => setReplaceText(e.target.value)}
            placeholder="Replace with…"
            className="h-8 w-40 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 text-[12.5px]"
          />
          <label className="flex items-center gap-1 text-[12px] text-[var(--pc-text-secondary)]">
            <input type="checkbox" checked={caseSensitive} onChange={(e) => setCaseSensitive(e.target.checked)} />
            Match case
          </label>
          <label className="flex items-center gap-1 text-[12px] text-[var(--pc-text-secondary)]">
            <input type="checkbox" checked={wholeWord} onChange={(e) => setWholeWord(e.target.checked)} />
            Whole word
          </label>
          <span className="text-[12px] text-[var(--pc-text-secondary)]">{matchCount} found</span>
          <button
            type="button"
            disabled={!findQuery || matchCount === 0}
            onClick={() => {
              const res = findAndReplaceDocx(doc, findQuery, replaceText, {
                caseSensitive,
                wholeWord,
                replaceAll: false,
              });
              if (res.replacements > 0) {
                commitDoc(res.doc);
                onShowToast('Replaced 1 occurrence');
              }
            }}
            className="h-8 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 font-medium disabled:opacity-40"
          >
            Replace
          </button>
          <button
            type="button"
            disabled={!findQuery || matchCount === 0}
            onClick={() => {
              const res = findAndReplaceDocx(doc, findQuery, replaceText, {
                caseSensitive,
                wholeWord,
                replaceAll: true,
              });
              if (res.replacements > 0) {
                commitDoc(res.doc);
                onShowToast(`Replaced ${res.replacements} occurrences`);
              }
            }}
            className="flex h-8 items-center gap-1 rounded-full bg-[var(--pc-button)] px-3 font-semibold text-white disabled:opacity-40"
          >
            <Replace size={13} />
            Replace all
          </button>
          <button
            type="button"
            aria-label="Close find and replace"
            onClick={() => setFindOpen(false)}
            className="ml-auto rounded-full p-1 hover:bg-[var(--pc-pressed)]"
          >
            <X size={15} />
          </button>
        </div>
      )}

      {/* Print Preview Toolbar */}
      {printPreview && (
        <div className="no-print flex items-center justify-between border-b border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-4 py-2 text-[13px]">
          <span className="font-medium text-[var(--pc-text)]">
            Print preview · {visualPages.length} {visualPages.length === 1 ? 'page' : 'pages'} ({doc.pageSize.orientation})
          </span>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => window.print()}
              className="flex h-8 items-center gap-1.5 rounded-full bg-[var(--pc-button)] px-3.5 text-[12.5px] font-semibold text-white"
            >
              <Printer size={14} />
              Print
            </button>
            <button
              type="button"
              onClick={() => void handleExportPdf('download')}
              className="flex h-8 items-center gap-1.5 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[12.5px] font-medium"
            >
              <FileDown size={14} />
              Download PDF
            </button>
            <button
              type="button"
              onClick={() => setPrintPreview(false)}
              className="h-8 rounded-full px-3 text-[12.5px] font-medium text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]"
            >
              Back to edit
            </button>
          </div>
        </div>
      )}

      {/* Main Editor Body */}
      <div className="relative flex min-h-0 flex-1 overflow-hidden">
        <div className="flex-1 overflow-y-auto px-3 py-6 sm:px-6">
          {loading ? (
            <div className="flex h-64 items-center justify-center text-[14px] text-[var(--pc-text-secondary)]">
              Opening DOCX container natively…
            </div>
          ) : loadError ? (
            <div className="mx-auto max-w-lg rounded-3xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-8 text-center shadow-sm">
              <AlertTriangle size={34} className="mx-auto text-[var(--pc-red)]" />
              <h2 className="mt-3 text-[18px] font-semibold text-[var(--pc-label)]">Cannot edit this file</h2>
              <p className="mt-1.5 text-[13.5px] text-[var(--pc-text-secondary)]">{loadError}</p>
              <p className="mt-3 text-[12.5px] text-[var(--pc-text-tertiary)]">
                PdfCraft never fakes editing by silently converting an unsupported Word file to PDF.
              </p>
              <button
                type="button"
                onClick={onClose}
                className="mt-5 h-10 rounded-full bg-[var(--pc-button)] px-5 text-[13.5px] font-semibold text-white"
              >
                Return to library
              </button>
            </div>
          ) : (
            <div className="space-y-6 pb-16">
              {visualPages.map((blocks, idx) => renderPageSheet(blocks, idx, printPreview))}
            </div>
          )}
        </div>

        {/* Side Drawer: Page Setup */}
        {pageSetupOpen && !printPreview && (
          <aside className="no-print w-72 shrink-0 overflow-y-auto border-l border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4">
            <div className="flex items-center justify-between">
              <h2 className="text-[14px] font-semibold text-[var(--pc-label)]">Page Layout</h2>
              <button
                type="button"
                aria-label="Close page layout"
                onClick={() => setPageSetupOpen(false)}
                className="rounded-full p-1 hover:bg-[var(--pc-surface-raised)]"
              >
                <X size={16} />
              </button>
            </div>

            <div className="mt-4 space-y-4 text-[12.5px]">
              <label className="block">
                <span className="font-medium text-[var(--pc-text-secondary)]">Paper size</span>
                <select
                  value={doc.pageSize.preset === 'custom' ? 'letter' : doc.pageSize.preset}
                  onChange={(e) => {
                    const preset = e.target.value as 'letter' | 'a4' | 'legal';
                    const dims = DOCX_PAGE_PRESETS[preset];
                    const w = doc.pageSize.orientation === 'landscape' ? dims.heightPt : dims.widthPt;
                    const h = doc.pageSize.orientation === 'landscape' ? dims.widthPt : dims.heightPt;
                    commitDoc({ ...doc, pageSize: { preset, widthPt: w, heightPt: h, orientation: doc.pageSize.orientation } });
                  }}
                  className="mt-1 h-9 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2"
                >
                  {(Object.keys(DOCX_PAGE_PRESETS) as Array<'letter' | 'a4' | 'legal'>).map((k) => (
                    <option key={k} value={k}>
                      {DOCX_PAGE_PRESETS[k].label}
                    </option>
                  ))}
                </select>
              </label>

              <div>
                <span className="font-medium text-[var(--pc-text-secondary)]">Orientation</span>
                <div className="mt-1 grid grid-cols-2 gap-1.5">
                  {(['portrait', 'landscape'] as const).map((orient) => (
                    <button
                      key={orient}
                      type="button"
                      onClick={() => {
                        if (doc.pageSize.orientation === orient) return;
                        commitDoc({
                          ...doc,
                          pageSize: {
                            ...doc.pageSize,
                            orientation: orient,
                            widthPt: doc.pageSize.heightPt,
                            heightPt: doc.pageSize.widthPt,
                          },
                        });
                      }}
                      className={`h-8 rounded-lg border capitalize ${
                        doc.pageSize.orientation === orient
                          ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)] font-semibold text-[var(--pc-accent)]'
                          : 'border-[var(--pc-divider)]'
                      }`}
                    >
                      {orient}
                    </button>
                  ))}
                </div>
              </div>

              <div>
                <span className="font-medium text-[var(--pc-text-secondary)]">Margin presets</span>
                <div className="mt-1 flex flex-wrap gap-1.5">
                  {(Object.keys(DOCX_MARGIN_PRESETS) as Array<'normal' | 'narrow' | 'wide'>).map((k) => (
                    <button
                      key={k}
                      type="button"
                      onClick={() => {
                        const m = DOCX_MARGIN_PRESETS[k];
                        commitDoc({
                          ...doc,
                          margins: {
                            topPt: m.topPt,
                            rightPt: m.rightPt,
                            bottomPt: m.bottomPt,
                            leftPt: m.leftPt,
                            headerPt: m.headerPt,
                            footerPt: m.footerPt,
                          },
                        });
                      }}
                      className="rounded-lg border border-[var(--pc-divider)] px-2.5 py-1 text-[11.5px] capitalize hover:bg-[var(--pc-surface-raised)]"
                    >
                      {k}
                    </button>
                  ))}
                </div>
              </div>

              <div className="grid grid-cols-2 gap-2">
                {(
                  [
                    ['topPt', 'Top (pt)'],
                    ['bottomPt', 'Bottom (pt)'],
                    ['leftPt', 'Left (pt)'],
                    ['rightPt', 'Right (pt)'],
                  ] as const
                ).map(([field, label]) => (
                  <label key={field}>
                    <span className="text-[11.5px] text-[var(--pc-text-secondary)]">{label}</span>
                    <input
                      type="number"
                      min={18}
                      max={180}
                      value={doc.margins[field]}
                      onChange={(e) => {
                        const v = Math.max(18, Math.min(180, Number(e.target.value) || 36));
                        commitDoc({ ...doc, margins: { ...doc.margins, [field]: v } });
                      }}
                      className="mt-0.5 h-8 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2"
                    />
                  </label>
                ))}
              </div>

              <label className="block">
                <span className="font-medium text-[var(--pc-text-secondary)]">Line spacing</span>
                <select
                  value={selectedParagraph?.lineSpacing ?? 1.2}
                  onChange={(e) =>
                    selectedParagraph &&
                    commitDoc(
                      applyParagraphFormatting(doc, selectedParagraph.id, {
                        lineSpacing: Number(e.target.value),
                      })
                    )
                  }
                  className="mt-1 h-8 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2"
                >
                  {[1.0, 1.15, 1.2, 1.35, 1.5, 2.0].map((v) => (
                    <option key={v} value={v}>
                      {v}×
                    </option>
                  ))}
                </select>
              </label>

              <div className="border-t border-[var(--pc-divider)] pt-3">
                <span className="font-medium text-[var(--pc-text-secondary)]">Footer page numbers</span>
                <label className="mt-1.5 flex items-center gap-2">
                  <input
                    type="checkbox"
                    checked={Boolean(doc.footer.showPageNumber)}
                    onChange={(e) =>
                      commitDoc({ ...doc, footer: { ...doc.footer, showPageNumber: e.target.checked } })
                    }
                  />
                  <span>Show page number in footer</span>
                </label>
                <label className="mt-1.5 flex items-center gap-2">
                  <input
                    type="checkbox"
                    checked={Boolean(doc.header.showPageNumber)}
                    onChange={(e) =>
                      commitDoc({ ...doc, header: { ...doc.header, showPageNumber: e.target.checked } })
                    }
                  />
                  <span>Show page number in header</span>
                </label>
              </div>
            </div>
          </aside>
        )}

        {/* Side Drawer: Version History */}
        {versionsOpen && !printPreview && (
          <aside className="no-print w-72 shrink-0 overflow-y-auto border-l border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4">
            <div className="flex items-center justify-between">
              <h2 className="text-[14px] font-semibold text-[var(--pc-label)]">Version History</h2>
              <button
                type="button"
                aria-label="Close version history"
                onClick={() => setVersionsOpen(false)}
                className="rounded-full p-1 hover:bg-[var(--pc-surface-raised)]"
              >
                <X size={16} />
              </button>
            </div>
            <button
              type="button"
              onClick={() => handleSaveCheckpoint(`Checkpoint ${versions.length + 1}`)}
              className="mt-3 flex h-9 w-full items-center justify-center gap-1.5 rounded-full bg-[var(--pc-accent-soft)] text-[12.5px] font-semibold text-[var(--pc-accent)] hover:opacity-90"
            >
              <Plus size={14} />
              Create checkpoint
            </button>
            <div className="mt-4 space-y-2">
              {versions.length === 0 ? (
                <p className="text-[12.5px] text-[var(--pc-text-secondary)]">
                  No checkpoints saved yet. Saving creates automatic checkpoints.
                </p>
              ) : (
                versions.map((ver) => (
                  <div
                    key={ver.id}
                    className="rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3"
                  >
                    <div className="text-[13px] font-semibold text-[var(--pc-label)]">{ver.label}</div>
                    <div className="mt-0.5 text-[11px] text-[var(--pc-text-secondary)]">
                      {new Date(ver.savedAt).toLocaleString()} · {ver.wordCount} words
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        commitDoc(cloneDocxDocument(ver.document));
                        onShowToast(`Restored “${ver.label}”`);
                      }}
                      className="mt-2 text-[12px] font-semibold text-[var(--pc-accent)] hover:underline"
                    >
                      Restore this version
                    </button>
                  </div>
                ))
              )}
            </div>
          </aside>
        )}
      </div>

      {/* Save DOCX Dialog (defaults to safe Copy, explicit confirm for Overwrite) */}
      {saveDialogOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-4"
          role="dialog"
          aria-modal="true"
          aria-label="Save DOCX"
        >
          <div className="w-full max-w-md rounded-3xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-6 shadow-2xl">
            <h2 className="text-[18px] font-semibold text-[var(--pc-label)]">Save &amp; Export Document</h2>
            <p className="mt-1 text-[13px] text-[var(--pc-text-secondary)]">
              Save a new .docx copy by default to keep your original file safe.
            </p>

            <div className="mt-4 space-y-2">
              <label className="flex cursor-pointer items-start gap-2.5 rounded-xl border border-[var(--pc-divider)] p-3">
                <input
                  type="radio"
                  name="saveMode"
                  checked={saveMode === 'copy'}
                  onChange={() => setSaveMode('copy')}
                  className="mt-1"
                />
                <div className="flex-1">
                  <div className="text-[13.5px] font-semibold text-[var(--pc-label)]">Save a copy (recommended)</div>
                  <input
                    type="text"
                    value={saveFileName}
                    onChange={(e) => setSaveFileName(e.target.value)}
                    disabled={saveMode !== 'copy'}
                    className="mt-1.5 h-9 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 text-[13px] disabled:opacity-50"
                  />
                </div>
              </label>

              <label className="flex cursor-pointer items-start gap-2.5 rounded-xl border border-[var(--pc-divider)] p-3">
                <input
                  type="radio"
                  name="saveMode"
                  checked={saveMode === 'overwrite'}
                  onChange={() => setSaveMode('overwrite')}
                  className="mt-1"
                />
                <div className="flex-1">
                  <div className="text-[13.5px] font-semibold text-[var(--pc-label)]">Overwrite original</div>
                  <p className="text-[12px] text-[var(--pc-text-secondary)]">
                    Replaces “{docMeta.name}” after validating the rebuilt archive.
                  </p>
                  {saveMode === 'overwrite' && (
                    <label className="mt-2 flex items-center gap-2 text-[12px] text-amber-800 dark:text-amber-300">
                      <input
                        type="checkbox"
                        checked={overwriteConfirmed}
                        onChange={(e) => setOverwriteConfirmed(e.target.checked)}
                      />
                      <span>I confirm replacing the source file</span>
                    </label>
                  )}
                </div>
              </label>
            </div>

            <div className="mt-4 flex flex-wrap gap-2 border-t border-[var(--pc-divider)] pt-4">
              <button
                type="button"
                onClick={() => void handleDownloadDocx()}
                disabled={busyAction !== null}
                className="flex h-9 items-center gap-1.5 rounded-full border border-[var(--pc-divider)] px-3 text-[12.5px] font-medium hover:bg-[var(--pc-surface-raised)]"
              >
                <Download size={14} />
                Download .docx
              </button>
              <button
                type="button"
                onClick={() => void handleExportPdf('library')}
                disabled={busyAction !== null}
                className="flex h-9 items-center gap-1.5 rounded-full border border-[var(--pc-divider)] px-3 text-[12.5px] font-medium hover:bg-[var(--pc-surface-raised)]"
              >
                <FileDown size={14} />
                Export PDF to library
              </button>
            </div>

            <div className="mt-5 flex items-center justify-end gap-2">
              <button
                type="button"
                onClick={() => setSaveDialogOpen(false)}
                className="h-10 rounded-full border border-[var(--pc-divider)] px-4 text-[13.5px] font-medium"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => void handleConfirmSave()}
                disabled={busyAction !== null || (saveMode === 'overwrite' && !overwriteConfirmed)}
                className="h-10 rounded-full bg-[var(--pc-button)] px-5 text-[13.5px] font-semibold text-white disabled:opacity-50"
              >
                {busyAction === 'save' ? 'Saving…' : 'Save DOCX'}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
