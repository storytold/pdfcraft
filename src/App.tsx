import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Upload } from 'lucide-react';
import type {
  AppPreferences,
  DocHistoryEvent,
  FileToolAction,
  HomeTab,
  SearchPrivacySettings,
  StoredDocMeta,
  ViewerTool,
} from './types';
import {
  DEFAULT_PREFS,
  createId,
  deleteDocStorage,
  loadDocBytes,
  loadDocsMeta,
  loadHistoryEvents,
  loadPrefs,
  loadSearchIndex,
  saveDocAnnotations,
  saveDocBytes,
  saveDocsMeta,
  saveHistoryEvents,
  savePrefs,
  saveSearchIndex,
} from './lib/storage';
import {
  createPdfFromImages,
  downloadBytes,
  extractPdfTexts,
  renderPageThumbnail,
} from './lib/pdfEngine';
import {
  DEFAULT_SEARCH_PRIVACY,
  type LocalSearchIndex,
  appendHistoryEvent,
  applyBatchMove,
  applyBatchTag,
  buildSearchIndexEntry,
  buildUniqueCopyName,
  canAccessDocumentBytes,
  findExpiredTrashIds,
  inferFormatFromName,
  isExcludedFromContentIndex,
  moveDocsToTrash,
  normalizeDocMeta,
  purgeContentFromIndex,
  restoreDocsFromTrash,
  transitionPermissionState,
} from './library/localLibrary';
import { NavigationRail, PhoneBottomNav } from './components/AppShellNav';
import { OfflineAiPanel } from './components/OfflineAiPanel';
import { HomeView } from './components/HomeView';
import { DocumentsView, type DocLibraryFilter } from './components/DocumentsView';
import { CreateConvertView } from './components/CreateConvertView';
import { ToolsView } from './components/ToolsView';
import { SettingsView } from './components/SettingsView';
import { PdfViewer } from './components/PdfViewer';
import {
  BatchMoveModal,
  DocumentHistoryModal,
  MoveCopyRenameModal,
  SearchPrivacyModal,
} from './components/LibraryModals';
import {
  CombineModal,
  CompressModal,
  CreatePdfModal,
  ExportModal,
  FileOptionsSheet,
  ProtectInfoModal,
} from './components/ToolModals';
import { DocumentScannerWorkspace } from './components/DocumentScannerWorkspace';
import { OcrWorkspace } from './components/OcrWorkspace';
import { CropPagesModal, OrganizePagesModal } from './components/OrganizeCropModals';
import { PdfEditWorkspace } from './components/PdfEditWorkspace';
import { CreateDocxModal, DocxEditorWorkspace } from './components/DocxEditorWorkspace';
import { CreateXlsxModal, XlsxEditorWorkspace } from './components/XlsxEditorWorkspace';
import { CreatePptxModal, PptxEditorWorkspace } from './components/PptxEditorWorkspace';
import { parseDocxBytes } from './docx/docxCodec';
import { computeDocxStats, extractDocxPlainText } from './docx/docxModel';
import { parseXlsxBytes } from './xlsx/xlsxCodec';
import { computeWorkbookStats, extractWorkbookPlainText } from './xlsx/xlsxModel';
import { parsePptxBytes } from './pptx/pptxCodec';
import { computePresentationStats, extractPresentationPlainText } from './pptx/pptxModel';
import {
  ConversionJobsDrawer,
  DocumentCompareModal,
  DocumentInfoModal,
  SharedWorkspaceBar,
} from './components/SharedWorkspaceBar';
import { UniversalConverterModal } from './components/UniversalConverterModal';
import { ExtendedDocumentWorkspace } from './components/ExtendedDocumentWorkspace';
import { AiModelHubModal } from './components/AiModelHubModal';
import { SyncManagerModal } from './components/SyncManagerModal';
import { BackupRecoveryModal } from './components/BackupRecoveryModal';
import { ProfessionalToolkitModal } from './components/ProfessionalToolkitModal';
import type { ProToolId } from './pro/proToolsTypes';
import { loadAiModelState } from './ai/aiModelStorageBridge';
import type { AIInstalledModelRecord } from './ai/aiModelTypes';
import {
  InMemoryDocumentSource,
  OfficeDocumentAdapter,
  SUPPORTED_OPEN_ACCEPT,
  classifyOpenError,
  getMimeTypeForFormat,
  sharedConversionQueue,
  resolveWorkspaceRoute,
  type ConversionJobSnapshot,
  type DocumentFormat,
} from './document';

function useResolvedDark(theme: AppPreferences['theme']): boolean {
  const [sysDark, setSysDark] = useState(
    () => typeof window !== 'undefined' && window.matchMedia('(prefers-color-scheme: dark)').matches
  );

  useEffect(() => {
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const handler = (e: MediaQueryListEvent) => setSysDark(e.matches);
    mq.addEventListener('change', handler);
    return () => mq.removeEventListener('change', handler);
  }, []);

  if (theme === 'dark') return true;
  if (theme === 'light') return false;
  return sysDark;
}

function actionToViewerTool(action?: FileToolAction): ViewerTool {
  if (action === 'comment') return 'comment';
  if (action === 'fillSign') return 'fillSign';
  if (action === 'edit') return 'text';
  return 'none';
}

function normalizePrefs(raw: AppPreferences): AppPreferences {
  return {
    ...DEFAULT_PREFS,
    ...raw,
    collections: Array.isArray(raw.collections) ? raw.collections : DEFAULT_PREFS.collections,
    tags: Array.isArray(raw.tags) ? raw.tags : DEFAULT_PREFS.tags,
    localFolders: Array.isArray(raw.localFolders) ? raw.localFolders : DEFAULT_PREFS.localFolders,
    recentSearches: Array.isArray(raw.recentSearches) ? raw.recentSearches : [],
    searchPrivacy: {
      ...DEFAULT_SEARCH_PRIVACY,
      ...(raw.searchPrivacy || {}),
      excludedFolders: Array.isArray(raw.searchPrivacy?.excludedFolders)
        ? raw.searchPrivacy.excludedFolders
        : [],
      excludedCollections: Array.isArray(raw.searchPrivacy?.excludedCollections)
        ? raw.searchPrivacy.excludedCollections
        : [],
    },
  };
}

const TEXT_INDEX_DECODER = new TextDecoder('utf-8', { fatal: false });
const INDEXABLE_TEXT_FORMATS = new Set(['txt', 'csv', 'markdown', 'html', 'tsv', 'xml', 'json']);

async function extractSearchableText(fmt: string, bytes: Uint8Array): Promise<string> {
  if (fmt === 'pdf') {
    const pages = await extractPdfTexts(bytes);
    return pages.join(' ');
  }
  if (fmt === 'docx') {
    const parsed = await parseDocxBytes(bytes);
    return extractDocxPlainText(parsed);
  }
  if (fmt === 'xlsx') {
    const parsed = await parseXlsxBytes(bytes);
    return extractWorkbookPlainText(parsed);
  }
  if (fmt === 'pptx') {
    const parsed = await parsePptxBytes(bytes);
    return extractPresentationPlainText(parsed);
  }
  if (INDEXABLE_TEXT_FORMATS.has(fmt)) {
    return TEXT_INDEX_DECODER.decode(bytes).slice(0, 200_000);
  }
  return '';
}

const EXTENDED_WORKSPACE_FORMATS = new Set([
  'rtf',
  'odt',
  'ods',
  'odp',
  'epub',
  'xml',
  'json',
  'tsv',
  'txt',
  'csv',
  'markdown',
  'html',
]);

