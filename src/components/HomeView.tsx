import { useMemo, useState } from 'react';
import {
  AlertCircle,
  ArrowRight,
  Camera,
  Combine,
  FileArchive,
  FileLock2,
  FileOutput,
  FilePenLine,
  FilePlus2,
  Folder,
  FolderOpen,
  LayoutGrid,
  List,
  Loader2,
  Plus,
  Search,
  Signature,
  Star,
  Trash2,
  Volume2,
  X,
} from 'lucide-react';
import type { FileToolAction, StoredDocMeta } from '../types';
import { formatBytes, ToolHues, tileTint } from '../theme';
import { FileGridCell, FileListRow } from './FileRowItem';

interface HomeViewProps {
  docs: StoredDocMeta[];
  collections: string[];
  dark: boolean;
  gridView: boolean;
  isImporting?: boolean;
  importError?: string | null;
  onDismissImportError?: () => void;
  onToggleGrid: () => void;
  onOpenSettings: () => void;
  onBrowse: () => void;
  onOpenCreate: () => void;
  onOpenScan: () => void;
  onOpenCombine: () => void;
  onToolForFile: (tool: FileToolAction) => void;
  onOpenDoc: (doc: StoredDocMeta, tool?: FileToolAction) => void;
  onDocMenu: (doc: StoredDocMeta) => void;
  onClearRecent: () => void;
  onDeleteDocs: (ids: string[]) => void;
  onCombineSelected: (ids: string[]) => void;
  onGoFiles: () => void;
  onGoSearch?: () => void;
  onOpenCollection?: (collection: string) => void;
  onToggleStar?: (docId: string) => void;
}

