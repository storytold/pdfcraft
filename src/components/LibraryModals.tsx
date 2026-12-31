import React, { useMemo, useState } from 'react';
import {
  AlertTriangle,
  Clock,
  RefreshCw,
  ShieldCheck,
  Trash2,
  X,
} from 'lucide-react';
import type {
  DocHistoryEvent,
  SearchPrivacySettings,
  StoredDocMeta,
} from '../types';
import { checkNameConflict, sanitizeDocumentName } from '../library/localLibrary';
import { formatWhen } from '../theme';

interface MoveCopyRenameModalProps {
  mode: 'rename' | 'move' | 'copy';
  doc: StoredDocMeta;
  allDocs: StoredDocMeta[];
  collections: string[];
  localFolders: string[];
  onClose: () => void;
  onConfirm: (params: {
    name: string;
    collection: string;
    localFolder: string;
    replaceDocId?: string;
  }) => void;
}

export function MoveCopyRenameModal({
  mode,
  doc,
  allDocs,
  collections,
  localFolders,
  onClose,
  onConfirm,
}: MoveCopyRenameModalProps) {
  const [name, setName] = useState(
    mode === 'copy' ? doc.name.replace(/\.pdf$/i, '') + ' (copy).pdf' : doc.name
  );
  const [collection, setCollection] = useState(doc.folder);
  const [localFolder, setLocalFolder] = useState(doc.localFolder || 'General');

  const conflict = useMemo(
    () =>
      checkNameConflict(
        allDocs,
        name,
        collection,
        localFolder,
        mode === 'copy' ? undefined : doc.id
      ),
    [allDocs, name, collection, localFolder, mode, doc.id]
  );

  const title =
    mode === 'rename' ? 'Rename document' : mode === 'move' ? 'Move document' : 'Copy document';

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const sanitized = sanitizeDocumentName(name, doc.format || 'pdf');
    if (conflict.hasConflict) {
      // Protect from accidental overwrite: default submit uses conflict-free suggestion
      onConfirm({ name: conflict.suggestedName, collection, localFolder });
      return;
    }
    onConfirm({ name: sanitized, collection, localFolder });
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-4"
      onClick={onClose}
    >
      <form
        onSubmit={handleSubmit}
        onClick={(e) => e.stopPropagation()}
        className="w-full max-w-md rounded-3xl bg-[var(--pc-surface)] p-6 shadow-xl"
      >
        <div className="flex items-center justify-between gap-2">
          <h2 className="text-[18px] font-semibold text-[var(--pc-label)]">{title}</h2>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close dialog"
            className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <X size={18} />
          </button>
        </div>

        <div className="mt-4 space-y-4">
          <div className="space-y-1.5">
            <label htmlFor="lib-doc-name" className="block text-[13px] font-medium text-[var(--pc-text)]">
              Document name
            </label>
            <input
              id="lib-doc-name"
              type="text"
              value={name}
              onChange={(e) => setName(e.target.value)}
              autoFocus
              className="h-11 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3.5 text-[14px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:bg-[var(--pc-surface)] focus:outline-none"
            />
          </div>

          {mode !== 'rename' && (
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div className="space-y-1.5">
                <label htmlFor="lib-dest-collection" className="block text-[13px] font-medium text-[var(--pc-text)]">
                  Collection
                </label>
                <select
                  id="lib-dest-collection"
                  value={collection}
                  onChange={(e) => setCollection(e.target.value)}
                  className="h-11 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3 text-[13.5px] text-[var(--pc-text)]"
                >
                  <option value="Browser Storage">Unfiled</option>
                  {collections.map((c) => (
                    <option key={c} value={c}>
                      {c}
                    </option>
                  ))}
                </select>
              </div>
              <div className="space-y-1.5">
                <label htmlFor="lib-dest-folder" className="block text-[13px] font-medium text-[var(--pc-text)]">
                  Local folder
                </label>
                <select
                  id="lib-dest-folder"
                  value={localFolder}
                  onChange={(e) => setLocalFolder(e.target.value)}
                  className="h-11 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3 text-[13.5px] text-[var(--pc-text)]"
                >
                  {localFolders.map((f) => (
                    <option key={f} value={f}>
                      {f}
                    </option>
                  ))}
                </select>
              </div>
            </div>
          )}

          {conflict.hasConflict && conflict.conflictingDoc && (
            <div className="rounded-2xl border border-[#D9822B]/40 bg-[#FFF4E5] p-3.5 text-[13px] text-[#5C3A16] dark:bg-[#3A2814] dark:text-[#FFD6A5]">
              <div className="flex items-start gap-2">
                <AlertTriangle size={16} className="mt-0.5 shrink-0" />
                <div>
                  <p className="font-semibold">Filename already exists in this destination</p>
                  <p className="mt-0.5">
                    To prevent accidental overwrite, saving will keep both as{' '}
                    <span className="font-semibold">{conflict.suggestedName}</span>.
                  </p>
                </div>
              </div>
            </div>
          )}
        </div>

        <div className="mt-6 flex flex-wrap justify-end gap-2">
          <button
            type="button"
            onClick={onClose}
            className="min-h-[42px] rounded-full px-4 text-[14px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
          >
            Cancel
          </button>
          {conflict.hasConflict && conflict.conflictingDoc && mode !== 'copy' && (
            <button
              type="button"
              onClick={() =>
                onConfirm({
                  name: sanitizeDocumentName(name, doc.format || 'pdf'),
                  collection,
                  localFolder,
                  replaceDocId: conflict.conflictingDoc!.id,
                })
              }
              className="min-h-[42px] rounded-full bg-[var(--pc-red-soft)] px-4 text-[13.5px] font-semibold text-[var(--pc-red)] hover:opacity-90"
            >
              Replace existing
            </button>
          )}
          <button
            type="submit"
            className="min-h-[42px] rounded-full bg-[var(--pc-button)] px-5 text-[14px] font-semibold text-white hover:opacity-90"
          >
            {conflict.hasConflict ? 'Keep both' : mode === 'rename' ? 'Save name' : mode === 'move' ? 'Move' : 'Create copy'}
          </button>
        </div>
      </form>
    </div>
  );
}