export default function App() {
  const [prefs, setPrefs] = useState<AppPreferences>(() => normalizePrefs(loadPrefs()));
  const [docs, setDocs] = useState<StoredDocMeta[]>(() => loadDocsMeta());
  const [historyEvents, setHistoryEvents] = useState<DocHistoryEvent[]>(() => loadHistoryEvents());
  const [searchIndex, setSearchIndex] = useState<LocalSearchIndex>(() => loadSearchIndex());
  const [isIndexing, setIsIndexing] = useState(false);

  const [homeTab, setHomeTab] = useState<HomeTab>('home');
  const [activeDocId, setActiveDocId] = useState<string | null>(null);
  const [viewerInitialTool, setViewerInitialTool] = useState<ViewerTool>('none');
  const [viewerReadAloud, setViewerReadAloud] = useState(false);
  const [refreshToken, setRefreshToken] = useState(0);

  const [docPreset, setDocPreset] = useState<{
    filter: DocLibraryFilter;
    collection: string | null;
    nonce: number;
  }>({ filter: 'all', collection: null, nonce: 0 });

  const [aiOpen, setAiOpen] = useState(false);
  const [aiWidth, setAiWidth] = useState(320);

  const [isImporting, setIsImporting] = useState(false);
  const [importError, setImportError] = useState<string | null>(null);
  const [isDragging, setIsDragging] = useState(false);
  const dragDepthRef = useRef(0);

  // Modals & sheets
  const [createOpen, setCreateOpen] = useState(false);
  const [createDocxOpen, setCreateDocxOpen] = useState(false);
  const [createXlsxOpen, setCreateXlsxOpen] = useState(false);
  const [createPptxOpen, setCreatePptxOpen] = useState(false);
  const [scanOpen, setScanOpen] = useState(false);
  const [ocrState, setOcrState] = useState<{ open: boolean; initialDoc: StoredDocMeta | null }>({
    open: false,
    initialDoc: null,
  });
  const [combineOpen, setCombineOpen] = useState(false);
  const [combineInitialIds, setCombineInitialIds] = useState<string[] | undefined>();
  const [menuDoc, setMenuDoc] = useState<StoredDocMeta | null>(null);
  const [organizeDoc, setOrganizeDoc] = useState<StoredDocMeta | null>(null);
  const [cropState, setCropState] = useState<{ doc: StoredDocMeta; page: number } | null>(null);
  const [editWorkspaceState, setEditWorkspaceState] = useState<{ doc: StoredDocMeta; page: number } | null>(null);
  const [compressDoc, setCompressDoc] = useState<StoredDocMeta | null>(null);
  const [exportDoc, setExportDoc] = useState<StoredDocMeta | null>(null);
  const [protectDoc, setProtectDoc] = useState<StoredDocMeta | null>(null);

  // PC-016 shared workspace overlays & background conversion jobs
  const [conversionJobs, setConversionJobs] = useState<readonly ConversionJobSnapshot[]>([]);
  const [jobsDrawerOpen, setJobsDrawerOpen] = useState(false);
  const [compareDoc, setCompareDoc] = useState<StoredDocMeta | null>(null);
  const [infoDoc, setInfoDoc] = useState<StoredDocMeta | null>(null);
  const [converterState, setConverterState] = useState<{ open: boolean; initialDoc: StoredDocMeta | null }>({
    open: false,
    initialDoc: null,
  });
  // PC-022 AI Model Hub state
  const [modelHubOpen, setModelHubOpen] = useState(false);
  const [syncManagerOpen, setSyncManagerOpen] = useState(false);
  const [backupOpen, setBackupOpen] = useState(false);
  const [proToolkit, setProToolkit] = useState<{ open: boolean; tool: ProToolId }>({ open: false, tool: 'split' });
  const [activeAiModel, setActiveAiModel] = useState<AIInstalledModelRecord | null>(null);
  const [modelRefreshToken, setModelRefreshToken] = useState(0);

  useEffect(() => {
    let active = true;
    loadAiModelState().then((st) => {
      if (!active) return;
      const found = st.models.find((m) => m.isActive && m.category === 'llm') ?? null;
      setActiveAiModel(found);
    });
    return () => {
      active = false;
    };
  }, []);

  const docsRef = useRef<StoredDocMeta[]>(docs);
  docsRef.current = docs;

  useEffect(() => {
    return sharedConversionQueue.subscribe((jobs) => setConversionJobs(jobs));
  }, []);

  // PC-006 library modals
  const [fileOpModal, setFileOpModal] = useState<{
    mode: 'rename' | 'move' | 'copy';
    doc: StoredDocMeta;
  } | null>(null);
  const [historyTarget, setHistoryTarget] = useState<{ open: boolean; doc: StoredDocMeta | null }>({
    open: false,
    doc: null,
  });
  const [privacyModalOpen, setPrivacyModalOpen] = useState(false);
  const [batchMoveIds, setBatchMoveIds] = useState<string[] | null>(null);

  const [toast, setToast] = useState<string | null>(null);
  const pendingFileToolRef = useRef<FileToolAction>('open');
  const pdfInputRef = useRef<HTMLInputElement>(null);
  const photoInputRef = useRef<HTMLInputElement>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);

  const dark = useResolvedDark(prefs.theme);

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', dark ? 'dark' : 'light');
  }, [dark]);

  useEffect(() => {
    savePrefs(prefs);
  }, [prefs]);

  useEffect(() => {
    saveDocsMeta(docs);
  }, [docs]);

  useEffect(() => {
    saveHistoryEvents(historyEvents);
  }, [historyEvents]);

  useEffect(() => {
    saveSearchIndex(searchIndex);
  }, [searchIndex]);

  // Sweep expired items from Recently Deleted automatically on startup
  useEffect(() => {
    const expired = findExpiredTrashIds(docs, prefs.trashRetentionDays);
    if (expired.length === 0) return;
    Promise.all(expired.map((id) => deleteDocStorage(id).catch(() => {}))).then(() => {
      setDocs((prev) => prev.filter((d) => !expired.includes(d.id)));
      setSearchIndex((prev) => {
        const next = { ...prev };
        for (const id of expired) delete next[id];
        return next;
      });
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    setTimeout(() => {
      setToast((curr) => (curr === msg ? null : curr));
    }, 2600);
  }, []);

  const recordEvent = useCallback(
    (docId: string, docName: string, action: DocHistoryEvent['action'], detail?: string) => {
      setHistoryEvents((prev) => appendHistoryEvent(prev, { docId, docName, action, detail }));
    },
    []
  );

  const updatePrefs = useCallback((patch: Partial<AppPreferences>) => {
    setPrefs((p) => ({ ...p, ...patch }));
  }, []);

  const indexDocumentContentIfAllowed = useCallback(
    async (doc: StoredDocMeta, bytes: Uint8Array, privacy: SearchPrivacySettings) => {
      let extracted = '';
      const fmt = doc.format || inferFormatFromName(doc.name);
      if (!isExcludedFromContentIndex(doc, privacy)) {
        try {
          extracted = await extractSearchableText(fmt, bytes);
        } catch {
          extracted = '';
        }
      }
      const entry = buildSearchIndexEntry(doc, privacy, extracted);
      setSearchIndex((prev) => ({ ...prev, [doc.id]: entry }));
      if (extracted) {
        setDocs((prev) =>
          prev.map((d) => (d.id === doc.id ? { ...d, contentIndexedAt: entry.indexedAt } : d))
        );
      }
    },
    []
  );

  const storeNewPdf = useCallback(
    async (
      name: string,
      bytes: Uint8Array,
      openWith?: FileToolAction,
      metaOverrides?: Partial<StoredDocMeta>
    ): Promise<StoredDocMeta> => {
      const id = createId();
      await saveDocBytes(id, bytes);
      let thumb: string | undefined;
      let pageCount = 1;
      try {
        const res = await renderPageThumbnail(bytes, 0, 180);
        thumb = res.dataUrl;
        pageCount = res.pageCount;
      } catch {
        // Store even if thumbnail rendering fails
      }
      const now = Date.now();
      const meta = normalizeDocMeta({
        id,
        name,
        size: bytes.byteLength,
        pageCount,
        createdAt: now,
        updatedAt: now,
        openedAt: now,
        starred: false,
        favorite: false,
        folder: 'Browser Storage',
        localFolder: 'General',
        format: inferFormatFromName(name),
        thumbnailDataUrl: thumb,
        sourceKind: 'indexeddb',
        permissionState: 'granted',
        version: 1,
        ...metaOverrides,
      });
      setDocs((prev) => [meta, ...prev]);
      recordEvent(meta.id, meta.name, 'imported');
      void indexDocumentContentIfAllowed(meta, bytes, prefs.searchPrivacy);

      if (openWith === 'organize') setOrganizeDoc(meta);
      else if (openWith === 'crop') setCropState({ doc: meta, page: 0 });
      else if (openWith === 'compress') setCompressDoc(meta);
      else if (openWith === 'export') setExportDoc(meta);
      else if (openWith === 'protect') setProtectDoc(meta);
      else if (openWith !== undefined) {
        setViewerInitialTool(actionToViewerTool(openWith));
        setViewerReadAloud(openWith === 'readAloud');
        setActiveDocId(meta.id);
      }
      return meta;
    },
    [indexDocumentContentIfAllowed, prefs.searchPrivacy, recordEvent]
  );

  const storeNewDocx = useCallback(
    async (
      name: string,
      bytes: Uint8Array,
      openNow = true,
      metaOverrides?: Partial<StoredDocMeta>
    ): Promise<StoredDocMeta> => {
      const id = createId();
      await saveDocBytes(id, bytes);
      let pageCount = 1;
      let author = '';
      let subject = '';
      try {
        const parsed = await parseDocxBytes(bytes);
        author = parsed.metadata.author;
        subject = parsed.metadata.subject;
        const stats = computeDocxStats(parsed);
        pageCount = Math.max(1, Math.ceil(stats.words / 350), parsed.blocks.filter((b) => b.kind === 'pageBreak').length + 1);
      } catch {
        // Keep defaults if inspection fails
      }
      const now = Date.now();
      const meta = normalizeDocMeta({
        id,
        name: name.toLowerCase().endsWith('.docx') ? name : `${name}.docx`,
        size: bytes.byteLength,
        pageCount,
        createdAt: now,
        updatedAt: now,
        openedAt: now,
        starred: false,
        favorite: false,
        folder: 'Browser Storage',
        localFolder: 'General',
        format: 'docx',
        author: author || undefined,
        subject: subject || undefined,
        sourceKind: 'indexeddb',
        permissionState: 'granted',
        version: 1,
        ...metaOverrides,
      });
      setDocs((prev) => [meta, ...prev]);
      recordEvent(meta.id, meta.name, 'imported', 'Native DOCX');
      void indexDocumentContentIfAllowed(meta, bytes, prefs.searchPrivacy);
      if (openNow) setActiveDocId(meta.id);
      return meta;
    },
    [indexDocumentContentIfAllowed, prefs.searchPrivacy, recordEvent]
  );

  const storeNewXlsx = useCallback(
    async (
      name: string,
      bytes: Uint8Array,
      openNow = true,
      metaOverrides?: Partial<StoredDocMeta>
    ): Promise<StoredDocMeta> => {
      const id = createId();
      await saveDocBytes(id, bytes);
      let pageCount = 1;
      let author = '';
      let subject = '';
      try {
        const parsed = await parseXlsxBytes(bytes);
        author = parsed.metadata.author;
        subject = parsed.metadata.subject;
        const stats = computeWorkbookStats(parsed);
        pageCount = Math.max(1, stats.sheetCount);
      } catch {
        // Keep defaults if inspection fails
      }
      const now = Date.now();
      const meta = normalizeDocMeta({
        id,
        name: name.toLowerCase().endsWith('.xlsx') ? name : `${name}.xlsx`,
        size: bytes.byteLength,
        pageCount,
        createdAt: now,
        updatedAt: now,
        openedAt: now,
        starred: false,
        favorite: false,
        folder: 'Browser Storage',
        localFolder: 'General',
        format: 'xlsx',
        author: author || undefined,
        subject: subject || undefined,
        sourceKind: 'indexeddb',
        permissionState: 'granted',
        version: 1,
        ...metaOverrides,
      });
      setDocs((prev) => [meta, ...prev]);
      recordEvent(meta.id, meta.name, 'imported', 'Native XLSX');
      void indexDocumentContentIfAllowed(meta, bytes, prefs.searchPrivacy);
      if (openNow) setActiveDocId(meta.id);
      return meta;
    },
    [indexDocumentContentIfAllowed, prefs.searchPrivacy, recordEvent]
  );

  const storeNewPptx = useCallback(
    async (
      name: string,
      bytes: Uint8Array,
      openNow = true,
      metaOverrides?: Partial<StoredDocMeta>
    ): Promise<StoredDocMeta> => {
      const id = createId();
      await saveDocBytes(id, bytes);
      let pageCount = 1;
      let author = '';
      let subject = '';
      try {
        const parsed = await parsePptxBytes(bytes);
        author = parsed.metadata.author;
        subject = parsed.metadata.subject;
        const stats = computePresentationStats(parsed);
        pageCount = Math.max(1, stats.slideCount);
      } catch {
        // Keep defaults if inspection fails
      }
      const now = Date.now();
      const meta = normalizeDocMeta({
        id,
        name: name.toLowerCase().endsWith('.pptx') ? name : `${name}.pptx`,
        size: bytes.byteLength,
        pageCount,
        createdAt: now,
        updatedAt: now,
        openedAt: now,
        starred: false,
        favorite: false,
        folder: 'Browser Storage',
        localFolder: 'General',
        format: 'pptx',
        author: author || undefined,
        subject: subject || undefined,
        sourceKind: 'indexeddb',
        permissionState: 'granted',
        version: 1,
        ...metaOverrides,
      });
      setDocs((prev) => [meta, ...prev]);
      recordEvent(meta.id, meta.name, 'imported', 'Native PPTX');
      void indexDocumentContentIfAllowed(meta, bytes, prefs.searchPrivacy);
      if (openNow) setActiveDocId(meta.id);
      return meta;
    },
    [indexDocumentContentIfAllowed, prefs.searchPrivacy, recordEvent]
  );

  const storeExtendedDoc = useCallback(
    async (
      name: string,
      bytes: Uint8Array,
      format: DocumentFormat,
      openNow = false,
      metaOverrides?: Partial<StoredDocMeta>
    ): Promise<StoredDocMeta> => {
      const id = createId();
      await saveDocBytes(id, bytes);
      const now = Date.now();
      const meta = normalizeDocMeta({
        id,
        name,
        size: bytes.byteLength,
        pageCount: 1,
        createdAt: now,
        updatedAt: now,
        openedAt: now,
        starred: false,
        favorite: false,
        folder: 'Browser Storage',
        localFolder: 'General',
        format,
        sourceKind: 'indexeddb',
        permissionState: 'granted',
        version: 1,
        ...metaOverrides,
      });
      setDocs((prev) => [meta, ...prev]);
      recordEvent(meta.id, meta.name, 'imported', `Imported ${format.toUpperCase()} document`);
      void indexDocumentContentIfAllowed(meta, bytes, prefs.searchPrivacy);
      if (openNow) setActiveDocId(meta.id);
      return meta;
    },
    [indexDocumentContentIfAllowed, prefs.searchPrivacy, recordEvent]
  );

  const storeDocumentByRoute = useCallback(
    async (
      name: string,
      bytes: Uint8Array,
      openNow = false,
      metaOverrides?: Partial<StoredDocMeta>
    ): Promise<StoredDocMeta> => {
      const route = resolveWorkspaceRoute(bytes, name);
      if (route.workspace === 'docx-editor') {
        return storeNewDocx(name, bytes, openNow, metaOverrides);
      }
      if (route.workspace === 'xlsx-editor') {
        return storeNewXlsx(name, bytes, openNow, metaOverrides);
      }
      if (route.workspace === 'pptx-editor') {
        return storeNewPptx(name, bytes, openNow, metaOverrides);
      }
      if (route.workspace === 'extended-preview') {
        return storeExtendedDoc(name, bytes, route.format, openNow, metaOverrides);
      }
      return storeNewPdf(name, bytes, openNow ? 'open' : undefined, metaOverrides);
    },
    [storeExtendedDoc, storeNewDocx, storeNewPdf, storeNewPptx, storeNewXlsx]
  );

  const openDoc = useCallback(
    (doc: StoredDocMeta, tool?: FileToolAction) => {
      if (!canAccessDocumentBytes(doc)) {
        showToast('Access revoked. Re-grant access in the inspector to open this file.');
        return;
      }
      setDocs((prev) => prev.map((d) => (d.id === doc.id ? { ...d, openedAt: Date.now() } : d)));
      recordEvent(doc.id, doc.name, 'opened');
      if (tool === 'organize') {
        setOrganizeDoc(doc);
      } else if (tool === 'crop') {
        setCropState({ doc, page: 0 });
      } else if (tool === 'compress') {
        setCompressDoc(doc);
      } else if (tool === 'export') {
        setExportDoc(doc);
      } else if (tool === 'protect') {
        setProtectDoc(doc);
      } else {
        setViewerInitialTool(actionToViewerTool(tool));
        setViewerReadAloud(tool === 'readAloud');
        setActiveDocId(doc.id);
      }
    },
    [recordEvent, showToast]
  );

  const triggerBrowse = useCallback((tool: FileToolAction = 'open') => {
    pendingFileToolRef.current = tool;
    pdfInputRef.current?.click();
  }, []);

  const importFiles = useCallback(
    async (fileList: FileList | File[], tool: FileToolAction = 'open') => {
      const files = Array.from(fileList);
      if (files.length === 0) return;
      setImportError(null);
      setIsImporting(true);
      try {
        const workingDocs = [...docs];
        const imageFiles: File[] = [];
        const unsupportedMessages: string[] = [];
        let openedCount = 0;

        for (let i = 0; i < files.length; i++) {
          const file = files[i]!;
          const buf = await file.arrayBuffer();
          const bytes = new Uint8Array(buf);
          const route = resolveWorkspaceRoute(bytes, file.name, file.type);

          if (route.workspace === 'convert-image-to-pdf') {
            imageFiles.push(file);
            continue;
          }

          if (route.workspace === 'unsupported') {
            unsupportedMessages.push(
              route.recoveryHint ?? `"${file.name}" is not supported yet.`
            );
            continue;
          }

          const collision = workingDocs.some(
            (d) =>
              !d.deletedAt &&
              d.folder === 'Browser Storage' &&
              (d.localFolder || 'General') === 'General' &&
              d.name.toLowerCase() === file.name.toLowerCase()
          );
          const finalName = collision
            ? buildUniqueCopyName(workingDocs, file.name, 'Browser Storage', 'General')
            : file.name;
          const makeActive = openedCount === 0;

          if (route.workspace === 'pptx-editor') {
            const created = await storeNewPptx(finalName, bytes, makeActive);
            workingDocs.push(created);
            openedCount++;
          } else if (route.workspace === 'xlsx-editor') {
            const created = await storeNewXlsx(finalName, bytes, makeActive);
            workingDocs.push(created);
            openedCount++;
          } else if (route.workspace === 'docx-editor') {
            const created = await storeNewDocx(finalName, bytes, makeActive);
            workingDocs.push(created);
            openedCount++;
          } else if (route.workspace === 'extended-preview') {
            const extMeta = await storeExtendedDoc(finalName, bytes, route.format, makeActive);
            workingDocs.push(extMeta);
            openedCount++;
          } else if (route.workspace === 'pdf-viewer') {
            const created = await storeNewPdf(finalName, bytes, makeActive ? tool : undefined);
            workingDocs.push(created);
            openedCount++;
          }

          if (route.recoveryHint && makeActive) {
            showToast(route.recoveryHint);
          }
        }

        if (imageFiles.length > 0) {
          const urls = await Promise.all(
            imageFiles.map(
              (f) =>
                new Promise<string>((resolve, reject) => {
                  const r = new FileReader();
                  r.onload = () => resolve(r.result as string);
                  r.onerror = () => reject(r.error);
                  r.readAsDataURL(f);
                })
            )
          );
          const bytes = await createPdfFromImages(urls);
          const outName = `Photos ${new Date().toISOString().slice(0, 10)}.pdf`;
          await storeNewPdf(outName, bytes, 'open');
          openedCount++;
          showToast(`Created ${outName}`);
        } else if (openedCount === 1 && files.length === 1) {
          showToast(`Opened ${files[0]!.name}`);
        } else if (openedCount > 1) {
          showToast(`Imported ${openedCount} files into their native workspaces`);
        }

        if (unsupportedMessages.length > 0) {
          setImportError(unsupportedMessages[0]!);
        }
      } catch (err) {
        const info = classifyOpenError(err, files[0]?.name ?? 'document');
        setImportError(`${info.message} ${info.recoveryHint}`);
      } finally {
        setIsImporting(false);
      }
    },
    [docs, showToast, storeExtendedDoc, storeNewDocx, storeNewPdf, storeNewPptx, storeNewXlsx]
  );

  const handleFilePicked = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const files = e.target.files;
    if (files && files.length > 0) {
      await importFiles(files, pendingFileToolRef.current);
    }
    e.target.value = '';
  };

  const handlePhotosPicked = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const files = e.target.files;
    if (files && files.length > 0) {
      await importFiles(files, 'open');
    }
    e.target.value = '';
  };

  const handleDragEnter = (e: React.DragEvent) => {
    if (!e.dataTransfer.types.includes('Files')) return;
    e.preventDefault();
    dragDepthRef.current += 1;
    setIsDragging(true);
  };

  const handleDragOver = (e: React.DragEvent) => {
    if (!e.dataTransfer.types.includes('Files')) return;
    e.preventDefault();
  };

  const handleDragLeave = (e: React.DragEvent) => {
    e.preventDefault();
    dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
    if (dragDepthRef.current === 0) setIsDragging(false);
  };

  const handleDrop = async (e: React.DragEvent) => {
    e.preventDefault();
    dragDepthRef.current = 0;
    setIsDragging(false);
    if (e.dataTransfer.files?.length) {
      await importFiles(e.dataTransfer.files, 'open');
    }
  };

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const isEditing =
        target &&
        (target.tagName === 'INPUT' ||
          target.tagName === 'TEXTAREA' ||
          target.tagName === 'SELECT' ||
          target.isContentEditable);

      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'o') {
        e.preventDefault();
        triggerBrowse('open');
        return;
      }

      if (e.key === 'Escape') {
        if (e.defaultPrevented) return;
        if (fileOpModal) setFileOpModal(null);
        else if (historyTarget.open) setHistoryTarget({ open: false, doc: null });
        else if (privacyModalOpen) setPrivacyModalOpen(false);
        else if (batchMoveIds) setBatchMoveIds(null);
        else if (modelHubOpen) {
          setModelHubOpen(false);
          setModelRefreshToken((n) => n + 1);
        } else if (syncManagerOpen) setSyncManagerOpen(false);
        else if (backupOpen) setBackupOpen(false);
        else if (proToolkit.open) setProToolkit((s) => ({ ...s, open: false }));
        else if (ocrState.open) setOcrState({ open: false, initialDoc: null });
        else if (createOpen) setCreateOpen(false);
        else if (createDocxOpen) setCreateDocxOpen(false);
        else if (createXlsxOpen) setCreateXlsxOpen(false);
        else if (createPptxOpen) setCreatePptxOpen(false);
        else if (scanOpen) setScanOpen(false);
        else if (combineOpen) setCombineOpen(false);
        else if (menuDoc) setMenuDoc(null);
        else if (organizeDoc) setOrganizeDoc(null);
        else if (cropState) setCropState(null);
        else if (editWorkspaceState) setEditWorkspaceState(null);
        else if (compressDoc) setCompressDoc(null);
        else if (exportDoc) setExportDoc(null);
        else if (compareDoc) setCompareDoc(null);
        else if (infoDoc) setInfoDoc(null);
        else if (converterState.open) setConverterState({ open: false, initialDoc: null });
        else if (jobsDrawerOpen) setJobsDrawerOpen(false);
        else if (protectDoc) setProtectDoc(null);
        else if (aiOpen) setAiOpen(false);
        else if (activeDocId) setActiveDocId(null);
        return;
      }

      if (isEditing || activeDocId) return;

      const tabMap: Record<string, HomeTab> = {
        '1': 'home',
        '2': 'documents',
        '3': 'create',
        '4': 'tools',
        '5': 'settings',
      };
      if (tabMap[e.key]) {
        setHomeTab(tabMap[e.key]);
      } else if (e.key === '/') {
        e.preventDefault();
        setHomeTab('documents');
        setTimeout(() => searchInputRef.current?.focus(), 40);
      } else if (e.key.toLowerCase() === 'n' && !e.metaKey && !e.ctrlKey && !e.altKey) {
        e.preventDefault();
        setCreateOpen(true);
      }
    };

    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [
    activeDocId,
    aiOpen,
    backupOpen,
    batchMoveIds,
    combineOpen,
    compareDoc,
    compressDoc,
    converterState.open,
    createOpen,
    createDocxOpen,
    createXlsxOpen,
    createPptxOpen,
    cropState,
    editWorkspaceState,
    exportDoc,
    fileOpModal,
    historyTarget.open,
    infoDoc,
    jobsDrawerOpen,
    menuDoc,
    modelHubOpen,
    ocrState.open,
    organizeDoc,
    privacyModalOpen,
    proToolkit.open,
    protectDoc,
    scanOpen,
    syncManagerOpen,
    triggerBrowse,
  ]);

  const handleToggleStar = useCallback(
    (docId: string) => {
      const target = docs.find((d) => d.id === docId);
      setDocs((prev) => prev.map((d) => (d.id === docId ? { ...d, starred: !d.starred } : d)));
      if (target) recordEvent(docId, target.name, target.starred ? 'unpinned' : 'pinned');
    },
    [docs, recordEvent]
  );

  const handleToggleFavorite = useCallback(
    (docId: string) => {
      const target = docs.find((d) => d.id === docId);
      setDocs((prev) => prev.map((d) => (d.id === docId ? { ...d, favorite: !d.favorite } : d)));
      if (target) recordEvent(docId, target.name, target.favorite ? 'unfavorited' : 'favorited');
    },
    [docs, recordEvent]
  );

  const handleAssignCollection = useCallback(
    (docId: string, collection: string) => {
      const target = docs.find((d) => d.id === docId);
      setDocs((prev) =>
        prev.map((d) => (d.id === docId ? { ...d, folder: collection, updatedAt: Date.now() } : d))
      );
      if (target) recordEvent(docId, target.name, 'moved', `Collection: ${collection}`);
      showToast(collection === 'Browser Storage' ? 'Removed from collection' : `Moved to ${collection}`);
    },
    [docs, recordEvent, showToast]
  );

  const handleAssignLocalFolder = useCallback(
    (docId: string, folder: string) => {
      const target = docs.find((d) => d.id === docId);
      setDocs((prev) =>
        prev.map((d) =>
          d.id === docId ? { ...d, localFolder: folder, updatedAt: Date.now() } : d
        )
      );
      if (target) recordEvent(docId, target.name, 'moved', `Folder: ${folder}`);
      showToast(`Moved to folder ${folder}`);
    },
    [docs, recordEvent, showToast]
  );

  const handleCreateCollection = useCallback(
    (rawName: string) => {
      const name = rawName.trim();
      if (!name) return;
      setPrefs((prev) =>
        prev.collections.some((c) => c.toLowerCase() === name.toLowerCase())
          ? prev
          : { ...prev, collections: [...prev.collections, name] }
      );
      showToast(`Collection “${name}” created`);
    },
    [showToast]
  );

  const handleDeleteCollection = useCallback(
    (name: string) => {
      setPrefs((prev) => ({
        ...prev,
        collections: prev.collections.filter((c) => c !== name),
      }));
      setDocs((prev) =>
        prev.map((d) => (d.folder === name ? { ...d, folder: 'Browser Storage' } : d))
      );
      showToast(`Removed collection “${name}”`);
    },
    [showToast]
  );

  const handleCreateTag = useCallback(
    (rawName: string) => {
      const name = rawName.trim();
      if (!name) return;
      setPrefs((prev) =>
        prev.tags.some((t) => t.toLowerCase() === name.toLowerCase())
          ? prev
          : { ...prev, tags: [...prev.tags, name] }
      );
      showToast(`Tag “${name}” created`);
    },
    [showToast]
  );

  const handleCreateLocalFolder = useCallback(
    (rawName: string) => {
      const name = rawName.trim();
      if (!name) return;
      setPrefs((prev) =>
        prev.localFolders.some((f) => f.toLowerCase() === name.toLowerCase())
          ? prev
          : { ...prev, localFolders: [...prev.localFolders, name] }
      );
      showToast(`Folder “${name}” created`);
    },
    [showToast]
  );

  const handleAddTagToDoc = useCallback(
    (docId: string, rawTag: string) => {
      const tag = rawTag.trim();
      if (!tag) return;
      const target = docs.find((d) => d.id === docId);
      setPrefs((prev) =>
        prev.tags.some((t) => t.toLowerCase() === tag.toLowerCase())
          ? prev
          : { ...prev, tags: [...prev.tags, tag] }
      );
      setDocs((prev) =>
        prev.map((d) =>
          d.id === docId
            ? { ...d, tags: Array.from(new Set([...(d.tags || []), tag])), updatedAt: Date.now() }
            : d
        )
      );
      if (target) recordEvent(docId, target.name, 'tagged', `Added #${tag}`);
    },
    [docs, recordEvent]
  );

  const handleRemoveTagFromDoc = useCallback(
    (docId: string, tag: string) => {
      setDocs((prev) =>
        prev.map((d) =>
          d.id === docId
            ? { ...d, tags: (d.tags || []).filter((t) => t !== tag), updatedAt: Date.now() }
            : d
        )
      );
    },
    []
  );

  const handleDuplicateDoc = useCallback(
    async (doc: StoredDocMeta) => {
      const bytes = await loadDocBytes(doc.id);
      if (!bytes) {
        showToast('Could not read original document bytes.');
        return;
      }
      const route = resolveWorkspaceRoute(bytes, doc.name);
      const copyName = buildUniqueCopyName(docs, doc.name, doc.folder, doc.localFolder || 'General');
      const opts = {
        folder: doc.folder,
        localFolder: doc.localFolder || 'General',
        tags: doc.tags ? [...doc.tags] : [],
      };
      const created =
        route.format === 'docx'
          ? await storeNewDocx(copyName, bytes, false, opts)
          : route.format === 'xlsx'
            ? await storeNewXlsx(copyName, bytes, false, opts)
            : route.format === 'pptx'
              ? await storeNewPptx(copyName, bytes, false, opts)
              : await storeNewPdf(copyName, bytes, undefined, opts);
      recordEvent(created.id, created.name, 'duplicated', `Preserved ${route.format.toUpperCase()} from ${doc.name}`);
      showToast(`Duplicated as ${copyName}`);
    },
    [docs, recordEvent, showToast, storeNewDocx, storeNewPdf, storeNewPptx, storeNewXlsx]
  );

  const handleStartBackgroundConvert = useCallback(
    (doc: StoredDocMeta, targetFormat: DocumentFormat) => {
      const sourceFmt = (doc.format || inferFormatFromName(doc.name)) as DocumentFormat;
      if (sourceFmt !== 'docx' && sourceFmt !== 'xlsx' && sourceFmt !== 'pptx') {
        setExportDoc(doc);
        return;
      }
      const officeAdapter = new OfficeDocumentAdapter();
      sharedConversionQueue.enqueue({
        sourceDocId: doc.id,
        sourceName: doc.name,
        sourceFormat: sourceFmt,
        targetFormat,
        executor: async ({ token, onProgress }) => {
          const bytes = await loadDocBytes(doc.id);
          if (!bytes) {
            throw new Error(`Could not load bytes for "${doc.name}".`);
          }
          const source = new InMemoryDocumentSource({
            id: doc.id,
            displayName: doc.name,
            bytes,
            mimeTypeHint: getMimeTypeForFormat(sourceFmt),
          });
          const result = await officeAdapter.convert({
            source,
            targetFormat,
            cancellationToken: token,
            onProgress,
          });
          token.throwIfCancelled();

          if (targetFormat === 'pdf') {
            const currentDocs = docsRef.current;
            const targetFolder = doc.localFolder || 'General';
            const hasConflict = currentDocs.some(
              (d) =>
                !d.deletedAt &&
                d.folder === doc.folder &&
                (d.localFolder || 'General') === targetFolder &&
                d.name.toLowerCase() === result.suggestedFileName.toLowerCase()
            );
            const pdfName = hasConflict
              ? buildUniqueCopyName(currentDocs, result.suggestedFileName, doc.folder, targetFolder)
              : result.suggestedFileName;
            const saved = await storeNewPdf(pdfName, result.bytes, undefined, {
              folder: doc.folder,
              localFolder: doc.localFolder || 'General',
            });
            docsRef.current = [saved, ...docsRef.current];
            recordEvent(saved.id, saved.name, 'exported', `Converted from ${doc.name}`);
            showToast(`Converted to ${saved.name}`);
            return { result, outputDocId: saved.id, outputName: saved.name };
          }

          downloadBytes(result.bytes, result.suggestedFileName, result.mimeType);
          recordEvent(doc.id, doc.name, 'exported', `Exported ${targetFormat.toUpperCase()}`);
          showToast(`Exported ${result.suggestedFileName}`);
          return { result, outputName: result.suggestedFileName };
        },
      });
      setJobsDrawerOpen(true);
    },
    [recordEvent, showToast, storeNewPdf]
  );

  const handleShareDoc = useCallback(
    async (doc: StoredDocMeta) => {
      if (!canAccessDocumentBytes(doc)) {
        showToast('Access revoked. Re-grant access before sharing this document.');
        return;
      }
      try {
        const bytes = await loadDocBytes(doc.id);
        if (!bytes) {
          showToast('Document bytes unavailable to share.');
          return;
        }
        const route = resolveWorkspaceRoute(bytes, doc.name);
        const mime = getMimeTypeForFormat(route.format);
        const file = new File([bytes.slice()], doc.name, { type: mime });
        if (typeof navigator !== 'undefined' && navigator.share && navigator.canShare?.({ files: [file] })) {
          await navigator.share({ title: doc.name, files: [file] });
          recordEvent(doc.id, doc.name, 'shared', 'Web Share');
          return;
        }
        downloadBytes(bytes, doc.name, mime);
        recordEvent(doc.id, doc.name, 'shared', 'Downloaded for sharing');
        showToast('Downloaded file for sharing');
      } catch {
        // User cancelled share sheet silently
      }
    },
    [recordEvent, showToast]
  );

  // Soft-delete -> Recently Deleted (protects against accidental loss)
  const handleTrashDocs = useCallback(
    (ids: string[]) => {
      if (ids.length === 0) return;
      const targets = docs.filter((d) => ids.includes(d.id) && !d.deletedAt);
      setDocs((prev) => moveDocsToTrash(prev, ids));
      if (activeDocId && ids.includes(activeDocId)) setActiveDocId(null);
      for (const t of targets) recordEvent(t.id, t.name, 'trashed');
      showToast(
        ids.length === 1
          ? 'Moved to Recently deleted'
          : `Moved ${ids.length} documents to Recently deleted`
      );
    },
    [activeDocId, docs, recordEvent, showToast]
  );

  const handleRestoreDocs = useCallback(
    (ids: string[]) => {
      const targets = docs.filter((d) => ids.includes(d.id) && d.deletedAt);
      setDocs((prev) => restoreDocsFromTrash(prev, ids));
      for (const t of targets) recordEvent(t.id, t.name, 'restored');
      showToast(ids.length === 1 ? 'Document restored' : `${ids.length} documents restored`);
    },
    [docs, recordEvent, showToast]
  );

  const handlePermanentDeleteDocs = useCallback(
    async (ids: string[]) => {
      const targets = docs.filter((d) => ids.includes(d.id));
      await Promise.all(ids.map((id) => deleteDocStorage(id).catch(() => {})));
      setDocs((prev) => prev.filter((d) => !ids.includes(d.id)));
      setSearchIndex((prev) => {
        const next = { ...prev };
        for (const id of ids) delete next[id];
        return next;
      });
      if (activeDocId && ids.includes(activeDocId)) setActiveDocId(null);
      for (const t of targets) recordEvent(t.id, t.name, 'deleted_permanently');
      showToast(ids.length === 1 ? 'Permanently deleted' : `${ids.length} documents deleted`);
    },
    [activeDocId, docs, recordEvent, showToast]
  );

  const handleClearRecent = useCallback(async () => {
    const activeIds = docs.filter((d) => !d.deletedAt).map((d) => d.id);
    if (activeIds.length === 0) return;
    handleTrashDocs(activeIds);
  }, [docs, handleTrashDocs]);

  const handleRestorePermission = useCallback(
    (docId: string) => {
      const target = docs.find((d) => d.id === docId);
      setDocs((prev) =>
        prev.map((d) => (d.id === docId ? transitionPermissionState(d, 'granted') : d))
      );
      if (target) recordEvent(docId, target.name, 'permission_restored');
      showToast('Document access restored');
    },
    [docs, recordEvent, showToast]
  );

  const handleBatchTag = useCallback(
    (ids: string[], tag: string) => {
      const targets = docs.filter((d) => ids.includes(d.id));
      setDocs((prev) => applyBatchTag(prev, ids, tag));
      for (const t of targets) recordEvent(t.id, t.name, 'tagged', `Batch added #${tag}`);
      showToast(`Applied #${tag} to ${ids.length} documents`);
    },
    [docs, recordEvent, showToast]
  );

  const handleBatchPin = useCallback(
    (ids: string[]) => {
      const targets = docs.filter((d) => ids.includes(d.id) && !d.starred);
      setDocs((prev) => prev.map((d) => (ids.includes(d.id) ? { ...d, starred: true } : d)));
      for (const t of targets) recordEvent(t.id, t.name, 'pinned', 'Batch action');
      showToast(`Pinned ${ids.length} documents`);
    },
    [docs, recordEvent, showToast]
  );

  const handleBatchFavorite = useCallback(
    (ids: string[]) => {
      const targets = docs.filter((d) => ids.includes(d.id) && !d.favorite);
      setDocs((prev) => prev.map((d) => (ids.includes(d.id) ? { ...d, favorite: true } : d)));
      for (const t of targets) recordEvent(t.id, t.name, 'favorited', 'Batch action');
      showToast(`Favorited ${ids.length} documents`);
    },
    [docs, recordEvent, showToast]
  );

  const handleRebuildSearchIndex = useCallback(async () => {
    if (!prefs.searchPrivacy.indexContent) return;
    setIsIndexing(true);
    try {
      const nextIndex: LocalSearchIndex = {};
      let indexedCount = 0;
      for (const doc of docs) {
        if (doc.deletedAt) continue;
        let text = '';
        const fmt = doc.format || inferFormatFromName(doc.name);
        if (!isExcludedFromContentIndex(doc, prefs.searchPrivacy)) {
          const bytes = await loadDocBytes(doc.id);
          if (bytes) {
            try {
              text = await extractSearchableText(fmt, bytes);
              if (text) indexedCount += 1;
            } catch {
              text = '';
            }
          }
        }
        nextIndex[doc.id] = buildSearchIndexEntry(doc, prefs.searchPrivacy, text);
      }
      setSearchIndex(nextIndex);
      recordEvent('library', 'Local library', 'indexed', `${indexedCount} documents indexed`);
      showToast(`Indexed ${indexedCount} ${indexedCount === 1 ? 'document' : 'documents'} locally`);
    } finally {
      setIsIndexing(false);
    }
  }, [docs, prefs.searchPrivacy, recordEvent, showToast]);

  const handlePurgeSearchIndex = useCallback(() => {
    setSearchIndex((prev) => purgeContentFromIndex(prev));
    setDocs((prev) => prev.map((d) => ({ ...d, contentIndexedAt: null })));
    recordEvent('library', 'Local library', 'index_purged');
    showToast('Local content index purged');
  }, [recordEvent, showToast]);

  const handleReplaceDocBytes = async (doc: StoredDocMeta, bytes: Uint8Array) => {
    await saveDocBytes(doc.id, bytes);
    let thumb = doc.thumbnailDataUrl;
    let pageCount = doc.pageCount;
    try {
      const res = await renderPageThumbnail(bytes, 0, 180);
      thumb = res.dataUrl;
      pageCount = res.pageCount;
    } catch {
      // keep previous thumb
    }
    const updatedDoc: StoredDocMeta = {
      ...doc,
      size: bytes.byteLength,
      pageCount,
      updatedAt: Date.now(),
      version: (doc.version ?? 1) + 1,
      thumbnailDataUrl: thumb,
    };
    setDocs((prev) => prev.map((d) => (d.id === doc.id ? updatedDoc : d)));
    void indexDocumentContentIfAllowed(updatedDoc, bytes, prefs.searchPrivacy);
    setRefreshToken((t) => t + 1);
    showToast('Changes applied');
  };

  const handleDownloadDoc = async (doc: StoredDocMeta) => {
    const bytes = await loadDocBytes(doc.id);
    if (bytes) {
      const route = resolveWorkspaceRoute(bytes, doc.name);
      downloadBytes(bytes, doc.name, route.mimeType);
      recordEvent(doc.id, doc.name, 'exported', `Downloaded ${route.format.toUpperCase()}`);
    }
  };

  const activeDocs = docs.filter((d) => !d.deletedAt);
  const activeDoc = activeDocId ? docs.find((d) => d.id === activeDocId) ?? null : null;
  const indexedContentCount = Object.values(searchIndex).filter((e) => e.contentText.length > 0).length;

  return (
    <div
      className="relative flex h-full w-full overflow-hidden bg-[var(--pc-home)] text-[var(--pc-text)]"
      onDragEnter={handleDragEnter}
      onDragOver={handleDragOver}
      onDragLeave={handleDragLeave}
      onDrop={handleDrop}
    >
      {/* Hidden File Pickers */}
      <input
        ref={pdfInputRef}
        type="file"
        accept={SUPPORTED_OPEN_ACCEPT}
        multiple
        className="hidden"
        onChange={handleFilePicked}
      />
      <input
        ref={photoInputRef}
        type="file"
        accept="image/png,image/jpeg,image/webp"
        multiple
        className="hidden"
        onChange={handlePhotosPicked}
      />

      {activeDoc ? (
        (() => {
          const activeFormat = (activeDoc.format || inferFormatFromName(activeDoc.name)) as DocumentFormat;
          const sharedBar = (
            <SharedWorkspaceBar
              activeDoc={activeDoc}
              libraryDocs={activeDocs}
              jobs={conversionJobs}
              aiOpen={aiOpen}
              onToggleAi={() => setAiOpen((v) => !v)}
              onSwitchDoc={(doc) => openDoc(doc)}
              onStartConvert={(doc, target) => handleStartBackgroundConvert(doc, target)}
              onOpenCompare={(doc) => setCompareDoc(doc)}
              onOpenInfo={(doc) => setInfoDoc(doc)}
              onOpenJobs={() => setJobsDrawerOpen(true)}
            />
          );
          const aiDrawer = aiOpen ? (
            <OfflineAiPanel
              width={aiWidth}
              onWidthChange={setAiWidth}
              onClose={() => setAiOpen(false)}
              activeDoc={activeDoc}
              allDocs={activeDocs}
              totalDocs={activeDocs.length}
              onOpenDocuments={() => {
                setActiveDocId(null);
                setHomeTab('documents');
              }}
              onOpenFile={() => triggerBrowse('open')}
              activeModelName={activeAiModel?.displayName ?? null}
              activeModelMeta={
                activeAiModel
                  ? `${activeAiModel.architecture} · ${activeAiModel.quantization}`
                  : null
              }
              onOpenModelHub={() => setModelHubOpen(true)}
              onToast={showToast}
              modelRefreshToken={modelRefreshToken}
            />
          ) : null;
          const saveExportedPdf = async (name: string, bytes: Uint8Array) => {
            await storeNewPdf(name, bytes, undefined, {
              folder: activeDoc.folder,
              localFolder: activeDoc.localFolder || 'General',
            });
          };
          const handleOverwriteOffice = async (
            targetDoc: StoredDocMeta,
            bytes: Uint8Array,
            detail: string
          ) => {
            await saveDocBytes(targetDoc.id, bytes);
            let pageCount = targetDoc.pageCount;
            try {
              if (activeFormat === 'docx') {
                const parsed = await parseDocxBytes(bytes);
                const stats = computeDocxStats(parsed);
                pageCount = Math.max(
                  1,
                  Math.ceil(stats.words / 350),
                  parsed.blocks.filter((b) => b.kind === 'pageBreak').length + 1
                );
              } else if (activeFormat === 'xlsx') {
                pageCount = Math.max(1, (await parseXlsxBytes(bytes)).sheets.length);
              } else if (activeFormat === 'pptx') {
                pageCount = Math.max(1, (await parsePptxBytes(bytes)).slides.length);
              }
            } catch {
              // Keep previous count
            }
            const updatedDoc: StoredDocMeta = {
              ...targetDoc,
              size: bytes.byteLength,
              pageCount,
              updatedAt: Date.now(),
              version: (targetDoc.version ?? 1) + 1,
            };
            setDocs((prev) => prev.map((d) => (d.id === targetDoc.id ? updatedDoc : d)));
            void indexDocumentContentIfAllowed(updatedDoc, bytes, prefs.searchPrivacy);
            recordEvent(targetDoc.id, targetDoc.name, 'exported', detail);
            showToast(`Updated ${targetDoc.name}`);
          };

          if (activeFormat === 'docx') {
            return (
              <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
                {sharedBar}
                <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
                  <DocxEditorWorkspace
                    docMeta={activeDoc}
                    onClose={() => setActiveDocId(null)}
                    onSaveCopy={async (name, bytes, detail) => {
                      const copy = await storeNewDocx(name, bytes, false, {
                        folder: activeDoc.folder,
                        localFolder: activeDoc.localFolder || 'General',
                      });
                      recordEvent(copy.id, copy.name, 'copied', detail);
                      showToast(`Saved ${copy.name}`);
                    }}
                    onOverwriteSource={handleOverwriteOffice}
                    onSaveExportedPdf={saveExportedPdf}
                    onShowToast={showToast}
                  />
                  {aiDrawer}
                </div>
              </div>
            );
          }

          if (activeFormat === 'xlsx') {
            return (
              <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
                {sharedBar}
                <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
                  <XlsxEditorWorkspace
                    docMeta={activeDoc}
                    onClose={() => setActiveDocId(null)}
                    onSaveCopy={async (name, bytes, detail) => {
                      const copy = await storeNewXlsx(name, bytes, false, {
                        folder: activeDoc.folder,
                        localFolder: activeDoc.localFolder || 'General',
                      });
                      recordEvent(copy.id, copy.name, 'copied', detail);
                      showToast(`Saved ${copy.name}`);
                    }}
                    onOverwriteSource={handleOverwriteOffice}
                    onSaveExportedPdf={saveExportedPdf}
                    onShowToast={showToast}
                  />
                  {aiDrawer}
                </div>
              </div>
            );
          }

          if (activeFormat === 'pptx') {
            return (
              <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
                {sharedBar}
                <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
                  <PptxEditorWorkspace
                    docMeta={activeDoc}
                    onClose={() => setActiveDocId(null)}
                    onSaveCopy={async (name, bytes, detail) => {
                      const copy = await storeNewPptx(name, bytes, false, {
                        folder: activeDoc.folder,
                        localFolder: activeDoc.localFolder || 'General',
                      });
                      recordEvent(copy.id, copy.name, 'copied', detail);
                      showToast(`Saved ${copy.name}`);
                    }}
                    onOverwriteSource={handleOverwriteOffice}
                    onSaveExportedPdf={saveExportedPdf}
                    onShowToast={showToast}
                  />
                  {aiDrawer}
                </div>
              </div>
            );
          }

          if (EXTENDED_WORKSPACE_FORMATS.has(activeFormat)) {
            return (
              <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
                {sharedBar}
                <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
                  <ExtendedDocumentWorkspace
                    docMeta={activeDoc}
                    format={
                      activeFormat as
                        | 'rtf'
                        | 'odt'
                        | 'ods'
                        | 'odp'
                        | 'epub'
                        | 'xml'
                        | 'json'
                        | 'tsv'
                        | 'txt'
                        | 'csv'
                        | 'markdown'
                        | 'html'
                    }
                    onClose={() => setActiveDocId(null)}
                    onSaveExportedPdf={saveExportedPdf}
                    onOpenConverter={(d) => setConverterState({ open: true, initialDoc: d })}
                    onShowToast={showToast}
                  />
                  {aiDrawer}
                </div>
              </div>
            );
          }

          return (
            <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
              {sharedBar}
              <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
                <div className="relative flex min-w-0 flex-1 flex-col overflow-hidden">
                  <PdfViewer
                    doc={activeDoc}
                    initialTool={viewerInitialTool}
                    initialReadAloud={viewerReadAloud}
                    prefs={prefs}
                    onUpdatePrefs={updatePrefs}
                    onClose={() => setActiveDocId(null)}
                    onOpenOrganize={() => setOrganizeDoc(activeDoc)}
                    onOpenCrop={(page) => setCropState({ doc: activeDoc, page })}
                    onOpenCompress={() => setCompressDoc(activeDoc)}
                    onOpenExport={() => setExportDoc(activeDoc)}
                    onOpenEditWorkspace={(page) => setEditWorkspaceState({ doc: activeDoc, page })}
                    onImportSampleForm={async (bytes, name) => {
                      await storeNewPdf(name, bytes, 'open');
                      showToast(`Opened ${name}`);
                    }}
                    onShowToast={showToast}
                    refreshToken={refreshToken}
                  />
                </div>
                {aiDrawer}
              </div>
            </div>
          );
        })()
      ) : (
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden md:flex-row">
          <NavigationRail
            selected={homeTab}
            onSelect={setHomeTab}
            aiOpen={aiOpen}
            onToggleAi={() => setAiOpen((v) => !v)}
          />

          <main className="min-h-0 min-w-0 flex-1 overflow-hidden">
            {homeTab === 'home' && (
              <HomeView
                docs={activeDocs}
                collections={prefs.collections}
                dark={dark}
                gridView={prefs.gridView}
                isImporting={isImporting}
                importError={importError}
                onDismissImportError={() => setImportError(null)}
                onToggleGrid={() => updatePrefs({ gridView: !prefs.gridView })}
                onOpenSettings={() => setHomeTab('settings')}
                onBrowse={() => triggerBrowse('open')}
                onOpenCreate={() => setCreateOpen(true)}
                onOpenScan={() => setScanOpen(true)}
                onOpenCombine={() => {
                  setCombineInitialIds(undefined);
                  setCombineOpen(true);
                }}
                onToolForFile={(tool) => triggerBrowse(tool)}
                onOpenDoc={openDoc}
                onDocMenu={setMenuDoc}
                onClearRecent={handleClearRecent}
                onDeleteDocs={handleTrashDocs}
                onCombineSelected={(ids) => {
                  setCombineInitialIds(ids);
                  setCombineOpen(true);
                }}
                onGoFiles={() => {
                  setDocPreset((p) => ({ filter: 'all', collection: null, nonce: p.nonce + 1 }));
                  setHomeTab('documents');
                }}
                onGoSearch={() => {
                  setDocPreset((p) => ({ filter: 'all', collection: null, nonce: p.nonce + 1 }));
                  setHomeTab('documents');
                  setTimeout(() => searchInputRef.current?.focus(), 60);
                }}
                onOpenCollection={(collection) => {
                  setDocPreset((p) => ({ filter: 'collections', collection, nonce: p.nonce + 1 }));
                  setHomeTab('documents');
                }}
                onToggleStar={handleToggleStar}
              />
            )}

            {homeTab === 'documents' && (
              <DocumentsView
                key={`docs-${docPreset.nonce}`}
                docs={docs}
                searchIndex={searchIndex}
                searchPrivacy={prefs.searchPrivacy}
                historyEvents={historyEvents}
                collections={prefs.collections}
                tags={prefs.tags}
                localFolders={prefs.localFolders}
                gridView={prefs.gridView}
                initialFilter={docPreset.filter}
                initialCollection={docPreset.collection}
                isImporting={isImporting}
                importError={importError}
                searchInputRef={searchInputRef}
                onDismissImportError={() => setImportError(null)}
                onToggleGrid={() => updatePrefs({ gridView: !prefs.gridView })}
                onBrowse={() => triggerBrowse('open')}
                onPhotosToPdf={() => photoInputRef.current?.click()}
                onOpenDoc={openDoc}
                onDocMenu={setMenuDoc}
                onToggleStar={handleToggleStar}
                onToggleFavorite={handleToggleFavorite}
                onAssignCollection={handleAssignCollection}
                onAssignLocalFolder={handleAssignLocalFolder}
                onAddTagToDoc={handleAddTagToDoc}
                onRemoveTagFromDoc={handleRemoveTagFromDoc}
                onCreateCollection={handleCreateCollection}
                onDeleteCollection={handleDeleteCollection}
                onCreateTag={handleCreateTag}
                onCreateLocalFolder={handleCreateLocalFolder}
                onOpenMoveCopyRename={(mode, doc) => setFileOpModal({ mode, doc })}
                onDuplicateDoc={handleDuplicateDoc}
                onShareDoc={handleShareDoc}
                onDownloadDoc={handleDownloadDoc}
                onOpenDocHistory={(doc) => setHistoryTarget({ open: true, doc })}
                onOpenSearchPrivacy={() => setPrivacyModalOpen(true)}
                onOpenBatchMove={(ids) => setBatchMoveIds(ids)}
                onBatchTag={handleBatchTag}
                onBatchFavorite={handleBatchFavorite}
                onBatchPin={handleBatchPin}
                onTrashDocs={handleTrashDocs}
                onRestoreDocs={handleRestoreDocs}
                onPermanentDeleteDocs={handlePermanentDeleteDocs}
                onCombineSelected={(ids) => {
                  setCombineInitialIds(ids);
                  setCombineOpen(true);
                }}
                onRestorePermission={handleRestorePermission}
              />
            )}

            {homeTab === 'create' && (
              <CreateConvertView
                dark={dark}
                docs={activeDocs}
                onOpenCreate={() => setCreateOpen(true)}
                onOpenCreateDocx={() => setCreateDocxOpen(true)}
                onOpenCreateXlsx={() => setCreateXlsxOpen(true)}
                onOpenCreatePptx={() => setCreatePptxOpen(true)}
                onPhotosToPdf={() => photoInputRef.current?.click()}
                onOpenScan={() => setScanOpen(true)}
                onOpenOcr={() => setOcrState({ open: true, initialDoc: null })}
                onOpenCombine={() => {
                  setCombineInitialIds(undefined);
                  setCombineOpen(true);
                }}
                onBrowse={() => triggerBrowse('open')}
                onExportDoc={(doc) => setExportDoc(doc)}
                onOpenUniversalConverter={(initialDoc) =>
                  setConverterState({ open: true, initialDoc: initialDoc ?? null })
                }
              />
            )}

            {homeTab === 'tools' && (
              <ToolsView
                dark={dark}
                onToolForFile={(tool) => triggerBrowse(tool)}
                onOpenCreate={() => setCreateOpen(true)}
                onOpenScan={() => setScanOpen(true)}
                onOpenOcr={() => setOcrState({ open: true, initialDoc: null })}
                onOpenCombine={() => {
                  setCombineInitialIds(undefined);
                  setCombineOpen(true);
                }}
                onOpenModelHub={() => setModelHubOpen(true)}
                onOpenAssistant={() => setAiOpen(true)}
                onOpenSync={() => setSyncManagerOpen(true)}
                onOpenBackup={() => setBackupOpen(true)}
                onOpenProToolkit={(tool = 'split') => setProToolkit({ open: true, tool })}
              />
            )}

            {homeTab === 'settings' && (
              <SettingsView
                prefs={prefs}
                docs={activeDocs}
                onUpdate={updatePrefs}
                onClearLibrary={handleClearRecent}
                onOpenModelHub={() => setModelHubOpen(true)}
                onOpenSync={() => setSyncManagerOpen(true)}
                onOpenBackup={() => setBackupOpen(true)}
              />
            )}
          </main>

          {aiOpen && (
            <OfflineAiPanel
              width={aiWidth}
              onWidthChange={setAiWidth}
              onClose={() => setAiOpen(false)}
              activeDoc={activeDoc}
              allDocs={activeDocs}
              totalDocs={activeDocs.length}
              onOpenDocuments={() => setHomeTab('documents')}
              onOpenFile={() => triggerBrowse('open')}
              activeModelName={activeAiModel?.displayName ?? null}
              activeModelMeta={
                activeAiModel
                  ? `${activeAiModel.architecture} · ${activeAiModel.quantization}`
                  : null
              }
              onOpenModelHub={() => setModelHubOpen(true)}
              onToast={showToast}
              modelRefreshToken={modelRefreshToken}
            />
          )}

          <PhoneBottomNav selected={homeTab} onSelect={setHomeTab} />
        </div>
      )}

      {/* Drag-and-drop overlay */}
      {isDragging && (
        <div className="pointer-events-none fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-6">
          <div className="flex flex-col items-center rounded-3xl border-2 border-dashed border-[var(--pc-accent)] bg-[var(--pc-surface)] px-10 py-10 text-center shadow-2xl">
            <Upload size={36} className="text-[var(--pc-accent)]" />
            <p className="mt-3 text-[18px] font-semibold text-[var(--pc-label)]">
              Drop PDF, DOCX, XLSX, PPTX, or images to import
            </p>
            <p className="mt-1 text-[13.5px] text-[var(--pc-text-secondary)]">
              Files stay entirely on your device.
            </p>
          </div>
        </div>
      )}

      {/* PC-006 Library Modals */}
      {fileOpModal && (
        <MoveCopyRenameModal
          mode={fileOpModal.mode}
          doc={fileOpModal.doc}
          allDocs={docs}
          collections={prefs.collections}
          localFolders={prefs.localFolders}
          onClose={() => setFileOpModal(null)}
          onConfirm={async ({ name, collection, localFolder, replaceDocId }) => {
            const { mode, doc } = fileOpModal;
            setFileOpModal(null);

            if (mode === 'copy') {
              const bytes = await loadDocBytes(doc.id);
              if (!bytes) {
                showToast('Could not read document bytes to copy.');
                return;
              }
              const copy = await storeDocumentByRoute(name, bytes, false, {
                folder: collection,
                localFolder,
                tags: doc.tags ? [...doc.tags] : [],
              });
              recordEvent(copy.id, copy.name, 'copied', `To ${collection} / ${localFolder}`);
              showToast(`Copied to ${collection} / ${localFolder}`);
              return;
            }

            if (replaceDocId) {
              // Move replaced doc safely to Recently Deleted instead of silent overwrite
              setDocs((prev) => moveDocsToTrash(prev, [replaceDocId]));
            }

            setDocs((prev) =>
              prev.map((d) =>
                d.id === doc.id
                  ? {
                      ...d,
                      name,
                      folder: collection,
                      localFolder,
                      updatedAt: Date.now(),
                      version: (d.version ?? 1) + 1,
                    }
                  : d
              )
            );
            recordEvent(
              doc.id,
              name,
              mode === 'rename' ? 'renamed' : 'moved',
              mode === 'rename' ? `From ${doc.name}` : `To ${collection} / ${localFolder}`
            );
            showToast(mode === 'rename' ? `Renamed to ${name}` : `Moved to ${collection} / ${localFolder}`);
          }}
        />
      )}

      {historyTarget.open && (
        <DocumentHistoryModal
          title={historyTarget.doc ? `History · ${historyTarget.doc.name}` : 'Library activity'}
          events={
            historyTarget.doc
              ? historyEvents.filter((e) => e.docId === historyTarget.doc!.id)
              : historyEvents
          }
          onClose={() => setHistoryTarget({ open: false, doc: null })}
          onClear={
            historyTarget.doc
              ? undefined
              : () => {
                  setHistoryEvents([]);
                  showToast('Activity history cleared');
                }
          }
        />
      )}

      {privacyModalOpen && (
        <SearchPrivacyModal
          privacy={prefs.searchPrivacy}
          collections={prefs.collections}
          localFolders={prefs.localFolders}
          indexedCount={indexedContentCount}
          isIndexing={isIndexing}
          onUpdate={(next) => {
            const turnedOff = prefs.searchPrivacy.indexContent && !next.indexContent;
            updatePrefs({ searchPrivacy: next });
            if (turnedOff) {
              handlePurgeSearchIndex();
            } else if (!next.indexContent) {
              setSearchIndex((prev) => purgeContentFromIndex(prev));
              setDocs((prev) => prev.map((d) => ({ ...d, contentIndexedAt: null })));
            }
          }}
          onRebuildIndex={() => void handleRebuildSearchIndex()}
          onPurgeIndex={handlePurgeSearchIndex}
          onClose={() => setPrivacyModalOpen(false)}
        />
      )}

      {batchMoveIds && (
        <BatchMoveModal
          count={batchMoveIds.length}
          collections={prefs.collections}
          localFolders={prefs.localFolders}
          onClose={() => setBatchMoveIds(null)}
          onConfirm={(collection, localFolder) => {
            const targets = docs.filter((d) => batchMoveIds.includes(d.id));
            setDocs((prev) => applyBatchMove(prev, batchMoveIds, collection, localFolder));
            for (const t of targets) {
              recordEvent(t.id, t.name, 'moved', `Batch to ${collection} / ${localFolder}`);
            }
            showToast(`Moved ${batchMoveIds.length} documents to ${collection} / ${localFolder}`);
            setBatchMoveIds(null);
          }}
        />
      )}

      {/* Existing Modals & Sheets (preserved) */}
      {createOpen && (
        <CreatePdfModal
          onClose={() => setCreateOpen(false)}
          onCreated={async (name, bytes) => {
            await storeNewPdf(name, bytes, 'open');
            showToast(`Created ${name}`);
          }}
        />
      )}
      {createDocxOpen && (
        <CreateDocxModal
          onClose={() => setCreateDocxOpen(false)}
          onCreate={async (name, bytes) => {
            await storeNewDocx(name, bytes, true);
            showToast(`Created ${name}`);
          }}
        />
      )}
      {createXlsxOpen && (
        <CreateXlsxModal
          onClose={() => setCreateXlsxOpen(false)}
          onCreate={async (name, bytes) => {
            await storeNewXlsx(name, bytes, true);
            showToast(`Created ${name}`);
          }}
        />
      )}
      {createPptxOpen && (
        <CreatePptxModal
          onClose={() => setCreatePptxOpen(false)}
          onCreate={async (name, bytes) => {
            await storeNewPptx(name, bytes, true);
            showToast(`Created ${name}`);
          }}
        />
      )}
      {scanOpen && (
        <DocumentScannerWorkspace
          onClose={() => setScanOpen(false)}
          onSavedPdf={async (name, bytes) => {
            await storeNewPdf(name, bytes, 'open');
            showToast(`Saved ${name}`);
          }}
        />
      )}
      {ocrState.open && (
        <OcrWorkspace
          libraryDocs={activeDocs}
          initialDoc={ocrState.initialDoc}
          onClose={() => setOcrState({ open: false, initialDoc: null })}
          onSavedPdf={async (name, bytes) => {
            await storeNewPdf(name, bytes, 'open');
            showToast(`Saved searchable PDF: ${name}`);
          }}
          onShowToast={showToast}
        />
      )}
      {combineOpen && (
        <CombineModal
          docs={activeDocs}
          initialSelectedIds={combineInitialIds}
          onClose={() => setCombineOpen(false)}
          onCombined={async (name, bytes) => {
            await storeNewPdf(name, bytes, 'open');
            showToast(`Combined into ${name}`);
          }}
        />
      )}
      {organizeDoc && (
        <OrganizePagesModal
          doc={organizeDoc}
          onClose={() => setOrganizeDoc(null)}
          onSaveBytes={(bytes) => handleReplaceDocBytes(organizeDoc, bytes)}
        />
      )}
      {cropState && (
        <CropPagesModal
          doc={cropState.doc}
          currentPage={cropState.page}
          onClose={() => setCropState(null)}
          onSaveBytes={(bytes) => handleReplaceDocBytes(cropState.doc, bytes)}
        />
      )}
      {editWorkspaceState && (
        <PdfEditWorkspace
          doc={editWorkspaceState.doc}
          allDocs={activeDocs}
          initialPageIndex={editWorkspaceState.page}
          onClose={() => setEditWorkspaceState(null)}
          onCreateCopy={async (name, bytes, detail) => {
            const copy = await storeNewPdf(name, bytes, undefined, {
              folder: editWorkspaceState.doc.folder,
              localFolder: editWorkspaceState.doc.localFolder || 'General',
            });
            recordEvent(copy.id, copy.name, 'copied', detail || `Edited copy of ${editWorkspaceState.doc.name}`);
          }}
          onOverwriteSource={async (targetDoc, bytes, detail) => {
            await handleReplaceDocBytes(targetDoc, bytes);
            recordEvent(targetDoc.id, targetDoc.name, 'exported', detail || 'Validated overwrite save');
          }}
          onShowToast={showToast}
        />
      )}
      {compressDoc && (
        <CompressModal
          doc={compressDoc}
          onClose={() => setCompressDoc(null)}
          onCreated={async (name, bytes) => {
            await storeNewPdf(name, bytes, 'open');
          }}
        />
      )}
      {exportDoc && (
        <ExportModal doc={exportDoc} onClose={() => setExportDoc(null)} />
      )}
      {protectDoc && (
        <ProtectInfoModal doc={protectDoc} onClose={() => setProtectDoc(null)} />
      )}
      {menuDoc && (
        <FileOptionsSheet
          doc={menuDoc}
          onClose={() => setMenuDoc(null)}
          onOpen={() => openDoc(menuDoc)}
          onToggleStar={() => handleToggleStar(menuDoc.id)}
          onDuplicate={() => void handleDuplicateDoc(menuDoc)}
          onRename={(newName) => {
            setDocs((prev) =>
              prev.map((d) =>
                d.id === menuDoc.id ? { ...d, name: newName, updatedAt: Date.now() } : d
              )
            );
            recordEvent(menuDoc.id, newName, 'renamed', `From ${menuDoc.name}`);
          }}
          onExport={() => setExportDoc(menuDoc)}
          onConvertToPdf={() => handleStartBackgroundConvert(menuDoc, 'pdf')}
          onCompare={() => setCompareDoc(menuDoc)}
          onDownload={() => void handleDownloadDoc(menuDoc)}
          onPrint={() => {
            openDoc(menuDoc);
            setTimeout(() => window.print(), 600);
          }}
          onDelete={() => handleTrashDocs([menuDoc.id])}
        />
      )}

      {/* PC-016 Shared Workspace Overlays */}
      <ConversionJobsDrawer
        open={jobsDrawerOpen}
        jobs={conversionJobs}
        onClose={() => setJobsDrawerOpen(false)}
        onCancel={(jobId) => {
          sharedConversionQueue.cancel(jobId);
          showToast('Conversion cancelled');
        }}
        onRetry={(jobId) => {
          sharedConversionQueue.retry(jobId);
        }}
        onDismiss={(jobId) => sharedConversionQueue.dismiss(jobId)}
        onClearFinished={() => sharedConversionQueue.clearFinished()}
        onOpenOutputDoc={(docId) => {
          const target = docs.find((d) => d.id === docId);
          if (target) openDoc(target);
        }}
      />
      {compareDoc && (
        <DocumentCompareModal
          leftDoc={compareDoc}
          libraryDocs={activeDocs}
          onClose={() => setCompareDoc(null)}
        />
      )}
      {infoDoc && (
        <DocumentInfoModal
          doc={infoDoc}
          onClose={() => setInfoDoc(null)}
        />
      )}
      <UniversalConverterModal
        open={converterState.open}
        libraryDocs={activeDocs}
        initialDoc={converterState.initialDoc}
        onClose={() => setConverterState({ open: false, initialDoc: null })}
        onToast={showToast}
        onSavePdfToLibrary={async (name, bytes, sourceName) => {
          const current = docsRef.current;
          const hasConflict = current.some(
            (d) =>
              !d.deletedAt &&
              d.folder === 'Browser Storage' &&
              (d.localFolder || 'General') === 'General' &&
              d.name.toLowerCase() === name.toLowerCase()
          );
          const finalName = hasConflict
            ? buildUniqueCopyName(current, name, 'Browser Storage', 'General')
            : name;
          const saved = await storeNewPdf(finalName, bytes, undefined, {
            folder: 'Browser Storage',
            localFolder: 'General',
          });
          docsRef.current = [saved, ...docsRef.current];
          recordEvent(saved.id, saved.name, 'exported', `Converted from ${sourceName}`);
        }}
        onSaveOfficeToLibrary={async (format, name, bytes, sourceName) => {
          const current = docsRef.current;
          const hasConflict = current.some(
            (d) =>
              !d.deletedAt &&
              d.folder === 'Browser Storage' &&
              (d.localFolder || 'General') === 'General' &&
              d.name.toLowerCase() === name.toLowerCase()
          );
          const finalName = hasConflict
            ? buildUniqueCopyName(current, name, 'Browser Storage', 'General')
            : name;
          const opts = { folder: 'Browser Storage', localFolder: 'General' };
          const saved =
            format === 'docx'
              ? await storeNewDocx(finalName, bytes, false, opts)
              : format === 'xlsx'
                ? await storeNewXlsx(finalName, bytes, false, opts)
                : await storeNewPptx(finalName, bytes, false, opts);
          docsRef.current = [saved, ...docsRef.current];
          recordEvent(saved.id, saved.name, 'exported', `Preserved ${format.toUpperCase()} copy from ${sourceName}`);
        }}
      />

      <AiModelHubModal
        open={modelHubOpen}
        onClose={() => {
          setModelHubOpen(false);
          setModelRefreshToken((n) => n + 1);
        }}
        onActiveModelChange={setActiveAiModel}
        onToast={showToast}
      />

      <SyncManagerModal
        open={syncManagerOpen}
        onClose={() => setSyncManagerOpen(false)}
        docs={activeDocs}
        onSaveSyncedFile={async ({ fileName, bytes, existingDocId }) => {
          if (existingDocId) {
            await saveDocBytes(existingDocId, bytes);
            const now = Date.now();
            const existing = docsRef.current.find((d) => d.id === existingDocId);
            const updated: StoredDocMeta | null = existing
              ? { ...existing, size: bytes.byteLength, updatedAt: now, version: (existing.version ?? 1) + 1 }
              : null;
            setDocs((prev) =>
              prev.map((d) =>
                d.id === existingDocId
                  ? { ...d, size: bytes.byteLength, updatedAt: now, version: (d.version ?? 1) + 1 }
                  : d
              )
            );
            if (updated) void indexDocumentContentIfAllowed(updated, bytes, prefs.searchPrivacy);
            setRefreshToken((n) => n + 1);
            return { docId: existingDocId, name: fileName };
          }
          const saved = await storeDocumentByRoute(fileName, bytes, false);
          docsRef.current = [saved, ...docsRef.current];
          return { docId: saved.id, name: saved.name };
        }}
        onToast={showToast}
      />

      <BackupRecoveryModal
        open={backupOpen}
        onClose={() => setBackupOpen(false)}
        docs={activeDocs}
        prefs={prefs}
        onSaveRestoredDocument={async ({ fileName, bytes, existingDocId, annotations }) => {
          if (existingDocId) {
            await saveDocBytes(existingDocId, bytes);
            if (annotations) await saveDocAnnotations(existingDocId, annotations);
            const now = Date.now();
            setDocs((prev) =>
              prev.map((d) =>
                d.id === existingDocId ? { ...d, size: bytes.byteLength, updatedAt: now } : d
              )
            );
            setRefreshToken((n) => n + 1);
            return { docId: existingDocId, name: fileName };
          }
          const saved = await storeDocumentByRoute(fileName, bytes, false);
          if (annotations) await saveDocAnnotations(saved.id, annotations);
          docsRef.current = [saved, ...docsRef.current];
          recordEvent(saved.id, saved.name, 'restored', 'Restored from local backup (.pcbak)');
          return { docId: saved.id, name: saved.name };
        }}
        onMergeLibraryMetadata={({ docsMeta, history, searchIndex: incomingIdx }) => {
          if (docsMeta.length > 0) {
            const byId = new Map<string, StoredDocMeta>();
            const byName = new Map<string, StoredDocMeta>();
            for (const m of docsMeta) {
              if (m && typeof m.id === 'string') byId.set(m.id, m);
              if (m && typeof m.name === 'string') byName.set(m.name.toLowerCase(), m);
            }
            setDocs((prev) =>
              prev.map((d) => {
                const match = byId.get(d.id) ?? byName.get(d.name.toLowerCase());
                if (!match) return d;
                const existingTags = Array.isArray(d.tags) ? d.tags : [];
                const incomingTags = Array.isArray(match.tags) ? match.tags : [];
                const mergedTags = Array.from(new Set([...existingTags, ...incomingTags]));
                return {
                  ...d,
                  tags: mergedTags,
                  starred: d.starred || Boolean(match.starred),
                  favorite: d.favorite || Boolean(match.favorite),
                  localFolder: d.localFolder && d.localFolder !== 'General'
                    ? d.localFolder
                    : (match.localFolder || d.localFolder),
                };
              })
            );
            const incomingFolders = new Set(docsMeta.map((m) => m.localFolder).filter((f): f is string => Boolean(f)));
            const incomingTagsAll = new Set(docsMeta.flatMap((m) => (Array.isArray(m.tags) ? m.tags : [])));
            if (incomingFolders.size > 0 || incomingTagsAll.size > 0) {
              setPrefs((p) => ({
                ...p,
                localFolders: Array.from(new Set([...(p.localFolders ?? []), ...incomingFolders])),
                tags: Array.from(new Set([...(p.tags ?? []), ...incomingTagsAll])),
              }));
            }
          }
          if (history.length > 0) {
            setHistoryEvents((prev) => {
              const seen = new Set(prev.map((e) => e.id));
              const merged = [...prev, ...history.filter((e) => !seen.has(e.id))]
                .sort((a, b) => b.timestamp - a.timestamp)
                .slice(0, 250);
              return merged;
            });
          }
          if (Object.keys(incomingIdx).length > 0) {
            setSearchIndex((prev) => ({ ...incomingIdx, ...prev }));
          }
        }}
        onRestorePreferences={(restored) => {
          updatePrefs(restored);
        }}
        onToast={showToast}
      />

      <ProfessionalToolkitModal
        open={proToolkit.open}
        initialTool={proToolkit.tool}
        docs={activeDocs}
        onClose={() => setProToolkit((s) => ({ ...s, open: false }))}
        onSaveNewPdf={async (fileName, bytes, note) => {
          const saved = await storeNewPdf(fileName, bytes);
          docsRef.current = [saved, ...docsRef.current];
          recordEvent(saved.id, saved.name, 'imported', note);
          return { docId: saved.id, name: saved.name };
        }}
        onRenameDocuments={(renames) => {
          const map = new Map(renames.map((r) => [r.docId, r.newName]));
          const now = Date.now();
          setDocs((prev) =>
            prev.map((d) => {
              const nextName = map.get(d.id);
              return nextName ? { ...d, name: nextName, updatedAt: now } : d;
            })
          );
          for (const r of renames) {
            recordEvent(r.docId, r.newName, 'renamed', 'Batch renamed in Professional Toolkit');
          }
        }}
        onOpenMerge={() => {
          setCombineInitialIds(undefined);
          setCombineOpen(true);
        }}
        onOpenCompress={(docId) => {
          const target = activeDocs.find((d) => d.id === docId) ?? activeDocs.find((d) => d.format === 'pdf');
          if (target) setCompressDoc(target);
          else showToast('Import a PDF first to compress.');
        }}
        onOpenBatchConvert={() => setConverterState({ open: true, initialDoc: null })}
        onOpenCompare={() => {
          const target = activeDocs[0] ?? null;
          if (target) setCompareDoc(target);
          else showToast('Import two documents to compare.');
        }}
        onOpenBackup={() => setBackupOpen(true)}
        onOpenOcr={() => setOcrState({ open: true, initialDoc: null })}
        onToast={showToast}
      />

      {/* Toast */}
      {toast && (
        <div
          role="status"
          className={`pointer-events-none fixed left-1/2 z-[60] -translate-x-1/2 rounded-full bg-[var(--pc-toast)] px-4 py-2 text-[13px] font-medium text-[var(--pc-on-toast)] shadow-lg ${
            activeDoc ? 'bottom-[84px]' : 'bottom-20 md:bottom-6'
          }`}
        >
          {toast}
        </div>
      )}
    </div>
  );
}