export function HomeView({
  docs,
  collections,
  dark,
  gridView,
  isImporting = false,
  importError = null,
  onDismissImportError,
  onToggleGrid,
  onBrowse,
  onOpenCreate,
  onOpenScan,
  onOpenCombine,
  onToolForFile,
  onOpenDoc,
  onDocMenu,
  onClearRecent,
  onDeleteDocs,
  onCombineSelected,
  onGoFiles,
  onGoSearch,
  onOpenCollection,
}: HomeViewProps) {
  const [fabOpen, setFabOpen] = useState(false);
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [confirmClear, setConfirmClear] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);

  const toggleSelect = (id: string) => {
    setSelectedIds((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]
    );
  };

  const recentDocs = useMemo(
    () => [...docs].sort((a, b) => (b.openedAt || b.updatedAt) - (a.openedAt || a.updatedAt)),
    [docs]
  );

  const pinnedDocs = useMemo(
    () => recentDocs.filter((d) => d.starred),
    [recentDocs]
  );

  const totalBytes = useMemo(
    () => docs.reduce((sum, d) => sum + (d.size || 0), 0),
    [docs]
  );

  const collectionStats = useMemo(() => {
    const counts = new Map<string, number>();
    for (const c of collections) counts.set(c, 0);
    for (const d of docs) {
      if (d.folder && d.folder !== 'Browser Storage') {
        counts.set(d.folder, (counts.get(d.folder) ?? 0) + 1);
      }
    }
    return Array.from(counts.entries()).map(([name, count]) => ({ name, count }));
  }, [collections, docs]);

  const quickActions = [
    { label: 'Open PDF', sub: 'From device', Icon: FolderOpen, hue: ToolHues.crop, action: onBrowse },
    { label: 'Create PDF', sub: 'Text or blank', Icon: FilePlus2, hue: ToolHues.create, action: onOpenCreate },
    { label: 'New scan', sub: 'Use camera', Icon: Camera, hue: ToolHues.scan, action: onOpenScan },
    { label: 'Combine', sub: 'Merge files', Icon: Combine, hue: ToolHues.combine, action: onOpenCombine },
  ];

  const toolShelf = [
    { label: 'Edit PDF', Icon: FilePenLine, hue: ToolHues.edit, action: () => onToolForFile('edit') },
    { label: 'Fill & Sign', Icon: Signature, hue: ToolHues.sign, action: () => onToolForFile('fillSign') },
    { label: 'Read aloud', Icon: Volume2, hue: ToolHues.read, action: () => onToolForFile('readAloud') },
    { label: 'Organize', Icon: LayoutGrid, hue: ToolHues.organize, action: () => onToolForFile('organize') },
    { label: 'Compress', Icon: FileArchive, hue: ToolHues.compress, action: () => onToolForFile('compress') },
    { label: 'Export', Icon: FileOutput, hue: ToolHues.export, action: () => onToolForFile('export') },
    { label: 'Protect', Icon: FileLock2, hue: ToolHues.protect, action: () => onToolForFile('protect') },
  ];

  return (
    <div className="relative flex h-full w-full flex-col bg-[var(--pc-home)]">
      {/* Header or Multi-Select Bar */}
      {selectedIds.length > 0 ? (
        <header className="flex h-16 shrink-0 items-center gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3">
          <button
            type="button"
            onClick={() => setSelectedIds([])}
            className="flex h-11 w-11 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
            aria-label="Clear selection"
          >
            <X size={20} />
          </button>
          <span className="flex-1 tabular-nums text-[16px] font-semibold text-[var(--pc-text)]">
            {selectedIds.length} {selectedIds.length === 1 ? 'document' : 'documents'} selected
          </span>
          {selectedIds.length >= 2 && (
            <button
              type="button"
              onClick={() => {
                onCombineSelected(selectedIds);
                setSelectedIds([]);
              }}
              className="flex min-h-[44px] items-center gap-2 rounded-full bg-[var(--pc-accent-soft)] px-4 text-[13.5px] font-semibold text-[var(--pc-accent)] hover:opacity-90"
            >
              <Combine size={17} />
              <span>Combine</span>
            </button>
          )}
          <button
            type="button"
            onClick={() => setConfirmDelete(true)}
            className="flex h-11 w-11 items-center justify-center rounded-full text-[var(--pc-red)] hover:bg-[var(--pc-red-soft)]"
            aria-label="Delete selected documents"
          >
            <Trash2 size={19} />
          </button>
        </header>
      ) : (
        <header className="flex h-16 shrink-0 items-center justify-between gap-3 border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 sm:px-6">
          <div className="flex items-center gap-2.5 md:gap-3">
            <img
              src="/pdfcraft-icon.png"
              alt=""
              className="h-8 w-8 rounded-xl md:hidden"
            />
            <h1 className="text-[20px] font-semibold tracking-tight text-[var(--pc-label)]">
              PdfCraft
            </h1>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={onGoSearch ?? onGoFiles}
              aria-label="Search documents"
              className="flex min-h-[44px] items-center gap-2 rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3.5 text-[13.5px] text-[var(--pc-text-secondary)] transition-colors hover:bg-[var(--pc-pressed)] hover:text-[var(--pc-text)] sm:min-w-[200px]"
            >
              <Search size={16} className="shrink-0" />
              <span className="hidden truncate sm:inline">Search library...</span>
            </button>
            <button
              type="button"
              onClick={onBrowse}
              className="flex min-h-[44px] items-center gap-2 rounded-full bg-[var(--pc-button)] px-4 text-[13.5px] font-semibold text-white transition-opacity hover:opacity-90 active:opacity-80"
            >
              <FolderOpen size={17} />
              <span className="whitespace-nowrap">Open file</span>
            </button>
          </div>
        </header>
      )}

      {/* Main Scroll Body */}
      <div className="flex-1 overflow-y-auto pb-24 md:pb-8">
        <div className="mx-auto w-full max-w-5xl space-y-6 px-4 py-5 sm:px-6 lg:py-6">
          {/* Status Banners: Loading & Error */}
          {isImporting && (
            <div
              role="status"
              className="flex items-center gap-3 rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 py-3.5 text-[14px] text-[var(--pc-text)]"
            >
              <Loader2 size={18} className="shrink-0 animate-spin text-[var(--pc-accent)]" />
              <span>Importing document into local storage...</span>
            </div>
          )}

          {importError && (
            <div
              role="alert"
              className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-[var(--pc-red)]/30 bg-[var(--pc-red-soft)] px-4 py-3.5"
            >
              <div className="flex min-w-0 items-start gap-2.5">
                <AlertCircle size={18} className="mt-0.5 shrink-0 text-[var(--pc-red)]" />
                <div className="min-w-0">
                  <p className="text-[14px] font-semibold text-[var(--pc-red)]">
                    Import failed
                  </p>
                  <p className="text-[13px] text-[var(--pc-text)]">{importError}</p>
                </div>
              </div>
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={onBrowse}
                  className="min-h-[38px] rounded-full bg-[var(--pc-surface)] px-3.5 text-[13px] font-semibold text-[var(--pc-text)] hover:opacity-90"
                >
                  Try again
                </button>
                {onDismissImportError && (
                  <button
                    type="button"
                    onClick={onDismissImportError}
                    aria-label="Dismiss error"
                    className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface)]/70"
                  >
                    <X size={16} />
                  </button>
                )}
              </div>
            </div>
          )}

          {/* Welcome Headline & Summary */}
          <section className="flex flex-col gap-1.5">
            <h2
              className="text-[28px] leading-[1.18] font-bold tracking-tight text-[var(--pc-label)] sm:text-[32px]"
              style={{ textWrap: 'balance' }}
            >
              {docs.length === 0 ? 'Welcome to PdfCraft' : 'Welcome back'}
            </h2>
            <p className="tabular-nums text-[14px] text-[var(--pc-text-secondary)]">
              {docs.length === 0
                ? 'Private, offline-first PDF reading, editing, and document conversion.'
                : `${docs.length} ${docs.length === 1 ? 'document' : 'documents'} · ${pinnedDocs.length} pinned${totalBytes > 0 ? ` · ${formatBytes(totalBytes)} on device` : ''}`}
            </p>
          </section>

          {/* Primary Quick Actions */}
          <section aria-label="Quick actions" className="grid grid-cols-2 gap-2.5 sm:gap-3 lg:grid-cols-4">
            {quickActions.map(({ label, sub, Icon, hue, action }) => (
              <button
                key={label}
                type="button"
                onClick={action}
                className="group flex min-h-[72px] items-center gap-2.5 rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3 text-left transition-colors duration-150 hover:bg-[var(--pc-surface-raised)] active:opacity-80 sm:min-h-[80px] sm:gap-3.5 sm:p-4"
              >
                <span
                  className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl sm:h-11 sm:w-11"
                  style={{ backgroundColor: tileTint(hue, dark) }}
                >
                  <Icon size={20} style={{ color: hue }} strokeWidth={1.9} />
                </span>
                <span className="min-w-0">
                  <span className="block truncate text-[14px] font-semibold text-[var(--pc-label)] sm:text-[15px]">
                    {label}
                  </span>
                  <span className="block truncate text-[12px] text-[var(--pc-text-secondary)] sm:text-[12.5px]">
                    {sub}
                  </span>
                </span>
              </button>
            ))}
          </section>

          {/* Compact Tool Strip */}
          <section aria-label="PDF tools" className="space-y-3">
            <div className="flex items-center justify-between">
              <h3 className="text-[16px] font-semibold text-[var(--pc-label)]">Quick tools</h3>
            </div>
            <div className="no-scrollbar flex gap-3 overflow-x-auto pb-1 sm:flex-wrap sm:overflow-visible">
              {toolShelf.map(({ label, Icon, hue, action }) => (
                <button
                  key={label}
                  type="button"
                  onClick={action}
                  className="flex min-h-[88px] w-[86px] shrink-0 flex-col items-center justify-center gap-2 rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 py-3 text-center transition-colors hover:bg-[var(--pc-surface-raised)] active:opacity-80"
                >
                  <span
                    className="flex h-10 w-10 items-center justify-center rounded-xl"
                    style={{ backgroundColor: tileTint(hue, dark) }}
                  >
                    <Icon size={20} style={{ color: hue }} strokeWidth={1.9} />
                  </span>
                  <span className="truncate text-[12px] font-medium text-[var(--pc-text)]">
                    {label}
                  </span>
                </button>
              ))}
            </div>
          </section>

          {/* Pinned Documents */}
          {pinnedDocs.length > 0 && (
            <section aria-label="Pinned documents" className="space-y-3">
              <div className="flex items-center justify-between">
                <h3 className="flex items-center gap-2 text-[16px] font-semibold text-[var(--pc-label)]">
                  <Star size={16} className="fill-[#F5B800] text-[#F5B800]" />
                  <span>Pinned</span>
                  <span className="tabular-nums text-[13px] font-normal text-[var(--pc-text-secondary)]">
                    {pinnedDocs.length}
                  </span>
                </h3>
                <button
                  type="button"
                  onClick={onGoFiles}
                  className="flex min-h-[36px] items-center gap-1 rounded-full px-2.5 text-[13px] font-medium text-[var(--pc-accent)] hover:bg-[var(--pc-accent-soft)]"
                >
                  <span>Library</span>
                  <ArrowRight size={14} />
                </button>
              </div>
              <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-4">
                {pinnedDocs.slice(0, 4).map((d) => (
                  <FileGridCell
                    key={d.id}
                    doc={d}
                    selecting={selectedIds.length > 0}
                    selected={selectedIds.includes(d.id)}
                    onOpen={() => onOpenDoc(d)}
                    onToggleSelect={() => toggleSelect(d.id)}
                    onMenu={() => onDocMenu(d)}
                  />
                ))}
              </div>
            </section>
          )}

          {/* Collections */}
          <section aria-label="Collections" className="space-y-3">
            <div className="flex items-center justify-between">
              <h3 className="text-[16px] font-semibold text-[var(--pc-label)]">Collections</h3>
              <button
                type="button"
                onClick={onGoFiles}
                className="flex min-h-[36px] items-center gap-1 rounded-full px-2.5 text-[13px] font-medium text-[var(--pc-accent)] hover:bg-[var(--pc-accent-soft)]"
              >
                <span>Manage</span>
                <ArrowRight size={14} />
              </button>
            </div>
            <div
              className={`grid grid-cols-2 gap-2.5 sm:gap-3 ${
                collectionStats.length === 3 ? 'sm:grid-cols-3' : 'sm:grid-cols-3 lg:grid-cols-4'
              }`}
            >
              {collectionStats.map(({ name, count }) => (
                <button
                  key={name}
                  type="button"
                  onClick={() => (onOpenCollection ? onOpenCollection(name) : onGoFiles())}
                  className="flex min-h-[68px] items-center gap-3 rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 py-3 text-left transition-colors hover:bg-[var(--pc-surface-raised)]"
                >
                  <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]">
                    <Folder size={18} />
                  </span>
                  <span className="min-w-0">
                    <span className="block truncate text-[14px] font-semibold text-[var(--pc-label)]">
                      {name}
                    </span>
                    <span className="block tabular-nums text-[12px] text-[var(--pc-text-secondary)]">
                      {count} {count === 1 ? 'file' : 'files'}
                    </span>
                  </span>
                </button>
              ))}
            </div>
          </section>

          {/* Recent Documents */}
          <section aria-label="Recent documents" className="space-y-3">
            <div className="flex items-center justify-between gap-2">
              <h3 className="text-[16px] font-semibold text-[var(--pc-label)]">Recent</h3>
              <div className="flex items-center gap-1.5">
                {recentDocs.length > 0 && (
                  <>
                    <button
                      type="button"
                      onClick={onToggleGrid}
                      aria-label={gridView ? 'Switch to list view' : 'Switch to grid view'}
                      className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
                    >
                      {gridView ? <List size={18} /> : <LayoutGrid size={18} />}
                    </button>
                    <button
                      type="button"
                      onClick={() => setConfirmClear(true)}
                      className="min-h-[36px] rounded-full px-3 text-[13px] font-medium text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface-raised)] hover:text-[var(--pc-red)]"
                    >
                      Clear
                    </button>
                  </>
                )}
              </div>
            </div>

            {recentDocs.length === 0 ? (
              <div className="flex flex-col items-center rounded-3xl border border-dashed border-[var(--pc-divider)] bg-[var(--pc-surface)] px-6 py-8 text-center">
                <span className="flex h-12 w-12 items-center justify-center rounded-2xl bg-[var(--pc-surface-raised)] text-[var(--pc-accent)]">
                  <FolderOpen size={24} />
                </span>
                <h4 className="mt-3 text-[16.5px] font-semibold text-[var(--pc-label)]">
                  No documents yet
                </h4>
                <p className="mt-1 max-w-sm text-[13.5px] text-[var(--pc-text-secondary)]">
                  Open a PDF from your device, create a new document, or drag and drop a file
                  anywhere in this window.
                </p>
                <div className="mt-4 flex flex-wrap items-center justify-center gap-3">
                  <button
                    type="button"
                    onClick={onBrowse}
                    className="min-h-[44px] rounded-full bg-[var(--pc-button)] px-5 text-[14px] font-semibold text-white hover:opacity-90"
                  >
                    Open PDF
                  </button>
                  <button
                    type="button"
                    onClick={onOpenCreate}
                    className="min-h-[44px] rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-5 text-[14px] font-semibold text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                  >
                    Create PDF
                  </button>
                </div>
              </div>
            ) : gridView ? (
              <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-4">
                {recentDocs.slice(0, 8).map((d) => (
                  <FileGridCell
                    key={d.id}
                    doc={d}
                    selecting={selectedIds.length > 0}
                    selected={selectedIds.includes(d.id)}
                    onOpen={() => onOpenDoc(d)}
                    onToggleSelect={() => toggleSelect(d.id)}
                    onMenu={() => onDocMenu(d)}
                  />
                ))}
              </div>
            ) : (
              <div className="overflow-hidden rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] divide-y divide-[var(--pc-divider)]">
                {recentDocs.slice(0, 8).map((d) => (
                  <FileListRow
                    key={d.id}
                    doc={d}
                    selecting={selectedIds.length > 0}
                    selected={selectedIds.includes(d.id)}
                    onOpen={() => onOpenDoc(d)}
                    onToggleSelect={() => toggleSelect(d.id)}
                    onMenu={() => onDocMenu(d)}
                  />
                ))}
              </div>
            )}

            {recentDocs.length > 8 && (
              <button
                type="button"
                onClick={onGoFiles}
                className="flex min-h-[44px] items-center gap-1.5 text-[14px] font-semibold text-[var(--pc-accent)] hover:underline"
              >
                <span>View all {recentDocs.length} documents</span>
                <ArrowRight size={15} />
              </button>
            )}
          </section>
        </div>
      </div>

      {/* Mobile FAB */}
      <button
        type="button"
        onClick={() => setFabOpen(true)}
        aria-label="Create or open file"
        className="absolute right-4 bottom-4 flex h-14 w-14 items-center justify-center rounded-2xl bg-[var(--pc-button)] text-white shadow-lg transition-transform active:scale-95 md:hidden"
      >
        <Plus size={26} />
      </button>

      {/* Mobile FAB Sheet */}
      {fabOpen && (
        <div
          className="fixed inset-0 z-40 flex items-end justify-center bg-[var(--pc-scrim)]"
          onClick={() => setFabOpen(false)}
        >
          <div
            className="w-full max-w-lg rounded-t-3xl bg-[var(--pc-surface)] pt-2 pb-6 shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="mx-auto mb-2 h-1 w-9 rounded-full bg-[var(--pc-handle)]" />
            {[
              { label: 'Open PDF', Icon: FolderOpen, onClick: onBrowse },
              { label: 'Create PDF', Icon: FilePlus2, onClick: onOpenCreate },
              { label: 'New scan', Icon: Camera, onClick: onOpenScan },
              { label: 'Combine files', Icon: Combine, onClick: onOpenCombine },
              { label: 'Edit PDF', Icon: FilePenLine, onClick: () => onToolForFile('edit') },
            ].map(({ label, Icon, onClick }) => (
              <button
                key={label}
                type="button"
                onClick={() => {
                  setFabOpen(false);
                  onClick();
                }}
                className="flex min-h-[52px] w-full items-center gap-4 px-5 text-[15.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
              >
                <Icon size={21} className="text-[var(--pc-accent)]" />
                <span>{label}</span>
              </button>
            ))}
          </div>
        </div>
      )}

      {/* Confirm Clear Recent */}
      {confirmClear && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-4"
          onClick={() => setConfirmClear(false)}
        >
          <div
            className="w-full max-w-sm rounded-3xl bg-[var(--pc-surface)] p-6 shadow-xl"
            onClick={(e) => e.stopPropagation()}
          >
            <h3 className="text-[18px] font-semibold text-[var(--pc-label)]">
              Clear local library?
            </h3>
            <p className="mt-2 text-[14px] text-[var(--pc-text-secondary)]">
              All {docs.length} locally saved {docs.length === 1 ? 'document' : 'documents'} will be
              removed from this browser.
            </p>
            <div className="mt-6 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setConfirmClear(false)}
                className="min-h-[44px] rounded-full px-4 text-[14px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => {
                  setConfirmClear(false);
                  onClearRecent();
                }}
                className="min-h-[44px] rounded-full bg-[var(--pc-red-soft)] px-5 text-[14px] font-semibold text-[var(--pc-red)] hover:opacity-90"
              >
                Clear
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Confirm Delete Selected */}
      {confirmDelete && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-4"
          onClick={() => setConfirmDelete(false)}
        >
          <div
            className="w-full max-w-sm rounded-3xl bg-[var(--pc-surface)] p-6 shadow-xl"
            onClick={(e) => e.stopPropagation()}
          >
            <h3 className="text-[18px] font-semibold text-[var(--pc-label)]">
              Delete {selectedIds.length} {selectedIds.length === 1 ? 'document' : 'documents'}?
            </h3>
            <p className="mt-2 text-[14px] text-[var(--pc-text-secondary)]">
              Selected files will be permanently removed from browser storage.
            </p>
            <div className="mt-6 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setConfirmDelete(false)}
                className="min-h-[44px] rounded-full px-4 text-[14px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => {
                  setConfirmDelete(false);
                  onDeleteDocs(selectedIds);
                  setSelectedIds([]);
                }}
                className="min-h-[44px] rounded-full bg-[var(--pc-red-soft)] px-5 text-[14px] font-semibold text-[var(--pc-red)] hover:opacity-90"
              >
                Delete
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
