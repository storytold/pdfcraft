import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Sparkles, Upload } from 'lucide-react';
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
  ScanModal,
  SettingsModal,
} from './components/ToolModals';
import { CropPagesModal, OrganizePagesModal } from './components/OrganizeCropModals';
import { PdfEditWorkspace } from './components/PdfEditWorkspace';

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
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [createOpen, setCreateOpen] = useState(false);
  const [scanOpen, setScanOpen] = useState(false);
  const [combineOpen, setCombineOpen] = useState(false);
  const [combineInitialIds, setCombineInitialIds] = useState<string[] | undefined>();
  const [menuDoc, setMenuDoc] = useState<StoredDocMeta | null>(null);
  const [organizeDoc, setOrganizeDoc] = useState<StoredDocMeta | null>(null);
  const [cropState, setCropState] = useState<{ doc: StoredDocMeta; page: number } | null>(null);
  const [editWorkspaceState, setEditWorkspaceState] = useState<{ doc: StoredDocMeta; page: number } | null>(null);
  const [compressDoc, setCompressDoc] = useState<StoredDocMeta | null>(null);
  const [exportDoc, setExportDoc] = useState<StoredDocMeta | null>(null);
  const [protectDoc, setProtectDoc] = useState<StoredDocMeta | null>(null);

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
      if (!isExcludedFromContentIndex(doc, privacy) && (doc.format || inferFormatFromName(doc.name)) === 'pdf') {
        try {
          const pages = await extractPdfTexts(bytes);
          extracted = pages.join(' ');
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
        const pdfFiles = files.filter(
          (f) => f.type === 'application/pdf' || f.name.toLowerCase().endsWith('.pdf')
        );
        const imageFiles = files.filter((f) =>
          ['image/png', 'image/jpeg', 'image/webp'].includes(f.type)
        );

        if (pdfFiles.length > 0) {
          const workingDocs = [...docs];
          for (let i = 0; i < pdfFiles.length; i++) {
            const file = pdfFiles[i];
            const buf = await file.arrayBuffer();
            const safeName = buildUniqueCopyName(workingDocs, file.name, 'Browser Storage', 'General');
            const collision = workingDocs.some(
              (d) =>
                !d.deletedAt &&
                d.folder === 'Browser Storage' &&
                (d.localFolder || 'General') === 'General' &&
                d.name.toLowerCase() === file.name.toLowerCase()
            );
            const finalName = collision ? safeName : file.name;
            const created = await storeNewPdf(finalName, new Uint8Array(buf), i === 0 ? tool : undefined);
            workingDocs.push(created);
          }
          showToast(pdfFiles.length === 1 ? `Imported ${pdfFiles[0].name}` : `Imported ${pdfFiles.length} PDFs`);
        } else if (imageFiles.length > 0) {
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
          showToast(`Created ${outName}`);
        } else {
          setImportError(
            'Unsupported file format for web preview. Please choose a PDF, PNG, JPEG, or WebP file.'
          );
        }
      } catch {
        setImportError('The selected file could not be read. Verify it is not corrupted or locked.');
      } finally {
        setIsImporting(false);
      }
    },
    [docs, showToast, storeNewPdf]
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
        if (fileOpModal) setFileOpModal(null);
        else if (historyTarget.open) setHistoryTarget({ open: false, doc: null });
        else if (privacyModalOpen) setPrivacyModalOpen(false);
        else if (batchMoveIds) setBatchMoveIds(null);
        else if (settingsOpen) setSettingsOpen(false);
        else if (createOpen) setCreateOpen(false);
        else if (scanOpen) setScanOpen(false);
        else if (combineOpen) setCombineOpen(false);
        else if (menuDoc) setMenuDoc(null);
        else if (organizeDoc) setOrganizeDoc(null);
        else if (cropState) setCropState(null);
        else if (editWorkspaceState) setEditWorkspaceState(null);
        else if (compressDoc) setCompressDoc(null);
        else if (exportDoc) setExportDoc(null);
        else if (protectDoc) setProtectDoc(null);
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
    batchMoveIds,
    combineOpen,
    compressDoc,
    createOpen,
    cropState,
    editWorkspaceState,
    exportDoc,
    fileOpModal,
    historyTarget.open,
    menuDoc,
    organizeDoc,
    privacyModalOpen,
    protectDoc,
    scanOpen,
    settingsOpen,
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
      const copyName = buildUniqueCopyName(docs, doc.name, doc.folder, doc.localFolder || 'General');
      const created = await storeNewPdf(copyName, bytes, undefined, {
        folder: doc.folder,
        localFolder: doc.localFolder || 'General',
        tags: doc.tags ? [...doc.tags] : [],
      });
      recordEvent(created.id, created.name, 'duplicated', `From ${doc.name}`);
      showToast(`Duplicated as ${copyName}`);
    },
    [docs, recordEvent, showToast, storeNewPdf]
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
        const mime = doc.format === 'txt' ? 'text/plain' : 'application/pdf';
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
        if (!isExcludedFromContentIndex(doc, prefs.searchPrivacy) && (doc.format || 'pdf') === 'pdf') {
          const bytes = await loadDocBytes(doc.id);
          if (bytes) {
            try {
              const pages = await extractPdfTexts(bytes);
              text = pages.join(' ');
              if (text) indexedCount += 1;
            } catch {
              text = '';
            }
          }
        }
        nextIndex[doc.id] = buildSearchIndexEntry(doc, prefs.searchPrivacy, text);
      }
      setSearchIndex(nextIndex);
      recordEvent('library', 'Local library', 'indexed', `${indexedCount} PDFs indexed`);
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
      downloadBytes(bytes, doc.name);
      recordEvent(doc.id, doc.name, 'exported', 'Downloaded');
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
        accept="application/pdf,.pdf"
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
        <div className="flex min-w-0 flex-1 overflow-hidden">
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
            <button
              type="button"
              onClick={() => setAiOpen((v) => !v)}
              aria-pressed={aiOpen}
              aria-label="Toggle local assistant panel"
              className="no-print absolute right-4 bottom-[136px] z-20 hidden h-10 items-center gap-1.5 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)]/95 px-3.5 text-[12.5px] font-semibold text-[var(--pc-accent)] shadow-md backdrop-blur hover:bg-[var(--pc-surface-raised)] lg:flex"
            >
              <Sparkles size={15} />
              <span>Assistant</span>
            </button>
          </div>
          {aiOpen && (
            <OfflineAiPanel
              width={aiWidth}
              onWidthChange={setAiWidth}
              onClose={() => setAiOpen(false)}
              activeDoc={activeDoc}
              totalDocs={activeDocs.length}
              onOpenDocuments={() => {
                setActiveDocId(null);
                setHomeTab('documents');
              }}
              onOpenFile={() => triggerBrowse('open')}
            />
          )}
        </div>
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
                onPhotosToPdf={() => photoInputRef.current?.click()}
                onOpenScan={() => setScanOpen(true)}
                onOpenCombine={() => {
                  setCombineInitialIds(undefined);
                  setCombineOpen(true);
                }}
                onBrowse={() => triggerBrowse('open')}
                onExportDoc={(doc) => setExportDoc(doc)}
              />
            )}

            {homeTab === 'tools' && (
              <ToolsView
                dark={dark}
                onToolForFile={(tool) => triggerBrowse(tool)}
                onOpenCreate={() => setCreateOpen(true)}
                onOpenScan={() => setScanOpen(true)}
                onOpenCombine={() => {
                  setCombineInitialIds(undefined);
                  setCombineOpen(true);
                }}
              />
            )}

            {homeTab === 'settings' && (
              <SettingsView
                prefs={prefs}
                docs={activeDocs}
                onUpdate={updatePrefs}
                onClearLibrary={handleClearRecent}
              />
            )}
          </main>

          {aiOpen && (
            <OfflineAiPanel
              width={aiWidth}
              onWidthChange={setAiWidth}
              onClose={() => setAiOpen(false)}
              activeDoc={activeDoc}
              totalDocs={activeDocs.length}
              onOpenDocuments={() => setHomeTab('documents')}
              onOpenFile={() => triggerBrowse('open')}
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
              Drop PDF or images to import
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
              const copy = await storeNewPdf(name, bytes, undefined, {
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
      {settingsOpen && (
        <SettingsModal
          prefs={prefs}
          onUpdate={updatePrefs}
          onClose={() => setSettingsOpen(false)}
        />
      )}
      {createOpen && (
        <CreatePdfModal
          onClose={() => setCreateOpen(false)}
          onCreated={async (name, bytes) => {
            await storeNewPdf(name, bytes, 'open');
            showToast(`Created ${name}`);
          }}
        />
      )}
      {scanOpen && (
        <ScanModal
          onClose={() => setScanOpen(false)}
          onCreated={async (name, bytes) => {
            await storeNewPdf(name, bytes, 'open');
            showToast(`Saved ${name}`);
          }}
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
          onDownload={() => void handleDownloadDoc(menuDoc)}
          onPrint={() => {
            openDoc(menuDoc);
            setTimeout(() => window.print(), 600);
          }}
          onDelete={() => handleTrashDocs([menuDoc.id])}
        />
      )}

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