interface HistoryModalProps {
  title: string;
  events: DocHistoryEvent[];
  onClose: () => void;
  onClear?: () => void;
}

const ACTION_LABELS: Record<DocHistoryEvent['action'], string> = {
  imported: 'Imported',
  opened: 'Opened',
  renamed: 'Renamed',
  duplicated: 'Duplicated',
  moved: 'Moved',
  copied: 'Copied',
  tagged: 'Tagged',
  pinned: 'Pinned',
  unpinned: 'Unpinned',
  favorited: 'Added to favorites',
  unfavorited: 'Removed from favorites',
  exported: 'Exported',
  shared: 'Shared',
  trashed: 'Moved to Recently Deleted',
  restored: 'Restored from Recently Deleted',
  deleted_permanently: 'Deleted permanently',
  permission_revoked: 'Access revoked',
  permission_restored: 'Access restored',
  indexed: 'Content indexed locally',
  index_purged: 'Search index purged',
};

export function DocumentHistoryModal({ title, events, onClose, onClear }: HistoryModalProps) {
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-4"
      onClick={onClose}
    >
      <div
        onClick={(e) => e.stopPropagation()}
        className="flex max-h-[80vh] w-full max-w-lg flex-col overflow-hidden rounded-3xl bg-[var(--pc-surface)] shadow-xl"
      >
        <div className="flex items-center justify-between border-b border-[var(--pc-divider)] px-6 py-4">
          <div className="flex items-center gap-2.5 min-w-0">
            <Clock size={18} className="shrink-0 text-[var(--pc-accent)]" />
            <h2 className="truncate text-[17px] font-semibold text-[var(--pc-label)]">{title}</h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close history"
            className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <X size={18} />
          </button>
        </div>

        <div className="flex-1 overflow-y-auto px-6 py-4">
          {events.length === 0 ? (
            <p className="py-10 text-center text-[14px] text-[var(--pc-text-secondary)]">
              No activity recorded yet.
            </p>
          ) : (
            <ol className="divide-y divide-[var(--pc-divider)]">
              {events.map((evt) => (
                <li key={evt.id} className="py-3">
                  <div className="flex items-baseline justify-between gap-3">
                    <span className="text-[14px] font-medium text-[var(--pc-text)]">
                      {ACTION_LABELS[evt.action] || evt.action}
                    </span>
                    <span className="shrink-0 tabular-nums text-[12px] text-[var(--pc-text-tertiary)]">
                      {formatWhen(evt.timestamp)}
                    </span>
                  </div>
                  <p className="mt-0.5 truncate text-[12.5px] text-[var(--pc-text-secondary)]">
                    {evt.docName}
                    {evt.detail ? ` · ${evt.detail}` : ''}
                  </p>
                </li>
              ))}
            </ol>
          )}
        </div>

        <div className="flex items-center justify-between border-t border-[var(--pc-divider)] px-6 py-3">
          {onClear && events.length > 0 ? (
            <button
              type="button"
              onClick={onClear}
              className="min-h-[40px] rounded-full px-3 text-[13px] font-medium text-[var(--pc-red)] hover:bg-[var(--pc-red-soft)]"
            >
              Clear history
            </button>
          ) : (
            <span />
          )}
          <button
            type="button"
            onClick={onClose}
            className="min-h-[40px] rounded-full bg-[var(--pc-button)] px-5 text-[13.5px] font-semibold text-white"
          >
            Done
          </button>
        </div>
      </div>
    </div>
  );
}

