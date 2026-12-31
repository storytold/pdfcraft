import React, { useMemo, useState } from 'react';
import {
  AlertCircle,
  CheckSquare,
  Clock,
  Combine,
  Copy,
  Download,
  FileArchive,
  FileOutput,
  FilePenLine,
  FileText,
  Folder,
  FolderInput,
  FolderOpen,
  FolderPlus,
  Heart,
  ImagePlus,
  LayoutGrid,
  List,
  Loader2,
  PencilLine,
  RefreshCw,
  RotateCcw,
  Search,
  Share2,
  ShieldCheck,
  SlidersHorizontal,
  Star,
  Tag,
  Trash2,
  X,
} from 'lucide-react';
import type {
  DocHistoryEvent,
  FileToolAction,
  LibraryDateFilter,
  LibraryFormatFilter,
  SearchPrivacySettings,
  StoredDocMeta,
} from '../types';
import {
  type LibrarySection,
  type LibrarySortMode,
  type LocalSearchIndex,
  paginateResults,
  queryLibrary,
} from '../library/localLibrary';
import { formatBytes, formatWhen } from '../theme';
import { FileGridCell, FileListRow } from './FileRowItem';

export type DocLibraryFilter = LibrarySection;

interface DocumentsViewProps {
  docs: StoredDocMeta[];
  searchIndex: LocalSearchIndex;
  searchPrivacy: SearchPrivacySettings;
  historyEvents: DocHistoryEvent[];
  collections: string[];
  tags: string[];
  localFolders: string[];
  gridView: boolean;
  initialFilter?: DocLibraryFilter;
  initialCollection?: string | null;
  isImporting?: boolean;
  importError?: string | null;
  searchInputRef?: React.RefObject<HTMLInputElement>;
  onDismissImportError?: () => void;
  onToggleGrid: () => void;
  onBrowse: () => void;
  onPhotosToPdf: () => void;
  onOpenDoc: (doc: StoredDocMeta, tool?: FileToolAction) => void;
  onDocMenu: (doc: StoredDocMeta) => void;
  onToggleStar: (docId: string) => void;
  onToggleFavorite: (docId: string) => void;
  onAssignCollection: (docId: string, collection: string) => void;
  onAssignLocalFolder: (docId: string, folder: string) => void;
  onAddTagToDoc: (docId: string, tag: string) => void;
  onRemoveTagFromDoc: (docId: string, tag: string) => void;
  onCreateCollection: (name: string) => void;
  onDeleteCollection: (name: string) => void;
  onCreateTag: (name: string) => void;
  onCreateLocalFolder: (name: string) => void;
  onOpenMoveCopyRename: (mode: 'rename' | 'move' | 'copy', doc: StoredDocMeta) => void;
  onDuplicateDoc: (doc: StoredDocMeta) => void;
  onShareDoc: (doc: StoredDocMeta) => void;
  onDownloadDoc: (doc: StoredDocMeta) => void;
  onOpenDocHistory: (doc: StoredDocMeta | null) => void;
  onOpenSearchPrivacy: () => void;
  onOpenBatchMove: (ids: string[]) => void;
  onBatchTag: (ids: string[], tag: string) => void;
  onBatchFavorite: (ids: string[]) => void;
  onBatchPin: (ids: string[]) => void;
  onTrashDocs: (ids: string[]) => void;
  onRestoreDocs: (ids: string[]) => void;
  onPermanentDeleteDocs: (ids: string[]) => void;
  onCombineSelected: (ids: string[]) => void;
  onRestorePermission: (docId: string) => void;
  onSimulateRevokePermission?: (docId: string) => void;
}

const SECTION_TABS: Array<{ id: LibrarySection; label: string }> = [
  { id: 'all', label: 'All' },
  { id: 'recent', label: 'Recent' },
  { id: 'pinned', label: 'Pinned' },
  { id: 'favorites', label: 'Favorites' },
  { id: 'collections', label: 'Collections' },
  { id: 'tags', label: 'Tags' },
  { id: 'folders', label: 'Folders' },
  { id: 'trash', label: 'Recently deleted' },
];

const PAGE_SIZE = 40;

