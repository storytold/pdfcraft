import React, { useEffect, useRef, useState } from 'react';
import {
  Bookmark,
  BookmarkPlus,
  Download,
  ListTree,
  Paperclip,
  Pencil,
  Trash2,
  X,
  LayoutGrid,
} from 'lucide-react';
import type { PDFDocumentProxy } from 'pdfjs-dist';
import {
  type ReaderAttachmentItem,
  type ReaderBookmark,
  type ReaderOutlineNode,
  type ReaderPanelTab,
  ThumbnailLruCache,
  formatBytesCompact,
} from '../reader/readerModel';
import { downloadBytes } from '../lib/pdfEngine';

interface LazyThumbProps {
  pdfDoc: PDFDocumentProxy;
  docId: string;
  pageIndex: number;
  rotation: number;
  active: boolean;
  cache: ThumbnailLruCache;
  onSelect: (pageIndex: number) => void;
}

function LazyThumb({
  pdfDoc,
  docId,
  pageIndex,
  rotation,
  active,
  cache,
  onSelect,
}: LazyThumbProps) {
  const ref = useRef<HTMLButtonElement>(null);
  const key = `${docId}:${pageIndex}:${rotation}`;
  const [dataUrl, setDataUrl] = useState<string | null>(() => cache.get(key) ?? null);
  const [visible, setVisible] = useState(false);

  useEffect(() => {
    setDataUrl(cache.get(key) ?? null);
  }, [cache, key]);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const obs = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) {
          setVisible(true);
          obs.disconnect();
        }
      },
      { rootMargin: '180px' }
    );
    obs.observe(el);
    return () => obs.disconnect();
  }, []);

  useEffect(() => {
    if (!visible || dataUrl) return;
    let cancelled = false;
    (async () => {
      try {
        const page = await pdfDoc.getPage(pageIndex + 1);
        if (cancelled) return;
        const rot = (((page.rotate + rotation) % 360) + 360) % 360;
        const base = page.getViewport({ scale: 1, rotation: rot });
        const scale = Math.min(0.45, 130 / Math.max(1, base.width));
        const vp = page.getViewport({ scale, rotation: rot });
        const canvas = document.createElement('canvas');
        canvas.width = Math.max(1, Math.round(vp.width));
        canvas.height = Math.max(1, Math.round(vp.height));
        const ctx = canvas.getContext('2d');
        if (ctx) {
          ctx.fillStyle = '#ffffff';
          ctx.fillRect(0, 0, canvas.width, canvas.height);
          await page.render({ canvasContext: ctx, viewport: vp }).promise;
        }
        if (!cancelled) {
          const url = canvas.toDataURL('image/jpeg', 0.72);
          cache.set(key, url);
          setDataUrl(url);
        }
        canvas.width = 0;
        canvas.height = 0;
        page.cleanup();
      } catch {
        // Ignore cancelled thumbnail renders
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [visible, dataUrl, pdfDoc, pageIndex, rotation, cache, key]);

  return (
    <button
      ref={ref}
      type="button"
      onClick={() => onSelect(pageIndex)}
      className={`group flex flex-col items-center gap-1.5 rounded-xl p-2 transition-colors ${
        active
          ? 'bg-[var(--pc-accent-soft)] ring-2 ring-[var(--pc-accent)]'
          : 'hover:bg-[var(--pc-surface-raised)]'
      }`}
    >
      <div className="flex aspect-[3/4] w-full items-center justify-center overflow-hidden rounded-md border border-[var(--pc-divider)] bg-white shadow-sm">
        {dataUrl ? (
          <img
            src={dataUrl}
            alt={`Page ${pageIndex + 1} thumbnail`}
            className="h-full w-full object-contain"
            loading="lazy"
          />
        ) : (
          <span className="text-[11px] font-medium text-[#94a3b8]">{pageIndex + 1}</span>
        )}
      </div>
      <span
        className={`tabular-nums text-[11.5px] font-medium ${
          active ? 'text-[var(--pc-accent)]' : 'text-[var(--pc-text-secondary)]'
        }`}
      >
        {pageIndex + 1}
      </span>
    </button>
  );
}

interface ReaderSidePanelProps {
  open: boolean;
  tab: ReaderPanelTab;
  onChangeTab: (tab: ReaderPanelTab) => void;
  onClose: () => void;
  pdfDoc: PDFDocumentProxy;
  docId: string;
  pageCount: number;
  currentPage: number;
  rotation: number;
  outline: ReaderOutlineNode[];
  bookmarks: ReaderBookmark[];
  attachments: ReaderAttachmentItem[];
  thumbnailCache: ThumbnailLruCache;
  onJumpToPage: (pageIndex: number) => void;
  onOpenExternalUrl: (url: string) => void;
  onToggleBookmark: () => void;
  onRenameBookmark: (id: string, label: string) => void;
  onDeleteBookmark: (id: string) => void;
  onShowToast: (msg: string) => void;
}

export function ReaderSidePanel({
  open,
  tab,
  onChangeTab,
  onClose,
  pdfDoc,
  docId,
  pageCount,
  currentPage,
  rotation,
  outline,
  bookmarks,
  attachments,
  thumbnailCache,
  onJumpToPage,
  onOpenExternalUrl,
  onToggleBookmark,
  onRenameBookmark,
  onDeleteBookmark,
  onShowToast,
}: ReaderSidePanelProps) {
  const [editingBmId, setEditingBmId] = useState<string | null>(null);
  const [bmDraft, setBmDraft] = useState('');

  if (!open) return null;

  const isBookmarked = bookmarks.some((b) => b.pageIndex === currentPage);

  return (
    <div className="no-print fixed inset-0 z-40 flex lg:static lg:inset-auto lg:z-auto lg:shrink-0">
      {/* Backdrop on mobile/tablet overlay */}
      <div
        className="fixed inset-0 bg-[var(--pc-scrim)] lg:hidden"
        onClick={onClose}
        aria-hidden="true"
      />

      <aside
        aria-label="Document navigation"
        className="relative z-10 flex h-full w-[300px] max-w-[85vw] flex-col border-r border-[var(--pc-divider)] bg-[var(--pc-surface)] shadow-2xl lg:w-[272px] lg:shadow-none"
      >
        <div className="flex h-13 shrink-0 items-center justify-between border-b border-[var(--pc-divider)] px-3">
          <span className="text-[14px] font-semibold text-[var(--pc-label)]">Navigator</span>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close navigator"
            className="flex h-8 w-8 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <X size={18} />
          </button>
        </div>

        {/* Tab strip */}
        <div
          role="tablist"
          aria-label="Reader panel tabs"
          className="grid shrink-0 grid-cols-4 border-b border-[var(--pc-divider)] bg-[var(--pc-surface)]"
        >
          {(
            [
              ['thumbnails', 'Pages', LayoutGrid],
              ['outline', 'Outline', ListTree],
              ['bookmarks', 'Marks', Bookmark],
              ['attachments', 'Files', Paperclip],
            ] as const
          ).map(([id, label, Icon]) => {
            const active = tab === id;
            const badge =
              id === 'bookmarks'
                ? bookmarks.length
                : id === 'attachments'
                ? attachments.length
                : 0;
            return (
              <button
                key={id}
                role="tab"
                type="button"
                aria-selected={active}
                onClick={() => onChangeTab(id)}
                className={`relative flex flex-col items-center gap-0.5 py-2 text-[10.5px] font-medium transition-colors ${
                  active
                    ? 'border-b-2 border-[var(--pc-accent)] text-[var(--pc-accent)]'
                    : 'text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface-raised)]'
                }`}
              >
                <Icon size={16} />
                <span>
                  {label}
                  {badge > 0 ? ` (${badge})` : ''}
                </span>
              </button>
            );
          })}
        </div>

        {/* Body */}
        <div className="min-h-0 flex-1 overflow-y-auto p-3">
          {tab === 'thumbnails' && (
            <div className="grid grid-cols-2 gap-2">
              {Array.from({ length: pageCount }, (_, i) => (
                <LazyThumb
                  key={i}
                  pdfDoc={pdfDoc}
                  docId={docId}
                  pageIndex={i}
                  rotation={rotation}
                  active={i === currentPage}
                  cache={thumbnailCache}
                  onSelect={(p) => {
                    onJumpToPage(p);
                    if (window.innerWidth < 1024) onClose();
                  }}
                />
              ))}
            </div>
          )}

          {tab === 'outline' && (
            <div>
              {outline.length === 0 ? (
                <p className="py-8 text-center text-[13px] text-[var(--pc-text-secondary)]">
                  This document has no table of contents.
                </p>
              ) : (
                <ul className="space-y-0.5">
                  {outline.map((item) => (
                    <li key={item.id}>
                      <button
                        type="button"
                        onClick={() => {
                          if (item.pageIndex !== null) {
                            onJumpToPage(item.pageIndex);
                            if (window.innerWidth < 1024) onClose();
                          } else if (item.url) {
                            onOpenExternalUrl(item.url);
                          }
                        }}
                        style={{ paddingLeft: `${8 + Math.min(item.depth, 5) * 12}px` }}
                        className="flex w-full items-center justify-between gap-2 rounded-lg py-2 pr-2.5 text-left text-[13px] text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                      >
                        <span className="truncate">{item.title}</span>
                        {item.pageIndex !== null && (
                          <span className="shrink-0 tabular-nums text-[11px] text-[var(--pc-text-tertiary)]">
                            {item.pageIndex + 1}
                          </span>
                        )}
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          )}

          {tab === 'bookmarks' && (
            <div className="space-y-2.5">
              <button
                type="button"
                onClick={onToggleBookmark}
                className="flex w-full items-center justify-center gap-2 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] py-2.5 text-[13px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-pressed)]"
              >
                {isBookmarked ? <Bookmark size={15} className="fill-current text-[var(--pc-accent)]" /> : <BookmarkPlus size={15} />}
                <span>{isBookmarked ? `Remove mark (Page ${currentPage + 1})` : `Bookmark page ${currentPage + 1}`}</span>
              </button>

              {bookmarks.length === 0 ? (
                <p className="py-6 text-center text-[13px] text-[var(--pc-text-secondary)]">
                  No bookmarks yet. Save key pages to jump back anytime.
                </p>
              ) : (
                <ul className="space-y-1.5">
                  {bookmarks.map((bm) => (
                    <li
                      key={bm.id}
                      className="rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-2.5"
                    >
                      {editingBmId === bm.id ? (
                        <form
                          onSubmit={(e) => {
                            e.preventDefault();
                            onRenameBookmark(bm.id, bmDraft);
                            setEditingBmId(null);
                          }}
                          className="flex gap-1.5"
                        >
                          <input
                            type="text"
                            value={bmDraft}
                            onChange={(e) => setBmDraft(e.target.value)}
                            autoFocus
                            aria-label="Bookmark label"
                            className="h-8 min-w-0 flex-1 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2 text-[12.5px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:outline-none"
                          />
                          <button
                            type="submit"
                            className="h-8 rounded-lg bg-[var(--pc-button)] px-2.5 text-[12px] font-semibold text-white"
                          >
                            Save
                          </button>
                        </form>
                      ) : (
                        <div className="flex items-center justify-between gap-2">
                          <button
                            type="button"
                            onClick={() => {
                              onJumpToPage(bm.pageIndex);
                              if (window.innerWidth < 1024) onClose();
                            }}
                            className="min-w-0 flex-1 text-left"
                          >
                            <div className="truncate text-[13px] font-medium text-[var(--pc-text)]">
                              {bm.label}
                            </div>
                            <div className="text-[11px] text-[var(--pc-text-tertiary)]">
                              Page {bm.pageIndex + 1}
                            </div>
                          </button>
                          <div className="flex shrink-0 items-center gap-0.5">
                            <button
                              type="button"
                              aria-label={`Rename bookmark ${bm.label}`}
                              onClick={() => {
                                setEditingBmId(bm.id);
                                setBmDraft(bm.label);
                              }}
                              className="flex h-7 w-7 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface)]"
                            >
                              <Pencil size={13} />
                            </button>
                            <button
                              type="button"
                              aria-label={`Delete bookmark ${bm.label}`}
                              onClick={() => onDeleteBookmark(bm.id)}
                              className="flex h-7 w-7 items-center justify-center rounded-full text-[var(--pc-red)] hover:bg-[var(--pc-surface)]"
                            >
                              <Trash2 size={13} />
                            </button>
                          </div>
                        </div>
                      )}
                    </li>
                  ))}
                </ul>
              )}
            </div>
          )}

          {tab === 'attachments' && (
            <div>
              {attachments.length === 0 ? (
                <p className="py-8 text-center text-[13px] text-[var(--pc-text-secondary)]">
                  No embedded attachments in this PDF.
                </p>
              ) : (
                <ul className="space-y-2">
                  {attachments.map((att) => (
                    <li
                      key={att.name}
                      className="flex items-center justify-between gap-2 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-2.5"
                    >
                      <div className="min-w-0 flex-1">
                        <div className="truncate text-[13px] font-medium text-[var(--pc-text)]">
                          {att.name}
                        </div>
                        <div className="text-[11px] text-[var(--pc-text-tertiary)]">
                          {formatBytesCompact(att.size)}
                        </div>
                      </div>
                      <button
                        type="button"
                        onClick={() => {
                          downloadBytes(att.content, att.name, att.mimeType);
                          onShowToast(`Saved ${att.name}`);
                        }}
                        aria-label={`Download ${att.name}`}
                        className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-[var(--pc-surface)] text-[var(--pc-accent)] hover:bg-[var(--pc-accent-soft)]"
                      >
                        <Download size={15} />
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          )}
        </div>
      </aside>
    </div>
  );
}