interface SearchPrivacyModalProps {
  privacy: SearchPrivacySettings;
  collections: string[];
  localFolders: string[];
  indexedCount: number;
  isIndexing: boolean;
  onUpdate: (next: SearchPrivacySettings) => void;
  onRebuildIndex: () => void;
  onPurgeIndex: () => void;
  onClose: () => void;
}

export function SearchPrivacyModal({
  privacy,
  collections,
  localFolders,
  indexedCount,
  isIndexing,
  onUpdate,
  onRebuildIndex,
  onPurgeIndex,
  onClose,
}: SearchPrivacyModalProps) {
  const toggleFolder = (folder: string) => {
    const exists = privacy.excludedFolders.includes(folder);
    onUpdate({
      ...privacy,
      excludedFolders: exists
        ? privacy.excludedFolders.filter((f) => f !== folder)
        : [...privacy.excludedFolders, folder],
    });
  };

  const toggleCollection = (col: string) => {
    const exists = privacy.excludedCollections.includes(col);
    onUpdate({
      ...privacy,
      excludedCollections: exists
        ? privacy.excludedCollections.filter((c) => c !== col)
        : [...privacy.excludedCollections, col],
    });
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-4"
      onClick={onClose}
    >
      <div
        onClick={(e) => e.stopPropagation()}
        className="flex max-h-[85vh] w-full max-w-lg flex-col overflow-hidden rounded-3xl bg-[var(--pc-surface)] shadow-xl"
      >
        <div className="flex items-center justify-between border-b border-[var(--pc-divider)] px-6 py-4">
          <div className="flex items-center gap-2.5">
            <ShieldCheck size={18} className="text-[var(--pc-accent)]" />
            <h2 className="text-[17px] font-semibold text-[var(--pc-label)]">
              Search index &amp; privacy
            </h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close search privacy"
            className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <X size={18} />
          </button>
        </div>

        <div className="flex-1 space-y-5 overflow-y-auto px-6 py-5">
          <p className="tabular-nums text-[13px] text-[var(--pc-text-secondary)]">
            All indexing runs strictly on-device. {indexedCount}{' '}
            {indexedCount === 1 ? 'document currently has' : 'documents currently have'} locally
            indexed text content.
          </p>

          <div className="divide-y divide-[var(--pc-divider)] rounded-2xl border border-[var(--pc-divider)] px-4">
            <label className="flex min-h-[58px] cursor-pointer items-center justify-between gap-3 py-2.5">
              <span>
                <span className="block text-[14px] font-medium text-[var(--pc-text)]">
                  Index document metadata
                </span>
                <span className="block text-[12.5px] text-[var(--pc-text-secondary)]">
                  Allows searching tags, collections, folders, authors, and subjects.
                </span>
              </span>
              <input
                type="checkbox"
                checked={privacy.indexMetadata}
                onChange={(e) => onUpdate({ ...privacy, indexMetadata: e.target.checked })}
                className="h-5 w-5 shrink-0 accent-[var(--pc-accent)]"
              />
            </label>

            <label className="flex min-h-[58px] cursor-pointer items-center justify-between gap-3 py-2.5">
              <span>
                <span className="block text-[14px] font-medium text-[var(--pc-text)]">
                  Index PDF text content (opt-in)
                </span>
                <span className="block text-[12.5px] text-[var(--pc-text-secondary)]">
                  Stores extracted text snippets inside local browser storage only.
                </span>
              </span>
              <input
                type="checkbox"
                checked={privacy.indexContent}
                onChange={(e) => onUpdate({ ...privacy, indexContent: e.target.checked })}
                className="h-5 w-5 shrink-0 accent-[var(--pc-accent)]"
              />
            </label>
          </div>

          <div className="space-y-2">
            <h3 className="text-[13px] font-semibold text-[var(--pc-text)]">
              Exclude local folders from content index
            </h3>
            <div className="flex flex-wrap gap-2">
              {localFolders.map((f) => {
                const excluded = privacy.excludedFolders.includes(f);
                return (
                  <button
                    key={f}
                    type="button"
                    aria-pressed={excluded}
                    onClick={() => toggleFolder(f)}
                    className={`min-h-[36px] rounded-full px-3.5 text-[13px] font-medium transition-colors ${
                      excluded
                        ? 'bg-[var(--pc-red-soft)] text-[var(--pc-red)]'
                        : 'border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[var(--pc-text)]'
                    }`}
                  >
                    {excluded ? `Excluded: ${f}` : f}
                  </button>
                );
              })}
            </div>
          </div>

          <div className="space-y-2">
            <h3 className="text-[13px] font-semibold text-[var(--pc-text)]">
              Exclude collections from content index
            </h3>
            <div className="flex flex-wrap gap-2">
              {collections.map((c) => {
                const excluded = privacy.excludedCollections.includes(c);
                return (
                  <button
                    key={c}
                    type="button"
                    aria-pressed={excluded}
                    onClick={() => toggleCollection(c)}
                    className={`min-h-[36px] rounded-full px-3.5 text-[13px] font-medium transition-colors ${
                      excluded
                        ? 'bg-[var(--pc-red-soft)] text-[var(--pc-red)]'
                        : 'border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[var(--pc-text)]'
                    }`}
                  >
                    {excluded ? `Excluded: ${c}` : c}
                  </button>
                );
              })}
            </div>
          </div>

          <div className="flex flex-wrap gap-2 pt-1">
            <button
              type="button"
              disabled={!privacy.indexContent || isIndexing}
              onClick={onRebuildIndex}
              className="flex min-h-[42px] items-center gap-2 rounded-full bg-[var(--pc-accent-soft)] px-4 text-[13.5px] font-semibold text-[var(--pc-accent)] disabled:opacity-50"
            >
              <RefreshCw size={15} className={isIndexing ? 'animate-spin' : ''} />
              <span>{isIndexing ? 'Indexing...' : 'Rebuild content index'}</span>
            </button>
            <button
              type="button"
              onClick={onPurgeIndex}
              className="flex min-h-[42px] items-center gap-2 rounded-full bg-[var(--pc-red-soft)] px-4 text-[13.5px] font-semibold text-[var(--pc-red)]"
            >
              <Trash2 size={15} />
              <span>Purge content index</span>
            </button>
          </div>
        </div>

        <div className="flex justify-end border-t border-[var(--pc-divider)] px-6 py-3">
          <button
            type="button"
            onClick={onClose}
            className="min-h-[40px] rounded-full bg-[var(--pc-button)] px-5 text-[13.5px] font-semibold text-white"
          >
            Done
          </button>
        </div>
      </div>
    </div>
  );
}