export function DocumentsView({
  docs,
  searchIndex,
  searchPrivacy,
  collections,
  tags,
  localFolders,
  gridView,
  initialFilter = 'all',
  initialCollection = null,
  isImporting = false,
  importError = null,
  searchInputRef,
  onDismissImportError,
  onToggleGrid,
  onBrowse,
  onPhotosToPdf,
  onOpenDoc,
  onDocMenu,
  onToggleStar,
  onToggleFavorite,
  onAssignCollection,
  onAssignLocalFolder,
  onAddTagToDoc,
  onRemoveTagFromDoc,
  onCreateCollection,
  onDeleteCollection,
  onCreateTag,
  onCreateLocalFolder,
  onOpenMoveCopyRename,
  onDuplicateDoc,
  onShareDoc,
  onDownloadDoc,
  onOpenDocHistory,
  onOpenSearchPrivacy,
  onOpenBatchMove,
  onBatchTag,
  onBatchFavorite,
  onBatchPin,
  onTrashDocs,
  onRestoreDocs,
  onPermanentDeleteDocs,
  onCombineSelected,
  onRestorePermission,
}: DocumentsViewProps) {
  const [section, setSection] = useState<LibrarySection>(
    initialCollection ? 'collections' : initialFilter
  );
  const [activeCollection, setActiveCollection] = useState<string | null>(initialCollection);
  const [activeTag, setActiveTag] = useState<string | null>(null);
  const [activeFolder, setActiveFolder] = useState<string | null>(null);
  const [query, setQuery] = useState('');
  const [formatFilter, setFormatFilter] = useState<LibraryFormatFilter>('all');
  const [dateFilter, setDateFilter] = useState<LibraryDateFilter>('all');
  const [includeMetadata, setIncludeMetadata] = useState(true);
  const [includeContent, setIncludeContent] = useState(true);
  const [filtersExpanded, setFiltersExpanded] = useState(false);
  const [sort, setSort] = useState<LibrarySortMode>('recent');
  const [pageCount, setPageCount] = useState(1);

  const [selectedDocId, setSelectedDocId] = useState<string | null>(null);
  const [selectMode, setSelectMode] = useState(false);
  const [multiIds, setMultiIds] = useState<string[]>([]);
  const [creatingKind, setCreatingKind] = useState<'collection' | 'tag' | 'folder' | null>(null);
  const [newBucketName, setNewBucketName] = useState('');
  const [batchTagPick, setBatchTagPick] = useState('');
  const [docTagInput, setDocTagInput] = useState('');
  const [confirmPermanentDeleteIds, setConfirmPermanentDeleteIds] = useState<string[] | null>(null);

  const trashCount = useMemo(() => docs.filter((d) => Boolean(d.deletedAt)).length, [docs]);

  const matches = useMemo(
    () =>
      queryLibrary(
        docs,
        searchIndex,
        {
          section,
          text: query,
          collection: activeCollection,
          tag: activeTag,
          localFolder: activeFolder,
          format: formatFilter,
          dateRange: dateFilter,
          includeMetadata,
          includeContent,
        },
        sort,
        searchPrivacy
      ),
    [
      docs,
      searchIndex,
      section,
      query,
      activeCollection,
      activeTag,
      activeFolder,
      formatFilter,
      dateFilter,
      includeMetadata,
      includeContent,
      sort,
      searchPrivacy,
    ]
  );

  const paged = useMemo(() => paginateResults(matches, PAGE_SIZE, pageCount), [matches, pageCount]);

  const inspectedMatch = useMemo(() => {
    if (selectedDocId) {
      const m = matches.find((item) => item.doc.id === selectedDocId);
      if (m) return m;
    }
    return matches[0] ?? null;
  }, [matches, selectedDocId]);

  const inspectedDoc = inspectedMatch?.doc ?? null;
  const activeFilterCount =
    (formatFilter !== 'all' ? 1 : 0) + (dateFilter !== 'all' ? 1 : 0);

  const toggleMulti = (id: string) => {
    setMultiIds((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]
    );
  };

  const clearSelection = () => {
    setMultiIds([]);
    setSelectMode(false);
  };

  const handleAddBucket = (e: React.FormEvent) => {
    e.preventDefault();
    const cleaned = newBucketName.trim();
    if (!cleaned || !creatingKind) return;
    if (creatingKind === 'collection') {
      onCreateCollection(cleaned);
      setActiveCollection(cleaned);
      setSection('collections');
    } else if (creatingKind === 'tag') {
      onCreateTag(cleaned);
      setActiveTag(cleaned);
      setSection('tags');
    } else {
      onCreateLocalFolder(cleaned);
      setActiveFolder(cleaned);
      setSection('folders');
    }
    setNewBucketName('');
    setCreatingKind(null);
  };

  const selecting = selectMode || multiIds.length > 0;
  const isTrash = section === 'trash';

  return (
    <div className="flex h-full w-full flex-col bg-[var(--pc-home)]">
      {/* Header */}
      <header className="flex h-16 shrink-0 items-center justify-between gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 sm:px-6">
        <div className="flex min-w-0 items-baseline gap-2.5">
          <h1 className="truncate text-[19px] font-semibold tracking-tight text-[var(--pc-label)] sm:text-[20px]">
            {isTrash ? 'Recently deleted' : 'Documents'}
          </h1>
          <span className="tabular-nums text-[13px] text-[var(--pc-text-secondary)]">
            {matches.length}
          </span>
        </div>

        <div className="flex items-center gap-1.5 sm:gap-2">
          <button
            type="button"
            onClick={() => onOpenDocHistory(null)}
            aria-label="Library activity history"
            title="Activity history"
            className="flex h-10 w-10 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <Clock size={18} />
          </button>
          <button
            type="button"
            onClick={onOpenSearchPrivacy}
            aria-label="Search index and privacy controls"
            title="Search privacy"
            className="flex h-10 w-10 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <ShieldCheck size={18} />
          </button>
          <button
            type="button"
            onClick={() => (selecting ? clearSelection() : setSelectMode(true))}
            aria-pressed={selecting}
            aria-label="Multi-select documents"
            title="Multi-select"
            className={`hidden h-10 items-center justify-center gap-1.5 rounded-full px-3 text-[13px] font-medium sm:flex ${
              selecting
                ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                : 'border border-[var(--pc-divider)] text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]'
            }`}
          >
            <CheckSquare size={15} />
            <span>{selecting ? 'Done' : 'Select'}</span>
          </button>
          <button
            type="button"
            onClick={onPhotosToPdf}
            className="hidden min-h-[40px] items-center gap-1.5 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3.5 text-[13px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)] xl:flex"
          >
            <ImagePlus size={15} />
            <span className="whitespace-nowrap">Images</span>
          </button>
          {!isTrash && (
            <button
              type="button"
              onClick={onBrowse}
              className="flex min-h-[42px] items-center gap-2 rounded-full bg-[var(--pc-button)] px-4 text-[13.5px] font-semibold text-white hover:opacity-90"
            >
              <FolderOpen size={16} />
              <span className="whitespace-nowrap">Import</span>
            </button>
          )}
        </div>
      </header>

      {/* Multi-select / Batch actions bar */}
      {selecting && (
        <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-accent-soft)] px-4 py-2.5 sm:px-6">
          <button
            type="button"
            onClick={clearSelection}
            aria-label="Cancel selection"
            className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-accent)] hover:bg-[var(--pc-surface)]/70"
          >
            <X size={18} />
          </button>
          <span className="tabular-nums text-[14px] font-semibold text-[var(--pc-accent)]">
            {multiIds.length} selected
          </span>
          <button
            type="button"
            onClick={() => setMultiIds(matches.map((m) => m.doc.id))}
            className="min-h-[34px] rounded-full px-2.5 text-[12.5px] font-medium text-[var(--pc-accent)] hover:underline"
          >
            Select all
          </button>

          <div className="ml-auto flex flex-wrap items-center gap-1.5">
            {isTrash ? (
              <>
                <button
                  type="button"
                  disabled={multiIds.length === 0}
                  onClick={() => {
                    onRestoreDocs(multiIds);
                    clearSelection();
                  }}
                  className="flex min-h-[36px] items-center gap-1.5 rounded-full bg-[var(--pc-button)] px-3.5 text-[12.5px] font-semibold text-white disabled:opacity-40"
                >
                  <RotateCcw size={14} />
                  <span>Restore</span>
                </button>
                <button
                  type="button"
                  disabled={multiIds.length === 0}
                  onClick={() => setConfirmPermanentDeleteIds(multiIds)}
                  className="flex min-h-[36px] items-center gap-1.5 rounded-full bg-[var(--pc-red-soft)] px-3.5 text-[12.5px] font-semibold text-[var(--pc-red)] disabled:opacity-40"
                >
                  <Trash2 size={14} />
                  <span>Delete permanently</span>
                </button>
              </>
            ) : (
              <>
                <button
                  type="button"
                  disabled={multiIds.length === 0}
                  onClick={() => onBatchPin(multiIds)}
                  className="min-h-[36px] rounded-full bg-[var(--pc-surface)] px-3 text-[12.5px] font-medium text-[var(--pc-text)] disabled:opacity-40"
                >
                  Pin
                </button>
                <button
                  type="button"
                  disabled={multiIds.length === 0}
                  onClick={() => onBatchFavorite(multiIds)}
                  className="min-h-[36px] rounded-full bg-[var(--pc-surface)] px-3 text-[12.5px] font-medium text-[var(--pc-text)] disabled:opacity-40"
                >
                  Favorite
                </button>
                <select
                  value={batchTagPick}
                  disabled={multiIds.length === 0}
                  onChange={(e) => {
                    const val = e.target.value;
                    if (val) onBatchTag(multiIds, val);
                    setBatchTagPick('');
                  }}
                  aria-label="Apply tag to selected documents"
                  className="h-9 rounded-full bg-[var(--pc-surface)] px-3 text-[12.5px] font-medium text-[var(--pc-text)] disabled:opacity-40"
                >
                  <option value="">Add tag…</option>
                  {tags.map((t) => (
                    <option key={t} value={t}>
                      {t}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  disabled={multiIds.length === 0}
                  onClick={() => onOpenBatchMove(multiIds)}
                  className="min-h-[36px] rounded-full bg-[var(--pc-surface)] px-3 text-[12.5px] font-medium text-[var(--pc-text)] disabled:opacity-40"
                >
                  Move
                </button>
                {multiIds.length >= 2 && (
                  <button
                    type="button"
                    onClick={() => {
                      onCombineSelected(multiIds);
                      clearSelection();
                    }}
                    className="flex min-h-[36px] items-center gap-1 rounded-full bg-[var(--pc-button)] px-3 text-[12.5px] font-semibold text-white"
                  >
                    <Combine size={14} />
                    <span>Combine</span>
                  </button>
                )}
                <button
                  type="button"
                  disabled={multiIds.length === 0}
                  onClick={() => {
                    onTrashDocs(multiIds);
                    clearSelection();
                  }}
                  className="flex min-h-[36px] items-center gap-1 rounded-full bg-[var(--pc-red-soft)] px-3 text-[12.5px] font-semibold text-[var(--pc-red)] disabled:opacity-40"
                >
                  <Trash2 size={14} />
                  <span>Trash</span>
                </button>
              </>
            )}
          </div>
        </div>
      )}

      {/* Two-Pane Body */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {/* Main Library Pane */}
        <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
          {/* Search & Filter Toolbar */}
          <div className="shrink-0 space-y-2.5 border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 py-3 sm:px-6">
            <div className="flex flex-wrap items-center gap-2">
              <div className="relative flex min-w-[200px] flex-1 items-center">
                <Search
                  size={16}
                  className="pointer-events-none absolute left-3.5 text-[var(--pc-text-tertiary)]"
                />
                <input
                  ref={searchInputRef}
                  type="search"
                  value={query}
                  onChange={(e) => {
                    setQuery(e.target.value);
                    setPageCount(1);
                  }}
                  placeholder="Search filename, metadata, or indexed text (/)"
                  aria-label="Search documents"
                  className="h-10 w-full rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] pr-9 pl-10 text-[13.5px] text-[var(--pc-text)] placeholder:text-[var(--pc-text-tertiary)] focus:border-[var(--pc-accent)] focus:bg-[var(--pc-surface)] focus:outline-none"
                />
                {query && (
                  <button
                    type="button"
                    onClick={() => setQuery('')}
                    aria-label="Clear search"
                    className="absolute right-2 flex h-7 w-7 items-center justify-center rounded-full text-[var(--pc-text-tertiary)] hover:bg-[var(--pc-pressed)]"
                  >
                    <X size={14} />
                  </button>
                )}
              </div>

              <button
                type="button"
                aria-expanded={filtersExpanded}
                onClick={() => setFiltersExpanded((v) => !v)}
                className={`flex h-10 items-center gap-1.5 rounded-full border px-3 text-[13px] font-medium transition-colors ${
                  filtersExpanded || activeFilterCount > 0
                    ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                    : 'border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[var(--pc-text)]'
                }`}
              >
                <SlidersHorizontal size={15} />
                <span>Filters{activeFilterCount > 0 ? ` (${activeFilterCount})` : ''}</span>
              </button>

              <select
                value={sort}
                onChange={(e) => setSort(e.target.value as LibrarySortMode)}
                aria-label="Sort documents"
                className="h-10 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3 text-[13px] font-medium text-[var(--pc-text)]"
              >
                <option value="recent">Sort: Recent</option>
                <option value="updated">Sort: Updated</option>
                <option value="name">Sort: Name</option>
                <option value="size">Sort: Size</option>
                <option value="format">Sort: Format</option>
              </select>

              <button
                type="button"
                onClick={onToggleGrid}
                aria-label={gridView ? 'List view' : 'Grid view'}
                className="flex h-10 w-10 shrink-0 items-center justify-center rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
              >
                {gridView ? <List size={17} /> : <LayoutGrid size={17} />}
              </button>

              <button
                type="button"
                onClick={() => (selecting ? clearSelection() : setSelectMode(true))}
                aria-pressed={selecting}
                aria-label="Multi-select documents"
                className={`flex h-10 shrink-0 items-center gap-1.5 rounded-full border px-3 text-[13px] font-medium sm:hidden ${
                  selecting
                    ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                    : 'border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[var(--pc-text)]'
                }`}
              >
                <CheckSquare size={15} />
                <span>{selecting ? 'Done' : 'Select'}</span>
              </button>
            </div>

            {/* Expandable Format / Date / Search Scope Controls */}
            {filtersExpanded && (
              <div className="flex flex-wrap items-center gap-3 rounded-2xl bg-[var(--pc-surface-raised)] px-3.5 py-2.5 text-[12.5px]">
                <label className="flex items-center gap-1.5">
                  <span className="font-medium text-[var(--pc-text-secondary)]">Format</span>
                  <select
                    value={formatFilter}
                    onChange={(e) => {
                      setFormatFilter(e.target.value as LibraryFormatFilter);
                      setPageCount(1);
                    }}
                    className="h-8 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 text-[12.5px] text-[var(--pc-text)]"
                  >
                    <option value="all">All formats</option>
                    <option value="pdf">PDF</option>
                    <option value="docx">DOCX</option>
                    <option value="xlsx">XLSX</option>
                    <option value="pptx">PPTX</option>
                    <option value="txt">TXT</option>
                    <option value="csv">CSV</option>
                    <option value="markdown">Markdown</option>
                    <option value="html">HTML</option>
                    <option value="image">Images</option>
                  </select>
                </label>

                <label className="flex items-center gap-1.5">
                  <span className="font-medium text-[var(--pc-text-secondary)]">Date</span>
                  <select
                    value={dateFilter}
                    onChange={(e) => {
                      setDateFilter(e.target.value as LibraryDateFilter);
                      setPageCount(1);
                    }}
                    className="h-8 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 text-[12.5px] text-[var(--pc-text)]"
                  >
                    <option value="all">Any time</option>
                    <option value="today">Last 24 hours</option>
                    <option value="week">Last 7 days</option>
                    <option value="month">Last 30 days</option>
                    <option value="older">Older than 30 days</option>
                  </select>
                </label>

                <label className="flex cursor-pointer items-center gap-1.5 text-[var(--pc-text)]">
                  <input
                    type="checkbox"
                    checked={includeMetadata}
                    onChange={(e) => setIncludeMetadata(e.target.checked)}
                    className="accent-[var(--pc-accent)]"
                  />
                  <span>Metadata</span>
                </label>

                <label
                  className={`flex items-center gap-1.5 ${
                    searchPrivacy.indexContent ? 'cursor-pointer text-[var(--pc-text)]' : 'text-[var(--pc-text-tertiary)]'
                  }`}
                >
                  <input
                    type="checkbox"
                    disabled={!searchPrivacy.indexContent}
                    checked={searchPrivacy.indexContent && includeContent}
                    onChange={(e) => setIncludeContent(e.target.checked)}
                    className="accent-[var(--pc-accent)]"
                  />
                  <span>Content{searchPrivacy.indexContent ? '' : ' (opt-in off)'}</span>
                </label>

                {activeFilterCount > 0 && (
                  <button
                    type="button"
                    onClick={() => {
                      setFormatFilter('all');
                      setDateFilter('all');
                    }}
                    className="ml-auto font-semibold text-[var(--pc-accent)] hover:underline"
                  >
                    Reset
                  </button>
                )}
              </div>
            )}

            {/* Primary Sections Strip */}
            <div className="no-scrollbar flex items-center gap-1.5 overflow-x-auto pb-0.5">
              {SECTION_TABS.map(({ id, label }) => {
                const active = section === id;
                const displayLabel = id === 'trash' && trashCount > 0 ? `${label} (${trashCount})` : label;
                return (
                  <button
                    key={id}
                    type="button"
                    role="tab"
                    aria-selected={active}
                    onClick={() => {
                      setSection(id);
                      setPageCount(1);
                      if (id !== 'collections') setActiveCollection(null);
                      if (id !== 'tags') setActiveTag(null);
                      if (id !== 'folders') setActiveFolder(null);
                    }}
                    className={`min-h-[36px] shrink-0 rounded-full px-3.5 text-[13px] font-medium whitespace-nowrap transition-colors ${
                      active
                        ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                        : 'text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface-raised)] hover:text-[var(--pc-text)]'
                    }`}
                  >
                    {displayLabel}
                  </button>
                );
              })}
            </div>

            {/* Contextual sub-strip for Collections, Tags, or Local Folders */}
            {(section === 'collections' || section === 'tags' || section === 'folders' || creatingKind) && (
              <div className="flex flex-wrap items-center gap-2 pt-0.5">
                {section === 'collections' &&
                  collections.map((c) => {
                    const selected = activeCollection === c;
                    const count = docs.filter((d) => !d.deletedAt && d.folder === c).length;
                    return (
                      <button
                        key={c}
                        type="button"
                        onClick={() => setActiveCollection(selected ? null : c)}
                        className={`flex min-h-[34px] items-center gap-1.5 rounded-full px-3 text-[12.5px] font-medium transition-colors ${
                          selected
                            ? 'bg-[var(--pc-text)] text-[var(--pc-surface)]'
                            : 'border border-[var(--pc-divider)] bg-[var(--pc-surface)] text-[var(--pc-text)]'
                        }`}
                      >
                        <Folder size={13} />
                        <span>{c}</span>
                        <span className="tabular-nums opacity-70">{count}</span>
                      </button>
                    );
                  })}

                {section === 'tags' &&
                  tags.map((t) => {
                    const selected = activeTag === t;
                    const count = docs.filter((d) => !d.deletedAt && (d.tags || []).includes(t)).length;
                    return (
                      <button
                        key={t}
                        type="button"
                        onClick={() => setActiveTag(selected ? null : t)}
                        className={`flex min-h-[34px] items-center gap-1.5 rounded-full px-3 text-[12.5px] font-medium transition-colors ${
                          selected
                            ? 'bg-[var(--pc-text)] text-[var(--pc-surface)]'
                            : 'border border-[var(--pc-divider)] bg-[var(--pc-surface)] text-[var(--pc-text)]'
                        }`}
                      >
                        <Tag size={12} />
                        <span>{t}</span>
                        <span className="tabular-nums opacity-70">{count}</span>
                      </button>
                    );
                  })}

                {section === 'folders' &&
                  localFolders.map((f) => {
                    const selected = activeFolder === f;
                    const count = docs.filter((d) => !d.deletedAt && (d.localFolder || 'General') === f).length;
                    return (
                      <button
                        key={f}
                        type="button"
                        onClick={() => setActiveFolder(selected ? null : f)}
                        className={`flex min-h-[34px] items-center gap-1.5 rounded-full px-3 text-[12.5px] font-medium transition-colors ${
                          selected
                            ? 'bg-[var(--pc-text)] text-[var(--pc-surface)]'
                            : 'border border-[var(--pc-divider)] bg-[var(--pc-surface)] text-[var(--pc-text)]'
                        }`}
                      >
                        <FolderInput size={13} />
                        <span>{f}</span>
                        <span className="tabular-nums opacity-70">{count}</span>
                      </button>
                    );
                  })}

                {creatingKind ? (
                  <form onSubmit={handleAddBucket} className="flex items-center gap-1.5">
                    <input
                      type="text"
                      value={newBucketName}
                      onChange={(e) => setNewBucketName(e.target.value)}
                      placeholder={`New ${creatingKind} name`}
                      aria-label={`New ${creatingKind} name`}
                      autoFocus
                      className="h-8 w-40 rounded-full border border-[var(--pc-accent)] bg-[var(--pc-surface)] px-3 text-[12.5px] text-[var(--pc-text)] focus:outline-none"
                    />
                    <button
                      type="submit"
                      className="h-8 rounded-full bg-[var(--pc-button)] px-3 text-[12.5px] font-semibold text-white"
                    >
                      Add
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        setCreatingKind(null);
                        setNewBucketName('');
                      }}
                      aria-label="Cancel"
                      className="flex h-8 w-8 items-center justify-center rounded-full text-[var(--pc-text-secondary)]"
                    >
                      <X size={14} />
                    </button>
                  </form>
                ) : (
                  (section === 'collections' || section === 'tags' || section === 'folders') && (
                    <button
                      type="button"
                      onClick={() =>
                        setCreatingKind(
                          section === 'collections' ? 'collection' : section === 'tags' ? 'tag' : 'folder'
                        )
                      }
                      className="flex min-h-[34px] items-center gap-1 rounded-full px-2.5 text-[12.5px] font-medium text-[var(--pc-accent)] hover:bg-[var(--pc-accent-soft)]"
                    >
                      <FolderPlus size={14} />
                      <span>
                        New {section === 'collections' ? 'collection' : section === 'tags' ? 'tag' : 'folder'}
                      </span>
                    </button>
                  )
                )}
              </div>
            )}
          </div>

          {/* Scrollable Results */}
          <div className="flex-1 overflow-y-auto px-4 py-4 pb-20 sm:px-6 md:pb-8">
            {isImporting && (
              <div
                role="status"
                className="mb-4 flex items-center gap-3 rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 py-3 text-[14px]"
              >
                <Loader2 size={17} className="animate-spin text-[var(--pc-accent)]" />
                <span>Processing imported document...</span>
              </div>
            )}

            {importError && (
              <div
                role="alert"
                className="mb-4 flex items-center justify-between gap-3 rounded-2xl border border-[var(--pc-red)]/30 bg-[var(--pc-red-soft)] px-4 py-3"
              >
                <div className="flex items-center gap-2.5">
                  <AlertCircle size={17} className="shrink-0 text-[var(--pc-red)]" />
                  <span className="text-[13.5px] text-[var(--pc-text)]">{importError}</span>
                </div>
                {onDismissImportError && (
                  <button
                    type="button"
                    onClick={onDismissImportError}
                    aria-label="Dismiss error"
                    className="flex h-8 w-8 items-center justify-center rounded-full text-[var(--pc-text-secondary)]"
                  >
                    <X size={15} />
                  </button>
                )}
              </div>
            )}

            {paged.visible.length === 0 ? (
              <div className="flex flex-col items-center rounded-3xl border border-dashed border-[var(--pc-divider)] bg-[var(--pc-surface)] px-6 py-12 text-center">
                <span className="flex h-12 w-12 items-center justify-center rounded-2xl bg-[var(--pc-surface-raised)] text-[var(--pc-text-secondary)]">
                  {isTrash ? <Trash2 size={24} /> : section === 'pinned' ? <Star size={24} /> : section === 'favorites' ? <Heart size={24} /> : <FolderOpen size={24} />}
                </span>
                <h2 className="mt-3.5 text-[16.5px] font-semibold text-[var(--pc-label)]">
                  {query
                    ? 'No matching documents'
                    : isTrash
                      ? 'Recently deleted is empty'
                      : section === 'pinned'
                        ? 'No pinned documents'
                        : section === 'favorites'
                          ? 'No favorite documents'
                          : 'No documents here yet'}
                </h2>
                <p className="mt-1 max-w-sm text-[13.5px] text-[var(--pc-text-secondary)]">
                  {query
                    ? 'Try clearing filters or enabling opt-in content search inside Search privacy.'
                    : isTrash
                      ? 'Deleted documents stay here safely for 30 days before permanent removal.'
                      : 'Import a PDF or create a new document locally to organize it here.'}
                </p>
                {section === 'collections' && activeCollection && (
                  <button
                    type="button"
                    onClick={() => {
                      onDeleteCollection(activeCollection);
                      setActiveCollection(null);
                    }}
                    className="mt-4 min-h-[38px] rounded-full px-4 text-[13px] font-medium text-[var(--pc-red)] hover:bg-[var(--pc-red-soft)]"
                  >
                    Remove empty collection
                  </button>
                )}
                {!isTrash && !query && (section === 'all' || section === 'recent') && (
                  <button
                    type="button"
                    onClick={onBrowse}
                    className="mt-5 min-h-[42px] rounded-full bg-[var(--pc-button)] px-5 text-[13.5px] font-semibold text-white"
                  >
                    Import PDF
                  </button>
                )}
              </div>
            ) : gridView ? (
              <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 xl:grid-cols-4">
                {paged.visible.map(({ doc: d }) => (
                  <FileGridCell
                    key={d.id}
                    doc={d}
                    selecting={selecting}
                    selected={multiIds.includes(d.id) || (!selecting && selectedDocId === d.id)}
                    onOpen={() => {
                      setSelectedDocId(d.id);
                      if (!isTrash && typeof window !== 'undefined' && window.innerWidth < 1024) {
                        onOpenDoc(d);
                      }
                    }}
                    onToggleSelect={() => toggleMulti(d.id)}
                    onMenu={() => onDocMenu(d)}
                  />
                ))}
              </div>
            ) : (
              <div className="overflow-hidden rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] divide-y divide-[var(--pc-divider)]">
                {paged.visible.map(({ doc: d, snippet, matchedIn }) => (
                  <div key={d.id}>
                    <FileListRow
                      doc={d}
                      selecting={selecting}
                      selected={multiIds.includes(d.id) || (!selecting && selectedDocId === d.id)}
                      onOpen={() => {
                        setSelectedDocId(d.id);
                        if (!isTrash && typeof window !== 'undefined' && window.innerWidth < 1024) {
                          onOpenDoc(d);
                        }
                      }}
                      onToggleSelect={() => toggleMulti(d.id)}
                      onMenu={() => onDocMenu(d)}
                    />
                    {snippet && matchedIn.includes('content') && (
                      <p className="px-16 pb-2.5 text-[12px] leading-snug text-[var(--pc-text-secondary)]">
                        {snippet}
                      </p>
                    )}
                    {isTrash && !selecting && (
                      <div className="flex items-center justify-end gap-2 px-4 pb-3 lg:hidden">
                        <button
                          type="button"
                          onClick={() => onRestoreDocs([d.id])}
                          className="inline-flex min-h-[36px] items-center gap-1.5 rounded-full bg-[var(--pc-accent-soft)] px-3 text-[12.5px] font-semibold text-[var(--pc-accent)]"
                        >
                          <RotateCcw size={13} />
                          <span>Restore</span>
                        </button>
                        <button
                          type="button"
                          onClick={() => setConfirmPermanentDeleteIds([d.id])}
                          className="inline-flex min-h-[36px] items-center gap-1.5 rounded-full bg-[var(--pc-red-soft)] px-3 text-[12.5px] font-semibold text-[var(--pc-red)]"
                        >
                          <Trash2 size={13} />
                          <span>Delete</span>
                        </button>
                      </div>
                    )}
                  </div>
                ))}
              </div>
            )}

            {paged.hasMore && (
              <div className="mt-4 flex justify-center">
                <button
                  type="button"
                  onClick={() => setPageCount((p) => p + 1)}
                  className="min-h-[42px] rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-5 text-[13.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                >
                  Load more ({paged.total - paged.visible.length} remaining)
                </button>
              </div>
            )}
          </div>
        </div>

        {/* Right Contextual Inspector Pane (tablet/desktop) */}
        <aside
          aria-label="Document inspector"
          className="hidden h-full w-[320px] shrink-0 flex-col border-l border-[var(--pc-divider)] bg-[var(--pc-surface)] lg:flex xl:w-[348px]"
        >
          {inspectedDoc ? (
            <div className="flex h-full flex-col overflow-y-auto p-5">
              <div className="flex items-center justify-center overflow-hidden rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3.5">
                {inspectedDoc.thumbnailDataUrl ? (
                  <img
                    src={inspectedDoc.thumbnailDataUrl}
                    alt={`Preview of ${inspectedDoc.name}`}
                    className="max-h-[180px] w-auto rounded-lg shadow-sm"
                  />
                ) : (
                  <div className="flex h-[150px] flex-col items-center justify-center gap-2 text-[var(--pc-red)]">
                    <FileText size={38} />
                    <span className="text-[12px] font-semibold uppercase">
                      {inspectedDoc.format || 'PDF'}
                    </span>
                  </div>
                )}
              </div>

              <div className="mt-4 flex items-start justify-between gap-2">
                <h2 className="min-w-0 break-words text-[15.5px] leading-snug font-semibold text-[var(--pc-label)]">
                  {inspectedDoc.name}
                </h2>
                <div className="flex shrink-0 items-center">
                  <button
                    type="button"
                    onClick={() => onToggleFavorite(inspectedDoc.id)}
                    aria-label={inspectedDoc.favorite ? 'Remove favorite' : 'Add favorite'}
                    className="flex h-8 w-8 items-center justify-center rounded-full hover:bg-[var(--pc-surface-raised)]"
                  >
                    <Heart
                      size={16}
                      className={
                        inspectedDoc.favorite
                          ? 'fill-[#E5484D] text-[#E5484D]'
                          : 'text-[var(--pc-text-secondary)]'
                      }
                    />
                  </button>
                  <button
                    type="button"
                    onClick={() => onToggleStar(inspectedDoc.id)}
                    aria-label={inspectedDoc.starred ? 'Unpin document' : 'Pin document'}
                    className="flex h-8 w-8 items-center justify-center rounded-full hover:bg-[var(--pc-surface-raised)]"
                  >
                    <Star
                      size={17}
                      className={
                        inspectedDoc.starred
                          ? 'fill-[#F5B800] text-[#F5B800]'
                          : 'text-[var(--pc-text-secondary)]'
                      }
                    />
                  </button>
                </div>
              </div>

              <p className="mt-1 tabular-nums text-[12.5px] text-[var(--pc-text-secondary)]">
                {(inspectedDoc.format || 'pdf').toUpperCase()} · {inspectedDoc.pageCount}{' '}
                {inspectedDoc.pageCount === 1 ? 'page' : 'pages'} ·{' '}
                {formatBytes(inspectedDoc.size) || '0 KB'} · v{inspectedDoc.version ?? 1}
              </p>

              {/* SAF Permission Revocation & Recovery Banner */}
              {inspectedDoc.permissionState && inspectedDoc.permissionState !== 'granted' && (
                <div className="mt-3 rounded-2xl border border-[#D9822B]/40 bg-[#FFF4E5] p-3 text-[12.5px] text-[#5C3A16] dark:bg-[#3A2814] dark:text-[#FFD6A5]">
                  <p className="font-semibold">Document access revoked</p>
                  <p className="mt-0.5">Re-grant access to open, edit, or export this file.</p>
                  <button
                    type="button"
                    onClick={() => onRestorePermission(inspectedDoc.id)}
                    className="mt-2 inline-flex min-h-[34px] items-center gap-1.5 rounded-full bg-[#D9822B] px-3 text-[12px] font-semibold text-white"
                  >
                    <RefreshCw size={12} />
                    <span>Re-grant access</span>
                  </button>
                </div>
              )}

              {isTrash ? (
                <div className="mt-4 flex flex-col gap-2">
                  <button
                    type="button"
                    onClick={() => onRestoreDocs([inspectedDoc.id])}
                    className="flex min-h-[42px] w-full items-center justify-center gap-2 rounded-full bg-[var(--pc-button)] text-[13.5px] font-semibold text-white"
                  >
                    <RotateCcw size={15} />
                    <span>Restore document</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => setConfirmPermanentDeleteIds([inspectedDoc.id])}
                    className="flex min-h-[42px] w-full items-center justify-center gap-2 rounded-full bg-[var(--pc-red-soft)] text-[13.5px] font-semibold text-[var(--pc-red)]"
                  >
                    <Trash2 size={15} />
                    <span>Delete permanently</span>
                  </button>
                </div>
              ) : (
                <>
                  <button
                    type="button"
                    onClick={() => onOpenDoc(inspectedDoc)}
                    className="mt-4 flex min-h-[42px] w-full items-center justify-center rounded-full bg-[var(--pc-button)] text-[13.5px] font-semibold text-white hover:opacity-90"
                  >
                    Open in viewer
                  </button>

                  {/* Collection & Local Folder */}
                  <div className="mt-4 grid grid-cols-2 gap-2">
                    <div className="space-y-1">
                      <label htmlFor="insp-col" className="block text-[11.5px] font-semibold text-[var(--pc-text-secondary)]">
                        Collection
                      </label>
                      <select
                        id="insp-col"
                        value={inspectedDoc.folder}
                        onChange={(e) => onAssignCollection(inspectedDoc.id, e.target.value)}
                        className="h-9 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2 text-[12.5px] text-[var(--pc-text)]"
                      >
                        <option value="Browser Storage">Unfiled</option>
                        {collections.map((c) => (
                          <option key={c} value={c}>
                            {c}
                          </option>
                        ))}
                      </select>
                    </div>
                    <div className="space-y-1">
                      <label htmlFor="insp-dir" className="block text-[11.5px] font-semibold text-[var(--pc-text-secondary)]">
                        Local folder
                      </label>
                      <select
                        id="insp-dir"
                        value={inspectedDoc.localFolder || 'General'}
                        onChange={(e) => onAssignLocalFolder(inspectedDoc.id, e.target.value)}
                        className="h-9 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2 text-[12.5px] text-[var(--pc-text)]"
                      >
                        {localFolders.map((f) => (
                          <option key={f} value={f}>
                            {f}
                          </option>
                        ))}
                      </select>
                    </div>
                  </div>

                  {/* Interactive Tags */}
                  <div className="mt-4 space-y-1.5">
                    <span className="block text-[11.5px] font-semibold text-[var(--pc-text-secondary)]">
                      Tags
                    </span>
                    <div className="flex flex-wrap gap-1.5">
                      {(inspectedDoc.tags || []).map((t) => (
                        <button
                          key={t}
                          type="button"
                          onClick={() => onRemoveTagFromDoc(inspectedDoc.id, t)}
                          aria-label={`Remove tag ${t}`}
                          className="inline-flex items-center gap-1 rounded-full bg-[var(--pc-accent-soft)] px-2.5 py-1 text-[12px] font-medium text-[var(--pc-accent)]"
                        >
                          <span>{t}</span>
                          <X size={11} />
                        </button>
                      ))}
                      <form
                        onSubmit={(e) => {
                          e.preventDefault();
                          const clean = docTagInput.trim();
                          if (!clean) return;
                          onAddTagToDoc(inspectedDoc.id, clean);
                          setDocTagInput('');
                        }}
                        className="inline-flex"
                      >
                        <input
                          type="text"
                          value={docTagInput}
                          onChange={(e) => setDocTagInput(e.target.value)}
                          placeholder="+ tag"
                          aria-label="Add tag"
                          className="h-7 w-20 rounded-full border border-dashed border-[var(--pc-divider)] bg-transparent px-2.5 text-[12px] text-[var(--pc-text)] placeholder:text-[var(--pc-text-tertiary)] focus:w-28 focus:border-[var(--pc-accent)] focus:outline-none"
                        />
                      </form>
                    </div>
                  </div>

                  {/* File Operations */}
                  <div className="mt-4 grid grid-cols-2 gap-1.5">
                    {[
                      { label: 'Rename', Icon: PencilLine, action: () => onOpenMoveCopyRename('rename', inspectedDoc) },
                      { label: 'Duplicate', Icon: Copy, action: () => onDuplicateDoc(inspectedDoc) },
                      { label: 'Move', Icon: FolderInput, action: () => onOpenMoveCopyRename('move', inspectedDoc) },
                      { label: 'Copy', Icon: FolderPlus, action: () => onOpenMoveCopyRename('copy', inspectedDoc) },
                      { label: 'Share', Icon: Share2, action: () => onShareDoc(inspectedDoc) },
                      { label: 'History', Icon: Clock, action: () => onOpenDocHistory(inspectedDoc) },
                      { label: 'Export', Icon: FileOutput, action: () => onOpenDoc(inspectedDoc, 'export') },
                      { label: 'Download', Icon: Download, action: () => onDownloadDoc(inspectedDoc) },
                      { label: 'Edit', Icon: FilePenLine, action: () => onOpenDoc(inspectedDoc, 'edit') },
                      { label: 'Compress', Icon: FileArchive, action: () => onOpenDoc(inspectedDoc, 'compress') },
                    ].map(({ label, Icon, action }) => (
                      <button
                        key={label}
                        type="button"
                        onClick={action}
                        className="flex min-h-[38px] items-center gap-2 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 text-[12.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                      >
                        <Icon size={14} className="shrink-0 text-[var(--pc-accent)]" />
                        <span className="truncate">{label}</span>
                      </button>
                    ))}
                  </div>

                  <button
                    type="button"
                    onClick={() => onTrashDocs([inspectedDoc.id])}
                    className="mt-auto flex min-h-[40px] w-full items-center justify-center gap-1.5 pt-4 text-[13px] font-medium text-[var(--pc-red)] hover:underline"
                  >
                    <Trash2 size={14} />
                    <span>Move to Recently deleted</span>
                  </button>
                </>
              )}

              <p className="mt-2 text-center text-[11px] text-[var(--pc-text-tertiary)]">
                Updated {formatWhen(inspectedDoc.updatedAt)}
              </p>
            </div>
          ) : (
            <div className="flex h-full flex-col items-center justify-center p-6 text-center">
              <FileText size={32} className="text-[var(--pc-text-tertiary)]" />
              <p className="mt-3 text-[14px] font-medium text-[var(--pc-text)]">
                Select a document
              </p>
              <p className="mt-1 text-[13px] text-[var(--pc-text-secondary)]">
                Organize collections, tags, local folders, history, and safe file actions here.
              </p>
            </div>
          )}
        </aside>
      </div>

      {/* Confirm Permanent Deletion Safeguard */}
      {confirmPermanentDeleteIds && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-4"
          onClick={() => setConfirmPermanentDeleteIds(null)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-sm rounded-3xl bg-[var(--pc-surface)] p-6 shadow-xl"
          >
            <h2 className="text-[18px] font-semibold text-[var(--pc-label)]">
              Permanently delete {confirmPermanentDeleteIds.length}{' '}
              {confirmPermanentDeleteIds.length === 1 ? 'document' : 'documents'}?
            </h2>
            <p className="mt-2 text-[14px] text-[var(--pc-text-secondary)]">
              This action cannot be undone and removes stored files and annotations permanently.
            </p>
            <div className="mt-6 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setConfirmPermanentDeleteIds(null)}
                className="min-h-[42px] rounded-full px-4 text-[14px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => {
                  const ids = confirmPermanentDeleteIds;
                  setConfirmPermanentDeleteIds(null);
                  onPermanentDeleteDocs(ids);
                  clearSelection();
                }}
                className="min-h-[42px] rounded-full bg-[var(--pc-red-soft)] px-5 text-[14px] font-semibold text-[var(--pc-red)]"
              >
                Delete forever
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
