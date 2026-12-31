import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  ArrowLeft,
  ArrowUpRight,
  BookOpen,
  Bookmark,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  Circle,
  ClipboardList,
  Columns2,
  Copy,
  Crop,
  Download,
  EllipsisVertical,
  FileArchive,
  FileOutput,
  FilePenLine,
  Highlighter,
  LayoutGrid,
  MessageSquare,
  MessageSquarePlus,
  Mic,
  Minus,
  Moon,
  PanelLeft,
  Paperclip,
  Pause,
  Pencil,
  Play,
  Plus,
  Printer,
  Redo2,
  RotateCw,
  ScrollText,
  Search,
  Shapes,
  Share2,
  ShieldCheck,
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
  Waves,
  X,
} from 'lucide-react';
import type { PDFDocumentProxy } from 'pdfjs-dist';
import type {
  AppPreferences,
  AudioAnnotation,
  CommentNote,
  DocAnnotations,
  FileAttachmentAnnotation,
  FillSignItem,
  SelectedAnnotationRef,
  ShapeKind,
  StoredDocMeta,
  ViewerTool,
} from '../types';
import {
  PdfEngineError,
  type PdfSearchHit,
  downloadBytes,
  exportPdfWithAnnotations,
  extractPdfTexts,
  openPdfJsDoc,
  searchPdfText,
} from '../lib/pdfEngine';
import {
  createId,
  EMPTY_ANNOTATIONS,
  loadDocAnnotations,
  loadDocBytes,
  saveDocAnnotations,
} from '../lib/storage';
import {
  READER_LIMITS,
  type LinkSafetyResult,
  type ReaderAttachmentItem,
  type ReaderBookmark,
  type ReaderOutlineNode,
  type ReaderPanelTab,
  type ReaderViewMode,
  ThumbnailLruCache,
  clampPageIndex,
  clampZoom,
  computeReadingProgress,
  getPageStep,
  getVisiblePageIndices,
  guessAttachmentMime,
  loadReaderState,
  normalizeRotation,
  renameBookmarkInList,
  saveReaderState,
  shouldRenderPageCanvas,
  toggleBookmarkList,
  validateExternalLink,
} from '../reader/readerModel';
import { PdfPageFrame } from './PdfPageFrame';
import { AnnotationInspector } from './AnnotationInspector';
import { FormsPanel } from './FormsPanel';
import { SecurityAndSignaturesPanel } from './SecurityAndSignaturesPanel';
import { ExternalLinkDialog, PasswordUnlockDialog } from './ReaderDialogs';
import { ReaderSidePanel } from './ReaderSidePanel';
import { SignatureModal } from './SignatureModal';
import { validateAttachmentUpload, validateAudioUpload } from '../forms/acroFormModel';
import { bytesToBase64Chunked } from '../lib/pdfCore';
import { getModificationWarningForSignedPdf } from '../security/pdfSignatureCore';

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
  onOpenEditWorkspace: (currentPage: number) => void;
  onImportSampleForm?: (bytes: Uint8Array, name: string) => void;
  onShowToast: (msg: string) => void;
  refreshToken: number;
}

async function resolvePdfDestinationPage(
  pdfDoc: PDFDocumentProxy,
  dest: string | unknown[]
): Promise<number | null> {
  try {
    let explicitDest: unknown[] | null = null;
    if (typeof dest === 'string') {
      explicitDest = await pdfDoc.getDestination(dest);
    } else if (Array.isArray(dest)) {
      explicitDest = dest;
    }
    if (!explicitDest || !explicitDest[0]) return null;
    const idx = await pdfDoc.getPageIndex(explicitDest[0] as Parameters<PDFDocumentProxy['getPageIndex']>[0]);
    return Number.isInteger(idx) && idx >= 0 ? idx : null;
  } catch {
    return null;
  }
}

async function loadOutlineNodes(pdfDoc: PDFDocumentProxy): Promise<ReaderOutlineNode[]> {
  try {
    const raw = await pdfDoc.getOutline();
    if (!Array.isArray(raw) || raw.length === 0) return [];
    const out: ReaderOutlineNode[] = [];
    let seq = 0;

    const walk = async (
      items: NonNullable<Awaited<ReturnType<PDFDocumentProxy['getOutline']>>>,
      depth: number
    ) => {
      for (const item of items) {
        if (out.length >= READER_LIMITS.maxOutlineNodes) return;
        const pageIndex = item.dest ? await resolvePdfDestinationPage(pdfDoc, item.dest) : null;
        out.push({
          id: `out-${seq++}`,
          title: (item.title || 'Untitled section').trim(),
          pageIndex,
          depth,
          url: typeof item.url === 'string' ? item.url : undefined,
        });
        if (Array.isArray(item.items) && item.items.length > 0 && depth < 6) {
          await walk(item.items, depth + 1);
        }
      }
    };

    await walk(raw, 0);
    return out;
  } catch {
    return [];
  }
}

