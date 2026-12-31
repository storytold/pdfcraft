import { useState } from 'react';
import { ArrowDownWideNarrow, Clock, Search, X } from 'lucide-react';
import type { StoredDocMeta } from '../types';
import { FileListRow } from './FileRowItem';

interface SearchViewProps {
  docs: StoredDocMeta[];
  recentSearches: string[];
  onAddRecentSearch: (q: string) => void;
  onRemoveRecentSearch: (q: string) => void;
  onOpenDoc: (doc: StoredDocMeta) => void;
  onDocMenu: (doc: StoredDocMeta) => void;
}

type SortKey = 'relevant' | 'az' | 'za' | 'oldest' | 'newest';

const SORT_LABELS: Record<SortKey, string> = {
  relevant: 'Most relevant',
  az: 'Name A→Z',
  za: 'Name Z→A',
  oldest: 'Least recently modified',
  newest: 'Most recently modified',
};

export function SearchView({
  docs,
  recentSearches,
  onAddRecentSearch,
  onRemoveRecentSearch,
  onOpenDoc,
  onDocMenu,
}: SearchViewProps) {
  const [query, setQuery] = useState('');
  const [sort, setSort] = useState<SortKey>('relevant');
  const [sortOpen, setSortOpen] = useState(false);

  const trimmed = query.trim().toLowerCase();
  const matches = trimmed
    ? docs
        .filter((d) => d.name.toLowerCase().includes(trimmed))
        .sort((a, b) => {
          if (sort === 'az') return a.name.toLowerCase().localeCompare(b.name.toLowerCase());
          if (sort === 'za') return b.name.toLowerCase().localeCompare(a.name.toLowerCase());
          if (sort === 'oldest') return a.updatedAt - b.updatedAt;
          if (sort === 'newest') return b.updatedAt - a.updatedAt;
          const ai = a.name.toLowerCase().indexOf(trimmed);
          const bi = b.name.toLowerCase().indexOf(trimmed);
          return ai - bi || b.openedAt - a.openedAt;
        })
    : [];

  return (
    <div className="flex h-full w-full flex-col bg-[var(--pc-home)]">
      <div className="mx-auto flex h-full w-full max-w-4xl flex-col">
        <div className="px-3 pt-2.5 pb-2">
          <form
            onSubmit={(e) => {
              e.preventDefault();
              if (query.trim()) onAddRecentSearch(query.trim());
            }}
            className="flex items-center gap-2.5 rounded-full bg-[var(--pc-surface-raised)] px-3.5 py-2.5"
          >
            <Search size={20} className="shrink-0 text-[var(--pc-text-secondary)]" />
            <input
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Search your files"
              className="flex-1 bg-transparent text-[16px] text-[var(--pc-text)] placeholder-[var(--pc-text-secondary)] focus:outline-none"
            />
            {query && (
              <button
                type="button"
                onClick={() => setQuery('')}
                className="flex h-6 w-6 items-center justify-center rounded-full text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]"
                aria-label="Clear search"
              >
                <X size={16} />
              </button>
            )}
          </form>
        </div>

        <div className="flex-1 overflow-y-auto">
          {!trimmed ? (
            <div className="pt-2">
              {recentSearches.length > 0 ? (
                <>
                  <div className="px-4 py-2 text-[13px] font-semibold text-[var(--pc-text-secondary)]">
                    Recent searches
                  </div>
                  {recentSearches.map((term) => (
                    <div
                      key={term}
                      className="flex items-center gap-3 px-4 py-2.5 hover:bg-[var(--pc-surface-raised)]"
                    >
                      <Clock size={18} className="shrink-0 text-[var(--pc-text-secondary)]" />
                      <button
                        type="button"
                        onClick={() => setQuery(term)}
                        className="flex-1 text-left text-[15px] text-[var(--pc-text)]"
                      >
                        {term}
                      </button>
                      <button
                        type="button"
                        onClick={() => onRemoveRecentSearch(term)}
                        className="flex h-8 w-8 items-center justify-center rounded-full text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]"
                        aria-label={`Remove ${term}`}
                      >
                        <X size={16} />
                      </button>
                    </div>
                  ))}
                </>
              ) : (
                <div className="px-8 py-14 text-center">
                  <p className="text-[14px] text-[var(--pc-text-secondary)]">
                    Find PDFs saved in this browser by name.
                  </p>
                </div>
              )}
            </div>
          ) : (
            <div>
              <div className="flex items-center justify-between px-4 py-2">
                <span className="text-[13px] font-medium text-[var(--pc-text-secondary)]">
                  {matches.length} {matches.length === 1 ? 'result' : 'results'} on this device
                </span>
                <div className="relative">
                  <button
                    type="button"
                    onClick={() => setSortOpen((v) => !v)}
                    className="flex items-center gap-1.5 rounded-full px-2.5 py-1 text-[13px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                  >
                    <ArrowDownWideNarrow size={15} />
                    <span>{SORT_LABELS[sort]}</span>
                  </button>
                  {sortOpen && (
                    <>
                      <div className="fixed inset-0 z-20" onClick={() => setSortOpen(false)} />
                      <div className="absolute right-0 z-30 mt-1 w-52 rounded-[10px] border border-[var(--pc-divider)] bg-[var(--pc-menu)] py-1 shadow-lg">
                        {(Object.keys(SORT_LABELS) as SortKey[]).map((k) => (
                          <button
                            key={k}
                            type="button"
                            onClick={() => {
                              setSort(k);
                              setSortOpen(false);
                            }}
                            className="w-full px-4 py-2 text-left text-[14px] hover:bg-[var(--pc-surface-raised)]"
                            style={{
                              color: k === sort ? 'var(--pc-accent)' : 'var(--pc-text)',
                              fontWeight: k === sort ? 600 : 400,
                            }}
                          >
                            {SORT_LABELS[k]}
                          </button>
                        ))}
                      </div>
                    </>
                  )}
                </div>
              </div>
              {matches.length === 0 ? (
                <div className="px-8 py-12 text-center">
                  <h3 className="text-[17px] font-semibold text-[var(--pc-text)]">No results</h3>
                  <p className="mt-1 text-[14px] text-[var(--pc-text-secondary)]">
                    Check the spelling, or try a shorter name.
                  </p>
                </div>
              ) : (
                matches.map((d) => (
                  <FileListRow
                    key={d.id}
                    doc={d}
                    selecting={false}
                    selected={false}
                    onOpen={() => {
                      if (query.trim()) onAddRecentSearch(query.trim());
                      onOpenDoc(d);
                    }}
                    onToggleSelect={() => {}}
                    onMenu={() => onDocMenu(d)}
                  />
                ))
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
