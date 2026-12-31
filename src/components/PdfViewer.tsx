import React, { useCallback, useEffect, useRef, useState } from 'react';
import {
  ArrowLeft,
  BookOpen,
  Check,
  ChevronDown,
  ChevronUp,
  Circle,
  Crop,
  Download,
  EllipsisVertical,
  FileArchive,
  FileOutput,
  Highlighter,
  LayoutGrid,
  MessageSquare,
  MessageSquarePlus,
  Minus,
  Moon,
  Pause,
  Pencil,
  Play,
  Plus,
  Printer,
  Redo2,
  Search,
  Share2,
  Signature,
  Square,
  Strikethrough,
  Sun,
  Trash2,
  Type,
  Underline,
  Undo2,
  Volume2,
  VolumeOff,
  X,
} from 'lucide-react';
import type { PDFDocumentProxy } from 'pdfjs-dist';
import type {
  AppPreferences,
  CommentNote,
  DocAnnotations,
  FillSignItem,
  HighlightMark,
  InkStroke,
  StoredDocMeta,
  ViewerTool,
} from '../types';
import {
  type PdfSearchHit,
  downloadBytes,
  exportPdfWithAnnotations,
  extractPdfTexts,
  openPdfJsDoc,
  searchPdfText,
} from '../lib/pdfEngine';
import { createId, EMPTY_ANNOTATIONS, loadDocAnnotations, loadDocBytes, saveDocAnnotations } from '../lib/storage';
import { SignatureModal } from './SignatureModal';

const DRAW_COLORS = ['#147AF3', '#D7373F', '#18864B', '#F2A93B', '#111111'];
const HIGHLIGHT_COLORS = ['#FFE066', '#8CE99A', '#74C0FC', '#FFA8A8'];

interface PdfViewerProps {
  doc: StoredDocMeta;
  initialTool?: ViewerTool;
  initialReadAloud?: boolean;
  prefs: AppPreferences;
  onUpdatePrefs: (patch: Partial<AppPreferences>) => void;
  onClose: () => void;
  onOpenOrganize: () => void;
  onOpenCrop: (currentPage: number) => void;
  onOpenCompress: () => void;
  onOpenExport: () => void;
  onShowToast: (msg: string) => void;
  refreshToken: number;
}

interface PdfPageFrameProps {
  pdfDoc: PDFDocumentProxy;
  pageIndex: number;
  zoom: number;
  nightMode: boolean;
  tool: ViewerTool;
  drawColor: string;
  drawWidth: number;
  highlightColor: string;
  fillSignKind: 'text' | 'check' | 'cross' | 'dot' | 'signature';
  savedSignature: string | null;
  annotations: DocAnnotations;
  onAddInk: (stroke: InkStroke) => void;
  onAddMarkup: (mark: HighlightMark) => void;
  onTapPage: (page: number, x: number, y: number) => void;
  onSelectComment: (c: CommentNote) => void;
  onDeleteItem: (kind: 'ink' | 'markup' | 'text' | 'fillSign', id: string) => void;
  onVisible: (pageIndex: number) => void;
}