async function loadAttachmentItems(pdfDoc: PDFDocumentProxy): Promise<ReaderAttachmentItem[]> {
  try {
    const raw = await pdfDoc.getAttachments();
    if (!raw || typeof raw !== 'object') return [];
    const items: ReaderAttachmentItem[] = [];
    for (const [key, entry] of Object.entries(raw)) {
      const e = entry as { filename?: string; content?: Uint8Array };
      if (!e?.content) continue;
      const name = e.filename || key;
      const content = e.content instanceof Uint8Array ? e.content.slice() : new Uint8Array(e.content);
      items.push({
        name,
        size: content.byteLength,
        mimeType: guessAttachmentMime(name),
        content,
      });
    }
    return items;
  } catch {
    return [];
  }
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
  onOpenEditWorkspace,
  onImportSampleForm,
  onShowToast,
  refreshToken,
}: PdfViewerProps) {
  const initialState = useRef(loadReaderState(doc.id, prefs.continuousScroll));
  const [pdfDoc, setPdfDoc] = useState<PDFDocumentProxy | null>(null);
  const [rawBytes, setRawBytes] = useState<Uint8Array | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [passwordPrompt, setPasswordPrompt] = useState(false);
  const [passwordError, setPasswordError] = useState<string | null>(null);
  const [suppliedPassword, setSuppliedPassword] = useState<string | undefined>(undefined);

  const [annotations, setAnnotations] = useState<DocAnnotations>(EMPTY_ANNOTATIONS);
  const [undoStack, setUndoStack] = useState<DocAnnotations[]>([]);
  const [redoStack, setRedoStack] = useState<DocAnnotations[]>([]);

  const [tool, setTool] = useState<ViewerTool>(initialTool);
  const [currentPage, setCurrentPage] = useState(initialState.current.lastPage);
  const [pageJumpDraft, setPageJumpDraft] = useState(String(initialState.current.lastPage + 1));
  const [zoom, setZoom] = useState(initialState.current.zoom);
  const [viewMode, setViewMode] = useState<ReaderViewMode>(initialState.current.viewMode);
  const [rotation, setRotation] = useState<0 | 90 | 180 | 270>(initialState.current.rotation);
  const [bookmarks, setBookmarks] = useState<ReaderBookmark[]>(initialState.current.bookmarks);
  const [lowMemoryMode, setLowMemoryMode] = useState(false);
  const [viewportWidth, setViewportWidth] = useState(() =>
    typeof window !== 'undefined' ? window.innerWidth : 1024
  );

  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | null = null;
    const onResize = () => {
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => setViewportWidth(window.innerWidth), 120);
    };
    window.addEventListener('resize', onResize);
    window.addEventListener('orientationchange', onResize);
    return () => {
      if (timer) clearTimeout(timer);
      window.removeEventListener('resize', onResize);
      window.removeEventListener('orientationchange', onResize);
    };
  }, []);

  const [outline, setOutline] = useState<ReaderOutlineNode[]>([]);
  const [attachments, setAttachments] = useState<ReaderAttachmentItem[]>([]);
  const [navOpen, setNavOpen] = useState(false);
  const [navTab, setNavTab] = useState<ReaderPanelTab>('thumbnails');

  const [moreOpen, setMoreOpen] = useState(false);
  const [readingMode, setReadingMode] = useState(false);
  const [readingTexts, setReadingTexts] = useState<string[]>([]);
  const [pendingExternalLink, setPendingExternalLink] = useState<LinkSafetyResult | null>(null);

  // Tool preferences
  const [drawColor, setDrawColor] = useState(DRAW_COLORS[0]);
  const [drawWidth, setDrawWidth] = useState(3.5);
  const [highlightColor, setHighlightColor] = useState(HIGHLIGHT_COLORS[0]);
  const [shapeKind, setShapeKind] = useState<ShapeKind>('rect');
  const [fillSignKind, setFillSignKind] = useState<'text' | 'check' | 'cross' | 'dot' | 'signature'>('signature');
  const [signatureModalOpen, setSignatureModalOpen] = useState(false);
  const [selectedAnnotation, setSelectedAnnotation] = useState<SelectedAnnotationRef | null>(null);
  const [formsPanelOpen, setFormsPanelOpen] = useState(false);
  const [securityPanelOpen, setSecurityPanelOpen] = useState(false);
  const [securityInitialTab, setSecurityInitialTab] = useState<'verify' | 'sign' | 'ids' | 'protect' | 'audit'>('verify');
  const signedPdfWarning = useMemo(
    () => (rawBytes ? getModificationWarningForSignedPdf(rawBytes) : null),
    [rawBytes]
  );
  const [pendingAttachPos, setPendingAttachPos] = useState<{ page: number; x: number; y: number } | null>(null);
  const [pendingAudioPos, setPendingAudioPos] = useState<{ page: number; x: number; y: number } | null>(null);
  const [recordingAudio, setRecordingAudio] = useState(false);
  const attachInputRef = useRef<HTMLInputElement>(null);
  const audioInputRef = useRef<HTMLInputElement>(null);
  const mediaRecorderRef = useRef<MediaRecorder | null>(null);
  const audioChunksRef = useRef<Blob[]>([]);
  const recordStartedAtRef = useRef<number>(0);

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
  const scrollContainerRef = useRef<HTMLDivElement>(null);
  const thumbCacheRef = useRef(new ThumbnailLruCache());
  const hasAutoReadRef = useRef(false);
  const restoredScrollRef = useRef(false);

  // Keep persisted reader state synced per document (rotation, reload, process recreation)
  const continuousDefaultRef = useRef(prefs.continuousScroll);
  continuousDefaultRef.current = prefs.continuousScroll;
  useEffect(() => {
    const state = loadReaderState(doc.id, continuousDefaultRef.current);
    initialState.current = state;
    setCurrentPage(state.lastPage);
    setPageJumpDraft(String(state.lastPage + 1));
    setZoom(state.zoom);
    setViewMode(state.viewMode);
    setRotation(state.rotation);
    setBookmarks(state.bookmarks);
    setSuppliedPassword(undefined);
    setPasswordPrompt(false);
    setPasswordError(null);
    restoredScrollRef.current = false;
    thumbCacheRef.current.clear();
  }, [doc.id]);

  useEffect(() => {
    setPageJumpDraft(String(currentPage + 1));
  }, [currentPage]);

  useEffect(() => {
    if (!pdfDoc) return;
    saveReaderState({
      docId: doc.id,
      lastPage: currentPage,
      zoom,
      viewMode,
      rotation,
      bookmarks,
      updatedAt: Date.now(),
    });
  }, [doc.id, pdfDoc, currentPage, zoom, viewMode, rotation, bookmarks]);

  // Low-memory / background visibility trim
  useEffect(() => {
    const handleVisibility = () => {
      if (document.hidden) {
        setLowMemoryMode(true);
        thumbCacheRef.current.trimTo(8);
      } else {
        setLowMemoryMode(false);
      }
    };
    document.addEventListener('visibilitychange', handleVisibility);
    return () => document.removeEventListener('visibilitychange', handleVisibility);
  }, []);

  // Load PDF bytes, annotations, outline, and attachments
  useEffect(() => {
    let active = true;
    let loadedProxy: PDFDocumentProxy | null = null;
    setLoading(true);
    setLoadError(null);
    setOutline([]);
    setAttachments([]);
    setReadingTexts([]);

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
        const proxy = await openPdfJsDoc(bytes, suppliedPassword);
        if (!active) {
          await proxy.destroy();
          return;
        }
        loadedProxy = proxy;
        setPasswordPrompt(false);
        setPasswordError(null);
        setRawBytes(bytes);
        setPdfDoc(proxy);
        setAnnotations(savedAnnots);
        setUndoStack([]);
        setRedoStack([]);
        const safeLast = clampPageIndex(initialState.current.lastPage, proxy.numPages);
        setCurrentPage(safeLast);

        // Load outline & attachments asynchronously without blocking first paint
        loadOutlineNodes(proxy).then((nodes) => {
          if (active) setOutline(nodes);
        });
        loadAttachmentItems(proxy).then((items) => {
          if (active) setAttachments(items);
        });
      } catch (e) {
        if (!active) return;
        if (e instanceof PdfEngineError && (e.code === 'PASSWORD_REQUIRED' || e.code === 'INVALID_PASSWORD')) {
          setPasswordPrompt(true);
          setPasswordError(e.code === 'INVALID_PASSWORD' ? 'Incorrect password. Please try again.' : null);
        } else {
          setLoadError(e instanceof Error ? e.message : 'Unable to open PDF.');
        }
      } finally {
        if (active) setLoading(false);
      }
    })();

    return () => {
      active = false;
      loadedProxy?.destroy().catch(() => {});
    };
  }, [doc.id, refreshToken, suppliedPassword]);

  // Restore scrolled page once after opening in continuous mode
  useEffect(() => {
    if (!pdfDoc || viewMode !== 'continuous' || restoredScrollRef.current) return;
    restoredScrollRef.current = true;
    const target = clampPageIndex(initialState.current.lastPage, pdfDoc.numPages);
    if (target > 0) {
      setTimeout(() => {
        pageRefs.current[target]?.scrollIntoView({ behavior: 'auto', block: 'start' });
      }, 60);
    }
  }, [pdfDoc, viewMode]);

  // Stop speech & clear thumbnail cache on unmount
  useEffect(() => {
    const cache = thumbCacheRef.current;
    return () => {
      if (typeof window !== 'undefined' && 'speechSynthesis' in window) {
        window.speechSynthesis.cancel();
      }
      cache.clear();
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

  const pageCount = pdfDoc?.numPages ?? doc.pageCount ?? 0;

  const jumpToPage = useCallback(
    (pageIdx: number) => {
      const safe = clampPageIndex(pageIdx, pageCount);
      setCurrentPage(safe);
      if (viewMode === 'continuous') {
        setTimeout(() => {
          pageRefs.current[safe]?.scrollIntoView({ behavior: 'smooth', block: 'start' });
        }, 30);
      } else {
        scrollContainerRef.current?.scrollTo({ top: 0, behavior: 'auto' });
      }
    },
    [pageCount, viewMode]
  );

  // Keyboard shortcuts for smooth reader navigation & zoom
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement | null)?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        setSearchOpen(true);
        return;
      }
      if ((e.metaKey || e.ctrlKey) && (e.key === '=' || e.key === '+')) {
        e.preventDefault();
        setZoom((z) => clampZoom(z + READER_LIMITS.zoomStep));
        return;
      }
      if ((e.metaKey || e.ctrlKey) && e.key === '-') {
        e.preventDefault();
        setZoom((z) => clampZoom(z - READER_LIMITS.zoomStep));
        return;
      }
      if ((e.metaKey || e.ctrlKey) && e.key === '0') {
        e.preventDefault();
        setZoom(1);
        return;
      }
      if (e.key === 'PageDown' || e.key === 'ArrowRight') {
        if (viewMode !== 'continuous') {
          e.preventDefault();
          jumpToPage(currentPage + getPageStep(viewMode));
        }
      } else if (e.key === 'PageUp' || e.key === 'ArrowLeft') {
        if (viewMode !== 'continuous') {
          e.preventDefault();
          jumpToPage(currentPage - getPageStep(viewMode));
        }
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [currentPage, viewMode, jumpToPage]);

  // Smooth Ctrl/Cmd + wheel zoom
  const handleWheelZoom = (e: React.WheelEvent<HTMLDivElement>) => {
    if (!e.ctrlKey && !e.metaKey) return;
    e.preventDefault();
    const delta = e.deltaY < 0 ? 0.12 : -0.12;
    setZoom((z) => clampZoom(z + delta));
  };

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
    try {
      const hits = await searchPdfText(rawBytes, searchQuery);
      setSearchHits(hits);
      setSearchIdx(0);
      if (hits.length > 0) {
        jumpToPage(hits[0].page);
      } else {
        onShowToast('No matches found.');
      }
    } catch {
      onShowToast('Search failed on this PDF.');
    }
  };

  const stepSearch = (dir: -1 | 1) => {
    if (searchHits.length === 0) return;
    const next = (searchIdx + dir + searchHits.length) % searchHits.length;
    setSearchIdx(next);
    jumpToPage(searchHits[next].page);
  };

  const handleCopyCurrentPageText = async () => {
    if (!rawBytes) return;
    try {
      let texts = readingTexts;
      if (texts.length === 0) {
        texts = await extractPdfTexts(rawBytes);
        setReadingTexts(texts);
      }
      const txt = (texts[currentPage] || '').trim();
      if (!txt) {
        onShowToast('No selectable text on this page.');
        return;
      }
      await navigator.clipboard.writeText(txt);
      onShowToast(`Copied page ${currentPage + 1} text`);
    } catch {
      onShowToast('Clipboard access unavailable.');
    }
  };

  const handleToggleBookmark = () => {
    const res = toggleBookmarkList(bookmarks, currentPage, `Page ${currentPage + 1}`, createId);
    setBookmarks(res.bookmarks);
    onShowToast(res.added ? `Bookmarked page ${currentPage + 1}` : `Removed bookmark`);
  };

  const handleInternalLink = useCallback(
    async (dest: string | unknown[]) => {
      if (!pdfDoc) return;
      const target = await resolvePdfDestinationPage(pdfDoc, dest);
      if (target !== null) {
        jumpToPage(target);
      } else {
        onShowToast('Could not resolve internal link destination.');
      }
    },
    [pdfDoc, jumpToPage, onShowToast]
  );

  const handleExternalLink = useCallback((rawUrl: string) => {
    const checked = validateExternalLink(rawUrl);
    setPendingExternalLink(checked);
  }, []);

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
    } else if (tool === 'attach') {
      setPendingAttachPos({ page, x, y });
      attachInputRef.current?.click();
    } else if (tool === 'audio') {
      setPendingAudioPos({ page, x, y });
      onShowToast('Use Record or Import Audio in the top bar to place your clip.');
    }
  };

  const handleAttachFileSelected = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    const pos = pendingAttachPos ?? { page: currentPage, x: 0.5, y: 0.25 };
    setPendingAttachPos(null);
    if (!file) return;
    const check = validateAttachmentUpload(file.name, file.size);
    if (!check.ok) {
      onShowToast(check.error);
      return;
    }
    try {
      const buf = new Uint8Array(await file.arrayBuffer());
      const att: FileAttachmentAnnotation = {
        id: createId(),
        page: pos.page,
        x: pos.x,
        y: pos.y,
        name: check.safeName,
        mime: file.type || 'application/octet-stream',
        size: file.size,
        dataBase64: bytesToBase64Chunked(buf),
        createdAt: Date.now(),
      };
      commitAnnotations((p) => ({ ...p, attachments: [...(p.attachments ?? []), att] }));
      setSelectedAnnotation({ kind: 'attachment', id: att.id });
      onShowToast(`Attached ${check.safeName}`);
    } catch {
      onShowToast('Could not read attachment file.');
    }
  };

  const handleAudioFileSelected = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    const pos = pendingAudioPos ?? { page: currentPage, x: 0.5, y: 0.3 };
    setPendingAudioPos(null);
    if (!file) return;
    const check = validateAudioUpload(file.type, file.size);
    if (!check.ok) {
      onShowToast(check.error);
      return;
    }
    try {
      const buf = new Uint8Array(await file.arrayBuffer());
      const note: AudioAnnotation = {
        id: createId(),
        page: pos.page,
        x: pos.x,
        y: pos.y,
        label: file.name.slice(0, 60) || 'Audio note',
        mime: file.type || 'audio/mpeg',
        durationSec: 0,
        dataBase64: bytesToBase64Chunked(buf),
        createdAt: Date.now(),
      };
      commitAnnotations((p) => ({ ...p, audioNotes: [...(p.audioNotes ?? []), note] }));
      setSelectedAnnotation({ kind: 'audio', id: note.id });
      onShowToast('Audio note added.');
    } catch {
      onShowToast('Could not read audio file.');
    }
  };

  const handleToggleAudioRecording = async () => {
    if (recordingAudio) {
      mediaRecorderRef.current?.stop();
      setRecordingAudio(false);
      return;
    }
    if (typeof navigator === 'undefined' || !navigator.mediaDevices?.getUserMedia || typeof MediaRecorder === 'undefined') {
      onShowToast('Audio recording is unavailable here; import an audio file instead.');
      return;
    }
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      const recorder = new MediaRecorder(stream);
      audioChunksRef.current = [];
      recordStartedAtRef.current = Date.now();
      recorder.ondataavailable = (ev) => {
        if (ev.data.size > 0) audioChunksRef.current.push(ev.data);
      };
      recorder.onstop = async () => {
        stream.getTracks().forEach((t) => t.stop());
        const blob = new Blob(audioChunksRef.current, { type: recorder.mimeType || 'audio/webm' });
        const check = validateAudioUpload(blob.type, blob.size);
        if (!check.ok) {
          onShowToast(check.error);
          return;
        }
        const buf = new Uint8Array(await blob.arrayBuffer());
        const pos = pendingAudioPos ?? { page: currentPage, x: 0.5, y: 0.3 };
        setPendingAudioPos(null);
        const note: AudioAnnotation = {
          id: createId(),
          page: pos.page,
          x: pos.x,
          y: pos.y,
          label: `Voice note (${new Date().toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })})`,
          mime: blob.type || 'audio/webm',
          durationSec: Math.max(1, Math.round((Date.now() - recordStartedAtRef.current) / 1000)),
          dataBase64: bytesToBase64Chunked(buf),
          createdAt: Date.now(),
        };
        commitAnnotations((p) => ({ ...p, audioNotes: [...(p.audioNotes ?? []), note] }));
        setSelectedAnnotation({ kind: 'audio', id: note.id });
        onShowToast('Voice note placed on page.');
      };
      mediaRecorderRef.current = recorder;
      recorder.start();
      setRecordingAudio(true);
    } catch {
      onShowToast('Microphone permission denied or unavailable.');
    }
  };

  const handleDeleteByRef = (ref: SelectedAnnotationRef) => {
    commitAnnotations((p) => ({
      ...p,
      inks: ref.kind === 'ink' ? p.inks.filter((x) => x.id !== ref.id) : p.inks,
      markups: ref.kind === 'markup' ? p.markups.filter((x) => x.id !== ref.id) : p.markups,
      comments: ref.kind === 'comment' ? p.comments.filter((x) => x.id !== ref.id) : p.comments,
      texts: ref.kind === 'text' ? p.texts.filter((x) => x.id !== ref.id) : p.texts,
      fillSigns: ref.kind === 'fillSign' ? p.fillSigns.filter((x) => x.id !== ref.id) : p.fillSigns,
      shapes: ref.kind === 'shape' ? (p.shapes ?? []).filter((x) => x.id !== ref.id) : (p.shapes ?? []),
      attachments:
        ref.kind === 'attachment' ? (p.attachments ?? []).filter((x) => x.id !== ref.id) : (p.attachments ?? []),
      audioNotes: ref.kind === 'audio' ? (p.audioNotes ?? []).filter((x) => x.id !== ref.id) : (p.audioNotes ?? []),
    }));
    if (selectedAnnotation?.id === ref.id && selectedAnnotation?.kind === ref.kind) {
      setSelectedAnnotation(null);
    }
    if (ref.kind === 'comment' && activeComment?.id === ref.id) {
      setActiveComment(null);
    }
  };

  const handleDownloadAttachment = (id: string) => {
    const att = (annotations.attachments ?? []).find((a) => a.id === id);
    if (!att) return;
    try {
      const bin = atob(att.dataBase64);
      const raw = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i++) raw[i] = bin.charCodeAt(i);
      downloadBytes(raw, att.name, att.mime || 'application/octet-stream');
    } catch {
      onShowToast('Failed to decode attachment.');
    }
  };

  const handleVisible = useCallback((idx: number) => {
    setCurrentPage(idx);
  }, []);

  const cycleViewMode = () => {
    const next: ReaderViewMode =
      viewMode === 'continuous' ? 'single' : viewMode === 'single' ? 'two-page' : 'continuous';
    setViewMode(next);
    onUpdatePrefs({ continuousScroll: next === 'continuous' });
  };

  const toolActive = tool !== 'none';
  const isCurrentBookmarked = bookmarks.some((b) => b.pageIndex === currentPage);
  const progress = computeReadingProgress(currentPage, pageCount);
  const visiblePageIndices = getVisiblePageIndices(viewMode, currentPage, pageCount);

  // Password prompt view
  if (passwordPrompt) {
    return (
      <PasswordUnlockDialog
        docName={doc.name}
        errorMessage={passwordError}
        onUnlock={(pw) => setSuppliedPassword(pw)}
        onCancel={onClose}
      />
    );
  }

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
            <span className="mr-1 tabular-nums text-[12px] font-medium text-[var(--pc-text-secondary)]">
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
            className="flex h-11 w-11 items-center justify-center rounded-full hover:bg-[var(--pc-pressed)]"
            aria-label={toolActive ? 'Done' : 'Back'}
          >
            {toolActive ? (
              <Check size={24} style={{ color: 'var(--pc-tool-accent)' }} />
            ) : (
              <ArrowLeft size={22} className="text-[var(--pc-icon)]" />
            )}
          </button>

          {!toolActive && pdfDoc && (
            <button
              type="button"
              onClick={() => setNavOpen((v) => !v)}
              aria-pressed={navOpen}
              aria-label="Toggle document navigator"
              title="Pages, outline, bookmarks & attachments"
              className={`flex h-9 w-9 items-center justify-center rounded-full transition-colors ${
                navOpen
                  ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                  : 'text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]'
              }`}
            >
              <PanelLeft size={19} />
            </button>
          )}

          {!toolActive && (
            <button
              type="button"
              role="switch"
              aria-checked={readingAloud}
              aria-label="Read aloud"
              onClick={() => (readingAloud ? stopReadAloud() : startReadAloud())}
              className="ml-1.5 hidden h-7 w-13 shrink-0 items-center rounded-full p-0.5 transition-colors sm:flex"
              style={{
                backgroundColor: readingAloud ? 'var(--pc-switch-on)' : 'var(--pc-switch-off)',
              }}
            >
              <span
                className="flex h-6 w-7 items-center justify-center rounded-full bg-white shadow transition-transform"
                style={{ transform: readingAloud ? 'translateX(20px)' : 'translateX(0)' }}
              >
                {readingAloud ? (
                  <Volume2 size={13} className="text-[#222]" />
                ) : (
                  <VolumeOff size={13} className="text-[#222]" />
                )}
              </span>
            </button>
          )}

          <div className="mx-2 min-w-0 flex-1 truncate text-[14px] font-medium text-[var(--pc-text)]">
            {toolActive ? (
              <span className="capitalize">{tool === 'fillSign' ? 'Fill & Sign' : tool}</span>
            ) : (
              <span>{doc.name.replace(/\.pdf$/i, '')}</span>
            )}
          </div>

          {(toolActive || undoStack.length > 0 || redoStack.length > 0) && (
            <>
              <button
                type="button"
                disabled={undoStack.length === 0}
                onClick={handleUndo}
                className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)] disabled:opacity-30"
                aria-label="Undo"
              >
                <Undo2 size={19} />
              </button>
              <button
                type="button"
                disabled={redoStack.length === 0}
                onClick={handleRedo}
                className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)] disabled:opacity-30"
                aria-label="Redo"
              >
                <Redo2 size={19} />
              </button>
            </>
          )}

          {!toolActive && pdfDoc && (
            <>
              <button
                type="button"
                onClick={() => {
                  setSecurityInitialTab('verify');
                  setSecurityPanelOpen(true);
                }}
                aria-label="Open Signatures & Security panel"
                title="Digital signatures, certificates, PKCS#7/PAdES & encryption"
                className="hidden h-9 items-center gap-1.5 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[12.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)] xl:flex"
              >
                <ShieldCheck size={15} className="text-[var(--pc-accent)]" />
                <span>Security</span>
              </button>
              <button
                type="button"
                onClick={() => setFormsPanelOpen(true)}
                aria-label="Open Forms panel"
                title="AcroForm fields, validation & safe calculations"
                className="hidden h-9 items-center gap-1.5 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[12.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)] lg:flex"
              >
                <ClipboardList size={15} className="text-[var(--pc-accent)]" />
                <span>Forms</span>
              </button>
              <button
                type="button"
                onClick={() => onOpenEditWorkspace(currentPage)}
                aria-label="Open Edit Workspace"
                title="Open Edit Workspace (add text, images, watermark, pages, metadata, split/merge)"
                className="hidden h-9 items-center gap-1.5 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[12.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)] md:flex"
              >
                <FilePenLine size={15} className="text-[var(--pc-accent)]" />
                <span>Edit PDF</span>
              </button>
              <button
                type="button"
                onClick={cycleViewMode}
                aria-label={`View mode: ${viewMode}`}
                title={`View mode: ${viewMode} (click to cycle)`}
                className="hidden h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)] md:flex"
              >
                {viewMode === 'two-page' ? (
                  <Columns2 size={19} />
                ) : viewMode === 'single' ? (
                  <Square size={17} />
                ) : (
                  <ScrollText size={19} />
                )}
              </button>
              <button
                type="button"
                onClick={handleToggleBookmark}
                aria-pressed={isCurrentBookmarked}
                aria-label={isCurrentBookmarked ? 'Remove bookmark' : 'Bookmark current page'}
                title={isCurrentBookmarked ? 'Remove bookmark' : 'Bookmark page'}
                className={`flex h-9 w-9 items-center justify-center rounded-full hover:bg-[var(--pc-pressed)] ${
                  isCurrentBookmarked ? 'text-[var(--pc-accent)]' : 'text-[var(--pc-icon)]'
                }`}
              >
                <Bookmark size={19} className={isCurrentBookmarked ? 'fill-current' : ''} />
              </button>
            </>
          )}

          <button
            type="button"
            onClick={() => setSearchOpen(true)}
            className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
            aria-label="Find in document"
          >
            <Search size={19} />
          </button>
          <button
            type="button"
            onClick={handleShare}
            className="hidden h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)] sm:flex"
            aria-label="Share"
          >
            <Share2 size={19} />
          </button>
          <div className="relative">
            <button
              type="button"
              onClick={() => setMoreOpen((v) => !v)}
              className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
              aria-label="More options"
            >
              <EllipsisVertical size={19} />
            </button>
            {moreOpen && (
              <>
                <div className="fixed inset-0 z-30" onClick={() => setMoreOpen(false)} />
                <div className="absolute right-1 z-40 mt-1 w-60 rounded-[14px] border border-[var(--pc-divider)] bg-[var(--pc-menu)] py-1.5 shadow-xl">
                  {[
                    {
                      label: readingMode ? 'Page view' : 'Reflow reading mode',
                      Icon: BookOpen,
                      onClick: () => setReadingMode((v) => !v),
                    },
                    {
                      label: readingAloud ? 'Stop read aloud' : 'Read aloud (TTS)',
                      Icon: readingAloud ? VolumeOff : Volume2,
                      onClick: () => (readingAloud ? stopReadAloud() : startReadAloud()),
                    },
                    {
                      label: prefs.nightModePdf ? 'Day mode pages' : 'Dark reading mode',
                      Icon: prefs.nightModePdf ? Sun : Moon,
                      onClick: () => onUpdatePrefs({ nightModePdf: !prefs.nightModePdf }),
                    },
                    {
                      label: 'Continuous scroll',
                      Icon: ScrollText,
                      onClick: () => {
                        setViewMode('continuous');
                        onUpdatePrefs({ continuousScroll: true });
                      },
                    },
                    {
                      label: 'Single page view',
                      Icon: Square,
                      onClick: () => {
                        setViewMode('single');
                        onUpdatePrefs({ continuousScroll: false });
                      },
                    },
                    {
                      label: 'Two-page spread',
                      Icon: Columns2,
                      onClick: () => {
                        setViewMode('two-page');
                        onUpdatePrefs({ continuousScroll: false });
                      },
                    },
                    {
                      label: `Rotate view (${rotation}°)`,
                      Icon: RotateCw,
                      onClick: () => setRotation((r) => normalizeRotation(r + 90)),
                    },
                    {
                      label: 'Copy page text',
                      Icon: Copy,
                      onClick: handleCopyCurrentPageText,
                    },
                    {
                      label: `Comments (${annotations.comments.length})`,
                      Icon: MessageSquare,
                      onClick: () => setCommentsPanelOpen(true),
                    },
                    { label: 'Forms & calculations', Icon: ClipboardList, onClick: () => setFormsPanelOpen(true) },
                    {
                      label: 'Signatures & security',
                      Icon: ShieldCheck,
                      onClick: () => {
                        setSecurityInitialTab('verify');
                        setSecurityPanelOpen(true);
                      },
                    },
                    { label: 'Edit workspace', Icon: FilePenLine, onClick: () => onOpenEditWorkspace(currentPage) },
                    { label: 'Organize pages', Icon: LayoutGrid, onClick: onOpenOrganize },
                    { label: 'Crop pages', Icon: Crop, onClick: () => onOpenCrop(currentPage) },
                    { label: 'Compress PDF', Icon: FileArchive, onClick: onOpenCompress },
                    { label: 'Export PDF', Icon: FileOutput, onClick: onOpenExport },
                    { label: 'Download PDF', Icon: Download, onClick: handleDownloadAnnotated },
                    { label: 'Share PDF', Icon: Share2, onClick: handleShare },
                    { label: 'Print', Icon: Printer, onClick: () => window.print() },
                  ].map(({ label, Icon, onClick }) => (
                    <button
                      key={label}
                      type="button"
                      onClick={() => {
                        setMoreOpen(false);
                        onClick();
                      }}
                      className="flex w-full items-center gap-3 px-4 py-2 text-left text-[13.5px] text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                    >
                      <Icon size={16} className="text-[var(--pc-icon)]" />
                      <span>{label}</span>
                    </button>
                  ))}
                </div>
              </>
            )}
          </div>
        </header>
      )}

      {/* Signed PDF Modification Warning */}
      {signedPdfWarning && (
        <div
          role="alert"
          className="no-print flex items-center justify-between gap-2 border-b border-amber-500/40 bg-amber-500/12 px-4 py-1.5 text-[12px] text-[var(--pc-text)]"
        >
          <div className="flex min-w-0 items-center gap-2">
            <AlertTriangle size={14} className="shrink-0 text-amber-600" />
            <span className="truncate">{signedPdfWarning}</span>
          </div>
          <button
            type="button"
            onClick={() => {
              setSecurityInitialTab('verify');
              setSecurityPanelOpen(true);
            }}
            className="shrink-0 rounded-full border border-amber-600/40 bg-[var(--pc-surface)] px-2.5 py-0.5 text-[11px] font-semibold text-[var(--pc-text)]"
          >
            Inspect
          </button>
        </div>
      )}

      {/* Reading Progress Bar */}
      {pageCount > 0 && (
        <div
          role="progressbar"
          aria-label="Reading progress"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={Math.round(progress * 100)}
          className="no-print h-[3px] w-full shrink-0 bg-[var(--pc-divider)]/60"
        >
          <div
            className="h-full bg-[var(--pc-accent)] transition-all duration-200"
            style={{ width: `${progress * 100}%` }}
          />
        </div>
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
        <div className="no-print flex items-center justify-start gap-3 overflow-x-auto border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 sm:justify-center">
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
          {(tool === 'highlight' || tool === 'underline' || tool === 'strike' || tool === 'squiggly') && (
            <>
              <div className="flex items-center gap-1">
                {(
                  [
                    ['highlight', 'Highlight', Highlighter],
                    ['underline', 'Underline', Underline],
                    ['strike', 'Strikeout', Strikethrough],
                    ['squiggly', 'Squiggly', Waves],
                  ] as const
                ).map(([k, title, Icon]) => (
                  <button
                    key={k}
                    type="button"
                    title={title}
                    aria-label={title}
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
          {(tool === 'shape' || tool === 'arrow' || tool === 'line') && (
            <>
              <div className="flex items-center gap-1">
                {(
                  [
                    ['rect', 'Rectangle', Square],
                    ['ellipse', 'Ellipse', Circle],
                    ['line', 'Line', Minus],
                    ['arrow', 'Arrow', ArrowUpRight],
                  ] as const
                ).map(([k, title, Icon]) => {
                  const active = (tool === 'arrow' && k === 'arrow') || (tool === 'line' && k === 'line') || (tool === 'shape' && shapeKind === k);
                  return (
                    <button
                      key={k}
                      type="button"
                      title={title}
                      aria-label={title}
                      onClick={() => {
                        setShapeKind(k);
                        setTool(k === 'arrow' ? 'arrow' : k === 'line' ? 'line' : 'shape');
                      }}
                      className="flex h-8 w-8 items-center justify-center rounded-[6px]"
                      style={{
                        backgroundColor: active ? 'var(--pc-pressed)' : 'transparent',
                        color: active ? 'var(--pc-tool-accent)' : 'var(--pc-icon)',
                      }}
                    >
                      <Icon size={17} />
                    </button>
                  );
                })}
              </div>
              <div className="h-5 w-px bg-[var(--pc-divider)]" />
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
                    aria-label={`Shape color ${c}`}
                  />
                ))}
              </div>
              <input
                type="range"
                min={1}
                max={10}
                step={0.5}
                value={drawWidth}
                onChange={(e) => setDrawWidth(Number(e.target.value))}
                className="w-20 accent-[#0265dc]"
                aria-label="Shape stroke width"
              />
            </>
          )}
          {tool === 'attach' && (
            <div className="flex items-center gap-2">
              <span className="text-[12.5px] text-[var(--pc-text-secondary)]">
                Tap a page to attach a file (max 5 MiB)
              </span>
              <button
                type="button"
                onClick={() => attachInputRef.current?.click()}
                className="rounded-full bg-[var(--pc-button)] px-3 py-1 text-[12px] font-medium text-white"
              >
                Choose file
              </button>
            </div>
          )}
          {tool === 'audio' && (
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={handleToggleAudioRecording}
                className={`inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-[12px] font-medium text-white ${
                  recordingAudio ? 'bg-[var(--pc-red)]' : 'bg-[var(--pc-button)]'
                }`}
              >
                <Mic size={13} />
                <span>{recordingAudio ? 'Stop & Place' : 'Record'}</span>
              </button>
              <button
                type="button"
                onClick={() => audioInputRef.current?.click()}
                className="rounded-full border border-[var(--pc-divider)] px-3 py-1 text-[12px] font-medium text-[var(--pc-text)]"
              >
                Import Audio
              </button>
              <span className="hidden text-[11.5px] text-[var(--pc-text-secondary)] sm:inline">
                Playback uses HTML5 audio where codec is supported
              </span>
            </div>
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

      {/* Body: Optional Side Navigator + Main Viewport */}
      <div className="relative flex min-h-0 flex-1 overflow-hidden">
        {pdfDoc && (
          <ReaderSidePanel
            open={navOpen}
            tab={navTab}
            onChangeTab={setNavTab}
            onClose={() => setNavOpen(false)}
            pdfDoc={pdfDoc}
            docId={doc.id}
            pageCount={pageCount}
            currentPage={currentPage}
            rotation={rotation}
            outline={outline}
            bookmarks={bookmarks}
            attachments={attachments}
            thumbnailCache={thumbCacheRef.current}
            onJumpToPage={jumpToPage}
            onOpenExternalUrl={handleExternalLink}
            onToggleBookmark={handleToggleBookmark}
            onRenameBookmark={(id, label) => setBookmarks((prev) => renameBookmarkInList(prev, id, label))}
            onDeleteBookmark={(id) => setBookmarks((prev) => prev.filter((b) => b.id !== id))}
            onShowToast={onShowToast}
          />
        )}

        <div
          ref={scrollContainerRef}
          onWheel={handleWheelZoom}
          className="relative flex-1 overflow-auto"
        >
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
              <div
                className={
                  viewMode === 'two-page'
                    ? 'flex min-h-full flex-wrap items-start justify-center gap-4 px-3 py-3 pb-20 lg:flex-nowrap'
                    : 'flex flex-col items-center px-2 py-2 pb-20'
                }
              >
                {visiblePageIndices.map((idx) => (
                  <div
                    key={`${idx}-${viewMode}`}
                    ref={(el) => {
                      pageRefs.current[idx] = el;
                    }}
                  >
                    <PdfPageFrame
                      pdfDoc={pdfDoc}
                      pageIndex={idx}
                      zoom={zoom}
                      rotation={rotation}
                      spreadMode={viewMode === 'two-page'}
                      viewportWidth={viewportWidth}
                      shouldRender={shouldRenderPageCanvas(idx, currentPage, viewMode, lowMemoryMode)}
                      nightMode={prefs.nightModePdf}
                      tool={tool}
                      shapeKind={shapeKind}
                      drawColor={drawColor}
                      drawWidth={drawWidth}
                      highlightColor={highlightColor}
                      fillSignKind={fillSignKind}
                      savedSignature={prefs.savedSignatureDataUrl}
                      annotations={annotations}
                      selectedAnnotation={selectedAnnotation}
                      onSelectAnnotation={setSelectedAnnotation}
                      onAddInk={(stroke) =>
                        commitAnnotations((p) => ({ ...p, inks: [...p.inks, stroke] }))
                      }
                      onAddMarkup={(mark) =>
                        commitAnnotations((p) => ({ ...p, markups: [...p.markups, mark] }))
                      }
                      onAddShape={(shape) =>
                        commitAnnotations((p) => ({ ...p, shapes: [...(p.shapes ?? []), shape] }))
                      }
                      onTapPage={handleTapPage}
                      onSelectComment={(c) => {
                        setActiveComment(c);
                        setReplyDraft('');
                      }}
                      onDeleteItem={(kind, id) => handleDeleteByRef({ kind, id })}
                      onVisible={handleVisible}
                      onInternalLink={handleInternalLink}
                      onExternalLink={handleExternalLink}
                    />
                  </div>
                ))}
              </div>
            )
          )}

          {/* Floating Page Jump & Zoom Indicator */}
          {!readingMode && pdfDoc && (
            <div className="no-print fixed right-4 bottom-[82px] z-20 flex items-center gap-1 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)]/95 px-2 py-1 shadow-md backdrop-blur">
              <button
                type="button"
                disabled={currentPage <= 0}
                onClick={() => jumpToPage(currentPage - getPageStep(viewMode))}
                className="p-1 text-[var(--pc-icon)] disabled:opacity-30"
                aria-label="Previous page"
              >
                <ChevronLeft size={16} />
              </button>
              <form
                onSubmit={(e) => {
                  e.preventDefault();
                  const parsed = parseInt(pageJumpDraft, 10);
                  if (!Number.isNaN(parsed)) {
                    jumpToPage(parsed - 1);
                  } else {
                    setPageJumpDraft(String(currentPage + 1));
                  }
                }}
                className="flex items-center gap-1"
              >
                <input
                  type="text"
                  inputMode="numeric"
                  aria-label="Go to page"
                  value={pageJumpDraft}
                  onChange={(e) => setPageJumpDraft(e.target.value)}
                  className="h-6 w-9 rounded bg-[var(--pc-surface-raised)] text-center tabular-nums text-[12px] font-medium text-[var(--pc-text)] focus:ring-1 focus:ring-[var(--pc-accent)] focus:outline-none"
                />
                <span className="tabular-nums text-[12px] text-[var(--pc-text-secondary)]">
                  / {pageCount}
                </span>
              </form>
              <button
                type="button"
                disabled={currentPage >= pageCount - 1}
                onClick={() => jumpToPage(currentPage + getPageStep(viewMode))}
                className="p-1 text-[var(--pc-icon)] disabled:opacity-30"
                aria-label="Next page"
              >
                <ChevronRight size={16} />
              </button>
              <div className="mx-1 h-4 w-px bg-[var(--pc-divider)]" />
              <button
                type="button"
                onClick={() => setZoom((z) => clampZoom(z - READER_LIMITS.zoomStep))}
                className="p-1 text-[var(--pc-icon)]"
                aria-label="Zoom out"
              >
                <Minus size={14} />
              </button>
              <button
                type="button"
                onClick={() => setZoom(1)}
                title="Reset zoom"
                className="min-w-[40px] text-center tabular-nums text-[11px] font-medium text-[var(--pc-text)]"
              >
                {Math.round(zoom * 100)}%
              </button>
              <button
                type="button"
                onClick={() => setZoom((z) => clampZoom(z + READER_LIMITS.zoomStep))}
                className="p-1 text-[var(--pc-icon)]"
                aria-label="Zoom in"
              >
                <Plus size={14} />
              </button>
            </div>
          )}
        </div>
      </div>

      {/* Contextual Selected Annotation Inspector */}
      {selectedAnnotation && (
        <AnnotationInspector
          selected={selectedAnnotation}
          annotations={annotations}
          onUpdate={commitAnnotations}
          onDelete={handleDeleteByRef}
          onClose={() => setSelectedAnnotation(null)}
          onDownloadAttachment={handleDownloadAttachment}
        />
      )}

      {/* Hidden pickers for attachment & audio annotations */}
      <input
        ref={attachInputRef}
        type="file"
        onChange={handleAttachFileSelected}
        className="hidden"
      />
      <input
        ref={audioInputRef}
        type="file"
        accept="audio/*"
        onChange={handleAudioFileSelected}
        className="hidden"
      />

      {/* Bottom Quick Toolbar */}
      <footer className="no-print flex h-[70px] shrink-0 items-center justify-start gap-0.5 overflow-x-auto border-t border-[var(--pc-divider)] bg-[var(--pc-surface)] px-1.5 sm:justify-evenly">
        {(
          [
            ['comment', 'Comment', MessageSquarePlus],
            ['highlight', 'Markup', Highlighter],
            ['draw', 'Draw', Pencil],
            ['shape', 'Shapes', Shapes],
            ['text', 'Text', Type],
            ['attach', 'Attach', Paperclip],
            ['audio', 'Audio', Mic],
            ['fillSign', 'Sign', Signature],
          ] as const
        ).map(([k, label, Icon]) => {
          const active =
            tool === k ||
            (k === 'highlight' && (tool === 'underline' || tool === 'strike' || tool === 'squiggly')) ||
            (k === 'shape' && (tool === 'arrow' || tool === 'line'));
          return (
            <button
              key={k}
              type="button"
              onClick={() => setTool((prev) => (prev === k ? 'none' : k))}
              className="flex h-full min-w-[54px] shrink-0 flex-1 flex-col items-center justify-center gap-1 rounded-[8px] px-1 transition-colors"
              style={{
                color: active ? 'var(--pc-tool-accent)' : 'var(--pc-icon)',
                backgroundColor: active ? 'var(--pc-pressed)' : 'transparent',
              }}
            >
              <Icon size={20} strokeWidth={active ? 2.2 : 1.8} />
              <span className="whitespace-nowrap text-[10.5px] font-medium">{label}</span>
            </button>
          );
        })}
        <button
          type="button"
          onClick={() => setFormsPanelOpen(true)}
          className="flex h-full min-w-[54px] shrink-0 flex-1 flex-col items-center justify-center gap-1 rounded-[8px] px-1 text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
        >
          <ClipboardList size={20} strokeWidth={1.8} />
          <span className="whitespace-nowrap text-[10.5px] font-medium">Forms</span>
        </button>
        <button
          type="button"
          onClick={() => setMoreOpen(true)}
          className="flex h-full min-w-[54px] shrink-0 flex-1 flex-col items-center justify-center gap-1 rounded-[8px] px-1 text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
        >
          <LayoutGrid size={20} strokeWidth={1.8} />
          <span className="whitespace-nowrap text-[10.5px] font-medium">More</span>
        </button>
      </footer>

      {/* External Link Safety Dialog */}
      {pendingExternalLink && (
        <ExternalLinkDialog
          link={pendingExternalLink}
          onConfirm={(url) => {
            setPendingExternalLink(null);
            // Safe allowlisted external navigation triggered by explicit user confirmation
            const a = document.createElement('a');
            a.href = url;
            a.target = '_blank';
            a.rel = 'noopener noreferrer';
            document.body.appendChild(a);
            a.click();
            a.remove();
          }}
          onClose={() => setPendingExternalLink(null)}
        />
      )}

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

      {/* Forms & Calculations Drawer */}
      {formsPanelOpen && (
        <FormsPanel
          docName={doc.name}
          rawBytes={rawBytes}
          savedFormValues={annotations.formValues ?? {}}
          onChangeFormValues={(nextValues) => {
            commitAnnotations((p) => ({ ...p, formValues: nextValues }));
          }}
          onImportSampleForm={
            onImportSampleForm
              ? (bytes, name) => {
                  setFormsPanelOpen(false);
                  onImportSampleForm(bytes, name);
                }
              : undefined
          }
          onShowToast={onShowToast}
          onClose={() => setFormsPanelOpen(false)}
        />
      )}

      {/* Digital Signatures & PDF Security Drawer */}
      {securityPanelOpen && (
        <SecurityAndSignaturesPanel
          docName={doc.name}
          rawBytes={rawBytes}
          initialTab={securityInitialTab}
          onOpenSignedCopy={
            onImportSampleForm
              ? (bytes, name) => {
                  setSecurityPanelOpen(false);
                  onImportSampleForm(bytes, name);
                }
              : undefined
          }
          onShowToast={onShowToast}
          onClose={() => setSecurityPanelOpen(false)}
        />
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