interface BatchMoveModalProps {
  count: number;
  collections: string[];
  localFolders: string[];
  onClose: () => void;
  onConfirm: (collection: string, localFolder: string) => void;
}

export function BatchMoveModal({
  count,
  collections,
  localFolders,
  onClose,
  onConfirm,
}: BatchMoveModalProps) {
  const [collection, setCollection] = useState(collections[0] || 'Browser Storage');
  const [localFolder, setLocalFolder] = useState(localFolders[0] || 'General');

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-4"
      onClick={onClose}
    >
      <div
        onClick={(e) => e.stopPropagation()}
        className="w-full max-w-sm rounded-3xl bg-[var(--pc-surface)] p-6 shadow-xl"
      >
        <h2 className="text-[18px] font-semibold text-[var(--pc-label)]">
          Move {count} {count === 1 ? 'document' : 'documents'}
        </h2>
        <div className="mt-4 space-y-3">
          <div className="space-y-1.5">
            <label htmlFor="batch-collection" className="block text-[13px] font-medium text-[var(--pc-text)]">
              Collection
            </label>
            <select
              id="batch-collection"
              value={collection}
              onChange={(e) => setCollection(e.target.value)}
              className="h-11 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3 text-[14px] text-[var(--pc-text)]"
            >
              <option value="Browser Storage">Unfiled</option>
              {collections.map((c) => (
                <option key={c} value={c}>
                  {c}
                </option>
              ))}
            </select>
          </div>
          <div className="space-y-1.5">
            <label htmlFor="batch-folder" className="block text-[13px] font-medium text-[var(--pc-text)]">
              Local folder
            </label>
            <select
              id="batch-folder"
              value={localFolder}
              onChange={(e) => setLocalFolder(e.target.value)}
              className="h-11 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3 text-[14px] text-[var(--pc-text)]"
            >
              {localFolders.map((f) => (
                <option key={f} value={f}>
                  {f}
                </option>
              ))}
            </select>
          </div>
        </div>
        <div className="mt-6 flex justify-end gap-2">
          <button
            type="button"
            onClick={onClose}
            className="min-h-[42px] rounded-full px-4 text-[14px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
          >
            Cancel
          </button>
          <button
            type="button"
            onClick={() => onConfirm(collection, localFolder)}
            className="min-h-[42px] rounded-full bg-[var(--pc-button)] px-5 text-[14px] font-semibold text-white"
          >
            Move selected
          </button>
        </div>
      </div>
    </div>
  );
}