function PdfPageFrame({
  pdfDoc,
  pageIndex,
  zoom,
  nightMode,
  tool,
  drawColor,
  drawWidth,
  highlightColor,
  annotations,
  onAddInk,
  onAddMarkup,
  onTapPage,
  onSelectComment,
  onDeleteItem,
  onVisible,
}: PdfPageFrameProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [size, setSize] = useState<{ w: number; h: number }>({ w: 612 * zoom, h: 792 * zoom });
  const [draftPoints, setDraftPoints] = useState<Array<{ x: number; y: number }>>([]);
  const [draftRect, setDraftRect] = useState<{ x0: number; y0: number; x1: number; y1: number } | null>(null);
  const activePointerRef = useRef<number | null>(null);

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const obs = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting && e.intersectionRatio >= 0.35)) {
          onVisible(pageIndex);
        }
      },
      { threshold: [0.35, 0.6] }
    );
    obs.observe(el);
    return () => obs.disconnect();
  }, [pageIndex, onVisible]);

  useEffect(() => {
    let cancelled = false;
    let renderTask: { cancel: () => void; promise: Promise<void> } | null = null;

    (async () => {
      try {
        const page = await pdfDoc.getPage(pageIndex + 1);
        if (cancelled) return;
        const baseViewport = page.getViewport({ scale: 1 });
        // Fit comfortably inside desktop/mobile viewport width
        const maxDisplayW = Math.min(window.innerWidth - 32, 820);
        const fitScale = maxDisplayW / Math.max(1, baseViewport.width);
        const displayScale = fitScale * zoom;
        const vp = page.getViewport({ scale: displayScale });
        const dpr = Math.min(window.devicePixelRatio || 1, 2);

        setSize({ w: vp.width, h: vp.height });

        const canvas = canvasRef.current;
        if (!canvas) return;
        canvas.width = Math.max(1, Math.round(vp.width * dpr));
        canvas.height = Math.max(1, Math.round(vp.height * dpr));
        const ctx = canvas.getContext('2d');
        if (!ctx) return;
        ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
        ctx.fillStyle = '#ffffff';
        ctx.fillRect(0, 0, vp.width, vp.height);

        renderTask = page.render({ canvasContext: ctx, viewport: vp });
        await renderTask.promise;
      } catch {
        // Render cancelled during fast zoom/unmount
      }
    })();

    return () => {
      cancelled = true;
      try {
        renderTask?.cancel();
      } catch {
        // ignore
      }
    };
  }, [pdfDoc, pageIndex, zoom]);

  const toNorm = (e: React.PointerEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    return {
      x: Math.max(0, Math.min(1, (e.clientX - rect.left) / Math.max(1, rect.width))),
      y: Math.max(0, Math.min(1, (e.clientY - rect.top) / Math.max(1, rect.height))),
    };
  };

  const pageInks = annotations.inks.filter((i) => i.page === pageIndex);
  const pageMarkups = annotations.markups.filter((m) => m.page === pageIndex);
  const pageComments = annotations.comments.filter((c) => c.page === pageIndex);
  const pageTexts = annotations.texts.filter((t) => t.page === pageIndex);
  const pageFillSigns = annotations.fillSigns.filter((f) => f.page === pageIndex);

  const isDrawing = tool === 'draw';
  const isMarkup = tool === 'highlight' || tool === 'underline' || tool === 'strike';
  const isTapTool = tool === 'comment' || tool === 'text' || tool === 'fillSign';

  return (
    <div
      ref={containerRef}
      className="relative mx-auto my-3 shrink-0 bg-white shadow-md"
      style={{
        width: size.w,
        height: size.h,
        border: '1px solid var(--pc-page-edge)',
      }}
    >
      <canvas
        ref={canvasRef}
        className="block h-full w-full"
        style={nightMode ? { filter: 'invert(0.9) hue-rotate(180deg)' } : undefined}
      />

      {/* Rendered Markups */}
      <div className="pointer-events-none absolute inset-0 overflow-hidden">
        {pageMarkups.map((m) => (
          <div
            key={m.id}
            style={{
              position: 'absolute',
              left: `${m.x * 100}%`,
              top: `${m.y * 100}%`,
              width: `${m.w * 100}%`,
              height: `${m.h * 100}%`,
              backgroundColor: m.kind === 'highlight' ? m.color : 'transparent',
              opacity: m.opacity,
              borderBottom: m.kind === 'underline' ? `2.5px solid ${m.color}` : undefined,
            }}
          >
            {m.kind === 'strike' && (
              <div
                className="w-full"
                style={{
                  position: 'absolute',
                  top: '50%',
                  height: 2.5,
                  backgroundColor: m.color,
                }}
              />
            )}
          </div>
        ))}
      </div>

      {/* Rendered Ink SVG */}
      <svg
        viewBox="0 0 100 100"
        preserveAspectRatio="none"
        className="pointer-events-none absolute inset-0 h-full w-full"
      >
        {pageInks.map((ink) => (
          <polyline
            key={ink.id}
            fill="none"
            stroke={ink.color}
            strokeOpacity={ink.opacity}
            strokeWidth={Math.max(0.25, ink.width * 0.16)}
            strokeLinecap="round"
            strokeLinejoin="round"
            points={ink.points.map((p) => `${p.x * 100},${p.y * 100}`).join(' ')}
          />
        ))}
        {draftPoints.length > 1 && (
          <polyline
            fill="none"
            stroke={drawColor}
            strokeOpacity={0.85}
            strokeWidth={Math.max(0.25, drawWidth * 0.16)}
            strokeLinecap="round"
            strokeLinejoin="round"
            points={draftPoints.map((p) => `${p.x * 100},${p.y * 100}`).join(' ')}
          />
        )}
      </svg>

      {/* Draft markup preview */}
      {draftRect && (
        <div
          className="pointer-events-none absolute"
          style={{
            left: `${Math.min(draftRect.x0, draftRect.x1) * 100}%`,
            top: `${Math.min(draftRect.y0, draftRect.y1) * 100}%`,
            width: `${Math.abs(draftRect.x1 - draftRect.x0) * 100}%`,
            height: `${Math.abs(draftRect.y1 - draftRect.y0) * 100}%`,
            backgroundColor: tool === 'highlight' ? highlightColor : 'transparent',
            opacity: tool === 'highlight' ? 0.38 : 1,
            borderBottom: tool === 'underline' ? `2.5px solid ${highlightColor}` : undefined,
            borderTop: tool === 'strike' ? `2.5px solid ${highlightColor}` : undefined,
          }}
        />
      )}

      {/* Text annotations */}
      {pageTexts.map((t) => (
        <div
          key={t.id}
          className="group absolute leading-tight whitespace-pre-wrap"
          style={{
            left: `${t.x * 100}%`,
            top: `${t.y * 100}%`,
            color: t.color,
            fontSize: Math.max(10, t.fontSize * (size.w / 612)),
          }}
        >
          {t.text}
          {tool === 'text' && (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                onDeleteItem('text', t.id);
              }}
              className="ml-1 inline-flex h-4 w-4 items-center justify-center rounded-full bg-red-600 text-[10px] text-white opacity-0 group-hover:opacity-100"
              aria-label="Delete text"
            >
              ×
            </button>
          )}
        </div>
      ))}

      {/* Fill & Sign items */}
      {pageFillSigns.map((fs) => (
        <div
          key={fs.id}
          className="group absolute"
          style={{
            left: `${fs.x * 100}%`,
            top: `${fs.y * 100}%`,
            width: fs.kind === 'signature' ? `${(fs.width ?? 0.24) * 100}%` : undefined,
          }}
        >
          {fs.kind === 'signature' ? (
            <img src={fs.value} alt="Signature" className="w-full select-none" />
          ) : fs.kind === 'check' ? (
            <Check size={Math.max(14, size.w * 0.032)} color={fs.color} strokeWidth={3} />
          ) : fs.kind === 'cross' ? (
            <X size={Math.max(14, size.w * 0.03)} color={fs.color} strokeWidth={3} />
          ) : fs.kind === 'dot' ? (
            <Circle size={Math.max(10, size.w * 0.02)} fill={fs.color} color={fs.color} />
          ) : (
            <span
              className="whitespace-nowrap"
              style={{
                color: fs.color,
                fontSize: Math.max(10, (fs.fontSize ?? 13) * (size.w / 612)),
              }}
            >
              {fs.value}
            </span>
          )}
          {tool === 'fillSign' && (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                onDeleteItem('fillSign', fs.id);
              }}
              className="absolute -top-2 -right-2 flex h-4 w-4 items-center justify-center rounded-full bg-red-600 text-[10px] text-white opacity-0 group-hover:opacity-100"
              aria-label="Remove item"
            >
              ×
            </button>
          )}
        </div>
      ))}

      {/* Comment pins */}
      {pageComments.map((c) => (
        <button
          key={c.id}
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            onSelectComment(c);
          }}
          className="absolute z-10 flex h-7 w-7 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full border border-amber-700/40 bg-[#F2A93B] text-amber-950 shadow transition-transform hover:scale-110"
          style={{ left: `${c.x * 100}%`, top: `${c.y * 100}%` }}
          aria-label="Open comment"
        >
          <MessageSquare size={14} className="fill-current" />
        </button>
      ))}

      {/* Interactive gesture layer when tool active */}
      {(isDrawing || isMarkup || isTapTool) && (
        <div
          className="absolute inset-0 z-[5] touch-none"
          style={{ cursor: isDrawing || isMarkup ? 'crosshair' : 'copy' }}
          onPointerDown={(e) => {
            const p = toNorm(e);
            activePointerRef.current = e.pointerId;
            e.currentTarget.setPointerCapture(e.pointerId);
            if (isDrawing) {
              setDraftPoints([p]);
            } else if (isMarkup) {
              setDraftRect({ x0: p.x, y0: p.y, x1: p.x, y1: p.y });
            } else if (isTapTool) {
              onTapPage(pageIndex, p.x, p.y);
            }
          }}
          onPointerMove={(e) => {
            if (activePointerRef.current !== e.pointerId) return;
            const p = toNorm(e);
            if (isDrawing) {
              setDraftPoints((prev) => [...prev, p]);
            } else if (isMarkup) {
              setDraftRect((prev) => (prev ? { ...prev, x1: p.x, y1: p.y } : null));
            }
          }}
          onPointerUp={(e) => {
            if (activePointerRef.current !== e.pointerId) return;
            activePointerRef.current = null;
            if (isDrawing && draftPoints.length >= 2) {
              onAddInk({
                id: createId(),
                page: pageIndex,
                points: draftPoints,
                color: drawColor,
                width: drawWidth,
                opacity: 0.9,
              });
            } else if (isMarkup && draftRect) {
              const x = Math.min(draftRect.x0, draftRect.x1);
              const y = Math.min(draftRect.y0, draftRect.y1);
              const w = Math.abs(draftRect.x1 - draftRect.x0);
              const h = Math.max(0.015, Math.abs(draftRect.y1 - draftRect.y0));
              if (w > 0.01) {
                onAddMarkup({
                  id: createId(),
                  page: pageIndex,
                  kind: tool as 'highlight' | 'underline' | 'strike',
                  x,
                  y,
                  w,
                  h,
                  color: highlightColor,
                  opacity: tool === 'highlight' ? 0.38 : 0.95,
                });
              }
            }
            setDraftPoints([]);
            setDraftRect(null);
          }}
          onPointerCancel={() => {
            activePointerRef.current = null;
            setDraftPoints([]);
            setDraftRect(null);
          }}
        />
      )}

      {/* Subtle page number pill */}
      <div className="pointer-events-none absolute right-2 bottom-2 rounded bg-black/45 px-1.5 py-0.5 text-[10px] font-medium text-white">
        {pageIndex + 1}
      </div>
    </div>
  );
}

export function PdfViewer({
  doc,
  initialTool = 'none',
  initialReadAloud = false,
  prefs,
  onUpdatePrefs,
  onClose,
  onOpenOrganize,
  onOpenCrop,
  onOpenCompress,
  onOpenExport,
  onShowToast,
  refreshToken,
}: PdfViewerProps) {
  const [pdfDoc, setPdfDoc] = useState<PDFDocumentProxy | null>(null);
  const [rawBytes, setRawBytes] = useState<Uint8Array | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);

  const [annotations, setAnnotations] = useState<DocAnnotations>(EMPTY_ANNOTATIONS);
  const [undoStack, setUndoStack] = useState<DocAnnotations[]>([]);
  const [redoStack, setRedoStack] = useState<DocAnnotations[]>([]);

  const [tool, setTool] = useState<ViewerTool>(initialTool);
  const [currentPage, setCurrentPage] = useState(0);
  const [zoom, setZoom] = useState(1);
  const [moreOpen, setMoreOpen] = useState(false);
  const [readingMode, setReadingMode] = useState(false);
  const [readingTexts, setReadingTexts] = useState<string[]>([]);

  // Tool preferences
  const [drawColor, setDrawColor] = useState(DRAW_COLORS[0]);
  const [drawWidth, setDrawWidth] = useState(3.5);
  const [highlightColor, setHighlightColor] = useState(HIGHLIGHT_COLORS[0]);
  const [fillSignKind, setFillSignKind] = useState<'text' | 'check' | 'cross' | 'dot' | 'signature'>('signature');
  const [signatureModalOpen, setSignatureModalOpen] = useState(false);

  // Search state
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchQuery, setSearchQuery] = useState('');
  const [searchHits, setSearchHits] = useState<PdfSearchHit[]>([]);
  const [searchIdx, setSearchIdx] = useState(0);

  // Read aloud state
  const [readingAloud, setReadingAloud] = useState(false);
  const [readPaused, setReadPaused] = useState(false);
  const [readRate, setReadRate] = useState(1);

  // Prompts & panels
  const [notePrompt, setNotePrompt] = useState<{ page: number; x: number; y: number } | null>(null);
  const [noteDraft, setNoteDraft] = useState('');
  const [textPrompt, setTextPrompt] = useState<{ page: number; x: number; y: number; fillSign?: boolean } | null>(null);
  const [textDraft, setTextDraft] = useState('');
  const [activeComment, setActiveComment] = useState<CommentNote | null>(null);
  const [replyDraft, setReplyDraft] = useState('');
  const [commentsPanelOpen, setCommentsPanelOpen] = useState(false);

  const pageRefs = useRef<Array<HTMLDivElement | null>>([]);
  const hasAutoReadRef = useRef(false);

  // Load PDF bytes + annotations
  useEffect(() => {
    let active = true;
    let loadedProxy: PDFDocumentProxy | null = null;
    setLoading(true);
    setLoadError(null);

    (async () => {
      try {
        const [bytes, savedAnnots] = await Promise.all([
          loadDocBytes(doc.id),
          loadDocAnnotations(doc.id),
        ]);
        if (!active) return;
        if (!bytes) {
          setLoadError('The file could not be loaded from browser storage.');
          setLoading(false);
          return;
        }
        const proxy = await openPdfJsDoc(bytes);
        if (!active) {
          await proxy.destroy();
          return;
        }
        loadedProxy = proxy;
        setRawBytes(bytes);
        setPdfDoc(proxy);
        setAnnotations(savedAnnots);
        setUndoStack([]);
        setRedoStack([]);
        setCurrentPage((p) => Math.min(p, Math.max(0, proxy.numPages - 1)));
      } catch (e) {
        if (active) setLoadError(e instanceof Error ? e.message : 'Unable to open PDF.');
      } finally {
        if (active) setLoading(false);
      }
    })();

    return () => {
      active = false;
      loadedProxy?.destroy().catch(() => {});
    };
  }, [doc.id, refreshToken]);

  // Stop speech on unmount
  useEffect(() => {
    return () => {
      if (typeof window !== 'undefined' && 'speechSynthesis' in window) {
        window.speechSynthesis.cancel();
      }
    };
  }, []);

  const commitAnnotations = useCallback(
    (updater: (prev: DocAnnotations) => DocAnnotations) => {
      setAnnotations((prev) => {
        const next = updater(prev);
        setUndoStack((s) => [...s.slice(-30), prev]);
        setRedoStack([]);
        saveDocAnnotations(doc.id, next).catch(() => {});
        return next;
      });
    },
    [doc.id]
  );

  const handleUndo = () => {
    if (undoStack.length === 0) return;
    const prev = undoStack[undoStack.length - 1];
    setUndoStack((s) => s.slice(0, -1));
    setRedoStack((r) => [...r, annotations]);
    setAnnotations(prev);
    saveDocAnnotations(doc.id, prev).catch(() => {});
  };

  const handleRedo = () => {
    if (redoStack.length === 0) return;
    const next = redoStack[redoStack.length - 1];
    setRedoStack((r) => r.slice(0, -1));
    setUndoStack((u) => [...u, annotations]);
    setAnnotations(next);
    saveDocAnnotations(doc.id, next).catch(() => {});
  };

  const jumpToPage = useCallback((pageIdx: number) => {
    setCurrentPage(pageIdx);
    setTimeout(() => {
      pageRefs.current[pageIdx]?.scrollIntoView({ behavior: 'smooth', block: 'start' });
    }, 30);
  }, []);

  // Read aloud controller
  const startReadAloud = useCallback(async () => {
    if (!rawBytes || !('speechSynthesis' in window)) {
      onShowToast('Read aloud is not supported in this browser.');
      return;
    }
    window.speechSynthesis.cancel();
    let texts = readingTexts;
    if (texts.length === 0) {
      texts = await extractPdfTexts(rawBytes);
      setReadingTexts(texts);
    }
    const content = texts.slice(currentPage).join('\n\n').trim();
    if (!content) {
      onShowToast('No readable text found in this document.');
      return;
    }
    const utter = new SpeechSynthesisUtterance(content.slice(0, 12000));
    utter.rate = readRate;
    utter.onend = () => {
      setReadingAloud(false);
      setReadPaused(false);
    };
    utter.onerror = () => {
      setReadingAloud(false);
      setReadPaused(false);
    };
    setReadingAloud(true);
    setReadPaused(false);
    window.speechSynthesis.speak(utter);
  }, [rawBytes, readingTexts, currentPage, readRate, onShowToast]);

  const stopReadAloud = () => {
    if ('speechSynthesis' in window) window.speechSynthesis.cancel();
    setReadingAloud(false);
    setReadPaused(false);
  };

  useEffect(() => {
    if (initialReadAloud && rawBytes && !hasAutoReadRef.current) {
      hasAutoReadRef.current = true;
      startReadAloud();
    }
  }, [initialReadAloud, rawBytes, startReadAloud]);

  // Reading mode loader
  useEffect(() => {
    if (!readingMode || !rawBytes || readingTexts.length > 0) return;
    extractPdfTexts(rawBytes).then(setReadingTexts).catch(() => {});
  }, [readingMode, rawBytes, readingTexts.length]);

  const handleSearch = async () => {
    if (!rawBytes || !searchQuery.trim()) {
      setSearchHits([]);
      return;
    }
    const hits = await searchPdfText(rawBytes, searchQuery);
    setSearchHits(hits);
    setSearchIdx(0);
    if (hits.length > 0) {
      jumpToPage(hits[0].page);
    } else {
      onShowToast('No matches found.');
    }
  };

  const stepSearch = (dir: -1 | 1) => {
    if (searchHits.length === 0) return;
    const next = (searchIdx + dir + searchHits.length) % searchHits.length;
    setSearchIdx(next);
    jumpToPage(searchHits[next].page);
  };

  const handleDownloadAnnotated = async () => {
    if (!rawBytes) return;
    try {
      const out = await exportPdfWithAnnotations(rawBytes, annotations);
      downloadBytes(out, doc.name);
      onShowToast('Downloaded PDF');
    } catch {
      onShowToast('Could not export PDF.');
    }
  };

  const handleShare = async () => {
    if (!rawBytes) return;
    try {
      const out = await exportPdfWithAnnotations(rawBytes, annotations);
      const file = new File([out.slice().buffer], doc.name, { type: 'application/pdf' });
      if (navigator.canShare && navigator.canShare({ files: [file] })) {
        await navigator.share({ files: [file], title: doc.name });
      } else {
        downloadBytes(out, doc.name);
        onShowToast('Downloaded PDF');
      }
    } catch {
      // User cancelled share
    }
  };

  const handleTapPage = (page: number, x: number, y: number) => {
    if (tool === 'comment') {
      setNoteDraft('');
      setNotePrompt({ page, x, y });
    } else if (tool === 'text') {
      setTextDraft('');
      setTextPrompt({ page, x, y, fillSign: false });
    } else if (tool === 'fillSign') {
      if (fillSignKind === 'text') {
        setTextDraft('');
        setTextPrompt({ page, x, y, fillSign: true });
      } else if (fillSignKind === 'signature') {
        if (!prefs.savedSignatureDataUrl) {
          setSignatureModalOpen(true);
          return;
        }
        const item: FillSignItem = {
          id: createId(),
          page,
          kind: 'signature',
          x: Math.max(0, x - 0.12),
          y: Math.max(0, y - 0.04),
          value: prefs.savedSignatureDataUrl,
          width: 0.24,
          height: 0.08,
          color: '#111111',
        };
        commitAnnotations((p) => ({ ...p, fillSigns: [...p.fillSigns, item] }));
      } else {
        const item: FillSignItem = {
          id: createId(),
          page,
          kind: fillSignKind,
          x,
          y,
          value: fillSignKind,
          color: '#111111',
        };
        commitAnnotations((p) => ({ ...p, fillSigns: [...p.fillSigns, item] }));
      }
    }
  };

  const handleVisible = useCallback((idx: number) => {
    setCurrentPage(idx);
  }, []);

  const toolActive = tool !== 'none';
  const pageCount = pdfDoc?.numPages ?? doc.pageCount ?? 0;

  return (
    <div className="flex h-full w-full flex-col bg-[var(--pc-desk)]">
      {/* Top Bar */}
      {searchOpen ? (
        <header className="no-print flex h-[57px] shrink-0 items-center border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-1">
          <button
            type="button"
            onClick={() => {
              setSearchOpen(false);
              setSearchQuery('');
              setSearchHits([]);
            }}
            className="flex h-11 w-12 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
            aria-label="Close search"
          >
            <ArrowLeft size={23} />
          </button>
          <form
            onSubmit={(e) => {
              e.preventDefault();
              handleSearch();
            }}
            className="mx-2 flex flex-1 items-center border-b border-[var(--pc-text-secondary)]"
          >
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="Find in document"
              autoFocus
              className="h-9 flex-1 bg-transparent text-[16px] text-[var(--pc-text)] focus:outline-none"
            />
            {searchQuery && (
              <button
                type="button"
                onClick={() => {
                  setSearchQuery('');
                  setSearchHits([]);
                }}
                className="p-1 text-[var(--pc-text-secondary)]"
                aria-label="Clear"
              >
                <X size={16} />
              </button>
            )}
          </form>
          {prefs.showHitCount && searchHits.length > 0 && (
            <span className="mr-1 text-[12px] font-medium text-[var(--pc-text-secondary)]">
              {searchIdx + 1} of {searchHits.length}
            </span>
          )}
          <button
            type="button"
            disabled={searchHits.length === 0}
            onClick={() => stepSearch(-1)}
            className="flex h-10 w-10 items-center justify-center rounded-full text-[var(--pc-icon)] disabled:opacity-30"
            aria-label="Previous match"
          >
            <ChevronUp size={20} />
          </button>
          <button
            type="button"
            disabled={searchHits.length === 0}
            onClick={() => stepSearch(1)}
            className="flex h-10 w-10 items-center justify-center rounded-full text-[var(--pc-icon)] disabled:opacity-30"
            aria-label="Next match"
          >
            <ChevronDown size={20} />
          </button>
        </header>
      ) : (
        <header className="no-print flex h-[57px] shrink-0 items-center border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-1">
          <button
            type="button"
            onClick={() => (toolActive ? setTool('none') : onClose())}
            className="flex h-11 w-12 items-center justify-center rounded-full hover:bg-[var(--pc-pressed)]"
            aria-label={toolActive ? 'Done' : 'Back'}
          >
            {toolActive ? (
              <Check size={24} style={{ color: 'var(--pc-tool-accent)' }} />
            ) : (
              <ArrowLeft size={23} className="text-[var(--pc-icon)]" />
            )}
          </button>

          {!toolActive && (
            <>
              <div className="mx-1 h-6 w-px bg-[var(--pc-divider)]" />
              <button
                type="button"
                role="switch"
                aria-checked={readingAloud}
                aria-label="Read aloud"
                onClick={() => (readingAloud ? stopReadAloud() : startReadAloud())}
                className="ml-2 flex h-7 w-14 shrink-0 items-center rounded-full p-0.5 transition-colors"
                style={{
                  backgroundColor: readingAloud ? 'var(--pc-switch-on)' : 'var(--pc-switch-off)',
                }}
              >
                <span
                  className="flex h-6 w-8 items-center justify-center rounded-full bg-white shadow transition-transform"
                  style={{ transform: readingAloud ? 'translateX(20px)' : 'translateX(0)' }}
                >
                  {readingAloud ? (
                    <Volume2 size={14} className="text-[#222]" />
                  ) : (
                    <VolumeOff size={14} className="text-[#222]" />
                  )}
                </span>
              </button>
            </>
          )}

          <div className="mx-3 min-w-0 flex-1 truncate text-[14px] font-medium text-[var(--pc-text)]">
            {toolActive ? (
              <span className="capitalize">{tool === 'fillSign' ? 'Fill & Sign' : tool}</span>
            ) : (
              <span className="hidden sm:inline">{doc.name.replace(/\.pdf$/i, '')}</span>
            )}
          </div>

          {(toolActive || undoStack.length > 0 || redoStack.length > 0) && (
            <>
              <button
                type="button"
                disabled={undoStack.length === 0}
                onClick={handleUndo}
                className="flex h-10 w-10 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)] disabled:opacity-30"
                aria-label="Undo"
              >
                <Undo2 size={20} />
              </button>
              <button
                type="button"
                disabled={redoStack.length === 0}
                onClick={handleRedo}
                className="flex h-10 w-10 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)] disabled:opacity-30"
                aria-label="Redo"
              >
                <Redo2 size={20} />
              </button>
            </>
          )}

          <button
            type="button"
            onClick={() => setSearchOpen(true)}
            className="flex h-10 w-10 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
            aria-label="Find in document"
          >
            <Search size={20} />
          </button>
          <button
            type="button"
            onClick={handleShare}
            className="flex h-10 w-10 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
            aria-label="Share"
          >
            <Share2 size={20} />
          </button>
          <div className="relative">
            <button
              type="button"
              onClick={() => setMoreOpen((v) => !v)}
              className="flex h-10 w-10 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
              aria-label="More options"
            >
              <EllipsisVertical size={20} />
            </button>
            {moreOpen && (
              <>
                <div className="fixed inset-0 z-30" onClick={() => setMoreOpen(false)} />
                <div className="absolute right-1 z-40 mt-1 w-56 rounded-[12px] border border-[var(--pc-divider)] bg-[var(--pc-menu)] py-1.5 shadow-xl">
                  {[
                    {
                      label: readingMode ? 'Page view' : 'Reading mode',
                      Icon: BookOpen,
                      onClick: () => setReadingMode((v) => !v),
                    },
                    {
                      label: prefs.nightModePdf ? 'Day mode pages' : 'Night mode pages',
                      Icon: prefs.nightModePdf ? Sun : Moon,
                      onClick: () => onUpdatePrefs({ nightModePdf: !prefs.nightModePdf }),
                    },
                    {
                      label: prefs.continuousScroll ? 'Single page view' : 'Continuous scroll',
                      Icon: Square,
                      onClick: () => onUpdatePrefs({ continuousScroll: !prefs.continuousScroll }),
                    },
                    {
                      label: `Comments (${annotations.comments.length})`,
                      Icon: MessageSquare,
                      onClick: () => setCommentsPanelOpen(true),
                    },
                    { label: 'Organize pages', Icon: LayoutGrid, onClick: onOpenOrganize },
                    { label: 'Crop pages', Icon: Crop, onClick: () => onOpenCrop(currentPage) },
                    { label: 'Compress PDF', Icon: FileArchive, onClick: onOpenCompress },
                    { label: 'Export PDF', Icon: FileOutput, onClick: onOpenExport },
                    { label: 'Download PDF', Icon: Download, onClick: handleDownloadAnnotated },
                    { label: 'Print', Icon: Printer, onClick: () => window.print() },
                  ].map(({ label, Icon, onClick }) => (
                    <button
                      key={label}
                      type="button"
                      onClick={() => {
                        setMoreOpen(false);
                        onClick();
                      }}
                      className="flex w-full items-center gap-3 px-4 py-2.5 text-left text-[14px] text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                    >
                      <Icon size={17} className="text-[var(--pc-icon)]" />
                      <span>{label}</span>
                    </button>
                  ))}
                </div>
              </>
            )}
          </div>
        </header>
      )}

      {/* Search snippet bar */}
      {searchOpen && searchHits.length > 0 && (
        <div className="no-print border-b border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-4 py-1.5 text-[12px] text-[var(--pc-text-secondary)]">
          <span className="font-semibold text-[var(--pc-text)]">Page {searchHits[searchIdx].page + 1}:</span>{' '}
          {searchHits[searchIdx].snippet}
        </div>
      )}

      {/* Read Aloud bar */}
      {readingAloud && (
        <div className="no-print flex items-center justify-between border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 py-2">
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => {
                if (!('speechSynthesis' in window)) return;
                if (readPaused) {
                  window.speechSynthesis.resume();
                  setReadPaused(false);
                } else {
                  window.speechSynthesis.pause();
                  setReadPaused(true);
                }
              }}
              className="flex h-8 w-8 items-center justify-center rounded-full bg-[var(--pc-button)] text-white"
              aria-label={readPaused ? 'Resume' : 'Pause'}
            >
              {readPaused ? <Play size={15} /> : <Pause size={15} />}
            </button>
            <span className="text-[13px] font-medium text-[var(--pc-text)]">
              {readPaused ? 'Paused' : `Reading from page ${currentPage + 1}`}
            </span>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => setReadRate((r) => (r >= 1.5 ? 0.75 : Number((r + 0.25).toFixed(2))))}
              className="rounded-full bg-[var(--pc-surface-raised)] px-2.5 py-1 text-[12px] font-semibold text-[var(--pc-text)]"
            >
              {readRate}x
            </button>
            <button
              type="button"
              onClick={stopReadAloud}
              className="rounded-full px-2 py-1 text-[12px] font-medium text-[var(--pc-red)]"
            >
              Stop
            </button>
          </div>
        </div>
      )}

      {/* Active Tool Sub-Toolbar */}
      {toolActive && (
        <div className="no-print flex items-center justify-center gap-3 overflow-x-auto border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2">
          {tool === 'draw' && (
            <>
              <div className="flex items-center gap-1.5">
                {DRAW_COLORS.map((c) => (
                  <button
                    key={c}
                    type="button"
                    onClick={() => setDrawColor(c)}
                    className="h-6 w-6 rounded-full border-2"
                    style={{
                      backgroundColor: c,
                      borderColor: drawColor === c ? 'var(--pc-tool-accent)' : 'transparent',
                    }}
                    aria-label={`Ink color ${c}`}
                  />
                ))}
              </div>
              <div className="h-5 w-px bg-[var(--pc-divider)]" />
              <input
                type="range"
                min={1.5}
                max={10}
                step={0.5}
                value={drawWidth}
                onChange={(e) => setDrawWidth(Number(e.target.value))}
                className="w-24 accent-[#0265dc]"
                aria-label="Stroke width"
              />
            </>
          )}
          {(tool === 'highlight' || tool === 'underline' || tool === 'strike') && (
            <>
              <div className="flex items-center gap-1">
                {(
                  [
                    ['highlight', Highlighter],
                    ['underline', Underline],
                    ['strike', Strikethrough],
                  ] as const
                ).map(([k, Icon]) => (
                  <button
                    key={k}
                    type="button"
                    onClick={() => setTool(k)}
                    className="flex h-8 w-8 items-center justify-center rounded-[6px]"
                    style={{
                      backgroundColor: tool === k ? 'var(--pc-pressed)' : 'transparent',
                      color: tool === k ? 'var(--pc-tool-accent)' : 'var(--pc-icon)',
                    }}
                  >
                    <Icon size={17} />
                  </button>
                ))}
              </div>
              <div className="h-5 w-px bg-[var(--pc-divider)]" />
              <div className="flex items-center gap-1.5">
                {HIGHLIGHT_COLORS.map((c) => (
                  <button
                    key={c}
                    type="button"
                    onClick={() => setHighlightColor(c)}
                    className="h-6 w-6 rounded-full border-2"
                    style={{
                      backgroundColor: c,
                      borderColor: highlightColor === c ? 'var(--pc-tool-accent)' : 'transparent',
                    }}
                  />
                ))}
              </div>
              <span className="hidden text-[12px] text-[var(--pc-text-secondary)] sm:inline">
                Drag over the page to mark
              </span>
            </>
          )}
          {tool === 'comment' && (
            <span className="text-[13px] text-[var(--pc-text-secondary)]">
              Tap anywhere on a page to add a comment note
            </span>
          )}
          {tool === 'text' && (
            <>
              <div className="flex items-center gap-1.5">
                {DRAW_COLORS.map((c) => (
                  <button
                    key={c}
                    type="button"
                    onClick={() => setDrawColor(c)}
                    className="h-6 w-6 rounded-full border-2"
                    style={{
                      backgroundColor: c,
                      borderColor: drawColor === c ? 'var(--pc-tool-accent)' : 'transparent',
                    }}
                  />
                ))}
              </div>
              <span className="text-[12px] text-[var(--pc-text-secondary)]">Tap page to add text</span>
            </>
          )}
          {tool === 'fillSign' && (
            <div className="flex items-center gap-2">
              {(
                [
                  ['signature', 'Sign', Signature],
                  ['text', 'Abc', Type],
                  ['check', 'Check', Check],
                  ['cross', 'X', X],
                  ['dot', 'Dot', Circle],
                ] as const
              ).map(([k, label, Icon]) => (
                <button
                  key={k}
                  type="button"
                  onClick={() => {
                    setFillSignKind(k);
                    if (k === 'signature' && !prefs.savedSignatureDataUrl) {
                      setSignatureModalOpen(true);
                    }
                  }}
                  className="flex items-center gap-1 rounded-[8px] px-2.5 py-1.5 text-[13px] font-medium"
                  style={{
                    backgroundColor: fillSignKind === k ? 'var(--pc-pressed)' : 'transparent',
                    color: fillSignKind === k ? 'var(--pc-tool-accent)' : 'var(--pc-text)',
                  }}
                >
                  <Icon size={15} />
                  <span>{label}</span>
                </button>
              ))}
              <button
                type="button"
                onClick={() => setSignatureModalOpen(true)}
                className="rounded-full border border-[var(--pc-divider)] px-2.5 py-1 text-[12px] text-[var(--pc-text)]"
              >
                {prefs.savedSignatureDataUrl ? 'Change sig' : 'New sig'}
              </button>
            </div>
          )}
        </div>
      )}

      {/* Main Content Area */}
      <div className="relative flex-1 overflow-auto">
        {loading ? (
          <div className="flex h-full items-center justify-center text-[15px] text-[var(--pc-text-secondary)]">
            Opening PDF…
          </div>
        ) : loadError ? (
          <div className="flex h-full flex-col items-center justify-center px-6 text-center">
            <p className="text-[16px] font-medium text-[var(--pc-text)]">{loadError}</p>
            <button
              type="button"
              onClick={onClose}
              className="mt-4 rounded-full bg-[var(--pc-button)] px-5 py-2 text-[14px] font-semibold text-white"
            >
              Back
            </button>
          </div>
        ) : readingMode ? (
          <div className="mx-auto max-w-2xl bg-[var(--pc-surface)] px-6 py-8 shadow-sm sm:my-6 sm:rounded-[12px]">
            <h2 className="mb-4 text-[18px] font-semibold text-[var(--pc-text)]">
              {doc.name.replace(/\.pdf$/i, '')}
            </h2>
            {readingTexts.length === 0 ? (
              <p className="text-[14px] text-[var(--pc-text-secondary)]">Extracting text…</p>
            ) : (
              readingTexts.map((t, i) => (
                <section key={i} className="mb-6">
                  <div className="mb-1 text-[11px] font-semibold tracking-wider text-[var(--pc-text-tertiary)] uppercase">
                    Page {i + 1}
                  </div>
                  <p className="whitespace-pre-wrap text-[16px] leading-[26px] text-[var(--pc-text)]">
                    {t || '(No selectable text on this page)'}
                  </p>
                </section>
              ))
            )}
          </div>
        ) : (
          pdfDoc && (
            <div className="flex flex-col items-center px-2 py-2 pb-16">
              {(prefs.continuousScroll
                ? Array.from({ length: pageCount }, (_, i) => i)
                : [currentPage]
              ).map((idx) => (
                <div
                  key={idx}
                  ref={(el) => {
                    pageRefs.current[idx] = el;
                  }}
                >
                  <PdfPageFrame
                    pdfDoc={pdfDoc}
                    pageIndex={idx}
                    zoom={zoom}
                    nightMode={prefs.nightModePdf}
                    tool={tool}
                    drawColor={drawColor}
                    drawWidth={drawWidth}
                    highlightColor={highlightColor}
                    fillSignKind={fillSignKind}
                    savedSignature={prefs.savedSignatureDataUrl}
                    annotations={annotations}
                    onAddInk={(stroke) =>
                      commitAnnotations((p) => ({ ...p, inks: [...p.inks, stroke] }))
                    }
                    onAddMarkup={(mark) =>
                      commitAnnotations((p) => ({ ...p, markups: [...p.markups, mark] }))
                    }
                    onTapPage={handleTapPage}
                    onSelectComment={(c) => {
                      setActiveComment(c);
                      setReplyDraft('');
                    }}
                    onDeleteItem={(kind, id) => {
                      commitAnnotations((p) => ({
                        ...p,
                        inks: kind === 'ink' ? p.inks.filter((x) => x.id !== id) : p.inks,
                        markups: kind === 'markup' ? p.markups.filter((x) => x.id !== id) : p.markups,
                        texts: kind === 'text' ? p.texts.filter((x) => x.id !== id) : p.texts,
                        fillSigns:
                          kind === 'fillSign' ? p.fillSigns.filter((x) => x.id !== id) : p.fillSigns,
                      }));
                    }}
                    onVisible={handleVisible}
                  />
                </div>
              ))}
            </div>
          )
        )}

        {/* Floating Page & Zoom Indicator */}
        {!readingMode && pdfDoc && (
          <div className="no-print fixed right-4 bottom-[82px] z-20 flex items-center gap-1 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)]/95 px-2 py-1 shadow-md backdrop-blur">
            {!prefs.continuousScroll && (
              <>
                <button
                  type="button"
                  disabled={currentPage <= 0}
                  onClick={() => jumpToPage(currentPage - 1)}
                  className="p-1 text-[var(--pc-icon)] disabled:opacity-30"
                  aria-label="Previous page"
                >
                  <ChevronUp size={16} />
                </button>
              </>
            )}
            <span className="px-1.5 text-[12px] font-medium text-[var(--pc-text)]">
              {currentPage + 1} / {pageCount}
            </span>
            {!prefs.continuousScroll && (
              <button
                type="button"
                disabled={currentPage >= pageCount - 1}
                onClick={() => jumpToPage(currentPage + 1)}
                className="p-1 text-[var(--pc-icon)] disabled:opacity-30"
                aria-label="Next page"
              >
                <ChevronDown size={16} />
              </button>
            )}
            <div className="mx-1 h-4 w-px bg-[var(--pc-divider)]" />
            <button
              type="button"
              onClick={() => setZoom((z) => Math.max(0.6, Number((z - 0.2).toFixed(2))))}
              className="p-1 text-[var(--pc-icon)]"
              aria-label="Zoom out"
            >
              <Minus size={14} />
            </button>
            <button
              type="button"
              onClick={() => setZoom(1)}
              className="min-w-[38px] text-center text-[11px] font-medium text-[var(--pc-text)]"
            >
              {Math.round(zoom * 100)}%
            </button>
            <button
              type="button"
              onClick={() => setZoom((z) => Math.min(2.4, Number((z + 0.2).toFixed(2))))}
              className="p-1 text-[var(--pc-icon)]"
              aria-label="Zoom in"
            >
              <Plus size={14} />
            </button>
          </div>
        )}
      </div>

      {/* Bottom Quick Toolbar */}
      <footer className="no-print flex h-[70px] shrink-0 items-center justify-evenly border-t border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2">
        {(
          [
            ['comment', 'Comment', MessageSquarePlus],
            ['highlight', 'Highlight', Highlighter],
            ['draw', 'Draw', Pencil],
            ['text', 'Text', Type],
            ['fillSign', 'Fill & Sign', Signature],
          ] as const
        ).map(([k, label, Icon]) => {
          const active = tool === k || (k === 'highlight' && (tool === 'underline' || tool === 'strike'));
          return (
            <button
              key={k}
              type="button"
              onClick={() => setTool((prev) => (prev === k ? 'none' : k))}
              className="flex h-full min-w-[58px] flex-1 flex-col items-center justify-center gap-1 rounded-[8px] transition-colors"
              style={{
                color: active ? 'var(--pc-tool-accent)' : 'var(--pc-icon)',
                backgroundColor: active ? 'var(--pc-pressed)' : 'transparent',
              }}
            >
              <Icon size={21} strokeWidth={active ? 2.2 : 1.8} />
              <span className="text-[11px] font-medium">{label}</span>
            </button>
          );
        })}
        <button
          type="button"
          onClick={() => setMoreOpen(true)}
          className="flex h-full min-w-[58px] flex-1 flex-col items-center justify-center gap-1 rounded-[8px] text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
        >
          <LayoutGrid size={21} strokeWidth={1.8} />
          <span className="text-[11px] font-medium">More</span>
        </button>
      </footer>

      {/* Note creation dialog */}
      {notePrompt && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-4"
          onClick={() => setNotePrompt(null)}
        >
          <div
            className="w-full max-w-sm rounded-[16px] bg-[var(--pc-surface)] p-5 shadow-xl"
            onClick={(e) => e.stopPropagation()}
          >
            <h3 className="text-[17px] font-semibold text-[var(--pc-text)]">Add comment</h3>
            <textarea
              autoFocus
              rows={4}
              value={noteDraft}
              onChange={(e) => setNoteDraft(e.target.value)}
              placeholder="Write your note…"
              className="mt-3 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-2.5 text-[14px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:outline-none"
            />
            <div className="mt-4 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setNotePrompt(null)}
                className="rounded-full px-4 py-2 text-[14px] text-[var(--pc-text)]"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => {
                  if (noteDraft.trim()) {
                    const comment: CommentNote = {
                      id: createId(),
                      page: notePrompt.page,
                      x: notePrompt.x,
                      y: notePrompt.y,
                      text: noteDraft.trim(),
                      author: prefs.author.trim() || 'You',
                      createdAt: Date.now(),
                      color: '#F2A93B',
                      replies: [],
                    };
                    commitAnnotations((p) => ({ ...p, comments: [...p.comments, comment] }));
                  }
                  setNotePrompt(null);
                }}
                className="rounded-full bg-[var(--pc-button)] px-5 py-2 text-[14px] font-semibold text-white"
              >
                Post
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Text / FillSign text prompt */}
      {textPrompt && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-4"
          onClick={() => setTextPrompt(null)}
        >
          <div
            className="w-full max-w-sm rounded-[16px] bg-[var(--pc-surface)] p-5 shadow-xl"
            onClick={(e) => e.stopPropagation()}
          >
            <h3 className="text-[17px] font-semibold text-[var(--pc-text)]">Add text</h3>
            <input
              autoFocus
              type="text"
              value={textDraft}
              onChange={(e) => setTextDraft(e.target.value)}
              placeholder="Type text…"
              className="mt-3 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 text-[15px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:outline-none"
            />
            <div className="mt-4 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setTextPrompt(null)}
                className="rounded-full px-4 py-2 text-[14px] text-[var(--pc-text)]"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => {
                  if (textDraft.trim()) {
                    if (textPrompt.fillSign) {
                      commitAnnotations((p) => ({
                        ...p,
                        fillSigns: [
                          ...p.fillSigns,
                          {
                            id: createId(),
                            page: textPrompt.page,
                            kind: 'text',
                            x: textPrompt.x,
                            y: textPrompt.y,
                            value: textDraft.trim(),
                            color: '#111111',
                            fontSize: 13,
                          },
                        ],
                      }));
                    } else {
                      commitAnnotations((p) => ({
                        ...p,
                        texts: [
                          ...p.texts,
                          {
                            id: createId(),
                            page: textPrompt.page,
                            x: textPrompt.x,
                            y: textPrompt.y,
                            text: textDraft.trim(),
                            color: drawColor,
                            fontSize: 14,
                          },
                        ],
                      }));
                    }
                  }
                  setTextPrompt(null);
                }}
                className="rounded-full bg-[var(--pc-button)] px-5 py-2 text-[14px] font-semibold text-white"
              >
                Add
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Active Comment Popup */}
      {activeComment && (
        <div
          className="fixed inset-0 z-50 flex items-end justify-center bg-[var(--pc-scrim)] sm:items-center sm:p-4"
          onClick={() => setActiveComment(null)}
        >
          <div
            className="w-full max-w-md rounded-t-[20px] bg-[var(--pc-surface)] p-5 shadow-2xl sm:rounded-[16px]"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-start justify-between">
              <div>
                <div className="text-[14px] font-semibold text-[var(--pc-text)]">
                  {activeComment.author}
                </div>
                <div className="text-[12px] text-[var(--pc-text-tertiary)]">
                  Page {activeComment.page + 1} •{' '}
                  {new Date(activeComment.createdAt).toLocaleString([], {
                    month: 'short',
                    day: 'numeric',
                    hour: 'numeric',
                    minute: '2-digit',
                  })}
                </div>
              </div>
              <button
                type="button"
                onClick={() => {
                  commitAnnotations((p) => ({
                    ...p,
                    comments: p.comments.filter((c) => c.id !== activeComment.id),
                  }));
                  setActiveComment(null);
                }}
                className="rounded-full p-1.5 text-[var(--pc-red)] hover:bg-[var(--pc-surface-raised)]"
                aria-label="Delete comment"
              >
                <Trash2 size={18} />
              </button>
            </div>
            <p className="mt-3 text-[15px] whitespace-pre-wrap text-[var(--pc-text)]">
              {activeComment.text}
            </p>
            {activeComment.replies.length > 0 && (
              <div className="mt-3 space-y-2 border-t border-[var(--pc-divider)] pt-3">
                {activeComment.replies.map((r) => (
                  <div key={r.id} className="rounded-[8px] bg-[var(--pc-surface-raised)] p-2.5 text-[13px]">
                    <div className="font-semibold text-[var(--pc-text)]">{r.author}</div>
                    <div className="text-[var(--pc-text-secondary)]">{r.text}</div>
                  </div>
                ))}
              </div>
            )}
            <div className="mt-4 flex gap-2">
              <input
                type="text"
                value={replyDraft}
                onChange={(e) => setReplyDraft(e.target.value)}
                placeholder="Reply…"
                className="flex-1 rounded-full border border-[var(--pc-divider)] bg-transparent px-3.5 py-2 text-[14px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:outline-none"
              />
              <button
                type="button"
                onClick={() => {
                  if (!replyDraft.trim()) return;
                  const reply = {
                    id: createId(),
                    author: prefs.author.trim() || 'You',
                    text: replyDraft.trim(),
                    createdAt: Date.now(),
                  };
                  commitAnnotations((p) => ({
                    ...p,
                    comments: p.comments.map((c) =>
                      c.id === activeComment.id ? { ...c, replies: [...c.replies, reply] } : c
                    ),
                  }));
                  setActiveComment((c) => (c ? { ...c, replies: [...c.replies, reply] } : null));
                  setReplyDraft('');
                }}
                className="rounded-full bg-[var(--pc-button)] px-4 py-2 text-[13px] font-semibold text-white"
              >
                Reply
              </button>
            </div>
          </div>
        </div>
      )}

      {/* All Comments Drawer */}
      {commentsPanelOpen && (
        <div
          className="fixed inset-0 z-50 flex justify-end bg-[var(--pc-scrim)]"
          onClick={() => setCommentsPanelOpen(false)}
        >
          <div
            className="flex h-full w-full max-w-sm flex-col bg-[var(--pc-surface)] shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex h-14 items-center justify-between border-b border-[var(--pc-divider)] px-4">
              <h3 className="text-[17px] font-semibold text-[var(--pc-text)]">
                Comments ({annotations.comments.length})
              </h3>
              <button
                type="button"
                onClick={() => setCommentsPanelOpen(false)}
                className="p-2 text-[var(--pc-icon)]"
                aria-label="Close"
              >
                <X size={20} />
              </button>
            </div>
            <div className="flex-1 overflow-y-auto divide-y divide-[var(--pc-divider)]/50">
              {annotations.comments.length === 0 ? (
                <div className="p-8 text-center text-[14px] text-[var(--pc-text-secondary)]">
                  No comments yet. Pick the Comment tool and tap a page to add one.
                </div>
              ) : (
                annotations.comments.map((c) => (
                  <button
                    key={c.id}
                    type="button"
                    onClick={() => {
                      setCommentsPanelOpen(false);
                      jumpToPage(c.page);
                      setActiveComment(c);
                    }}
                    className="w-full p-4 text-left hover:bg-[var(--pc-surface-raised)]"
                  >
                    <div className="flex justify-between text-[12px] text-[var(--pc-text-tertiary)]">
                      <span className="font-semibold text-[var(--pc-text)]">{c.author}</span>
                      <span>Page {c.page + 1}</span>
                    </div>
                    <p className="mt-1 line-clamp-3 text-[14px] text-[var(--pc-text-secondary)]">
                      {c.text}
                    </p>
                  </button>
                ))
              )}
            </div>
          </div>
        </div>
      )}

      {/* Signature Creator */}
      {signatureModalOpen && (
        <SignatureModal
          onClose={() => setSignatureModalOpen(false)}
          onSave={(dataUrl) => {
            onUpdatePrefs({ savedSignatureDataUrl: dataUrl });
            setFillSignKind('signature');
            onShowToast('Signature saved. Tap a page to place it.');
          }}
        />
      )}
    </div>
  );
}
