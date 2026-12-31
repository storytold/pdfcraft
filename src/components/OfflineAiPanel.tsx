import React, { useRef } from 'react';
import { FolderOpen, GripVertical, ShieldCheck, Search, X } from 'lucide-react';
import type { StoredDocMeta } from '../types';
import { formatBytes } from '../theme';

interface OfflineAiPanelProps {
  width: number;
  onWidthChange: (next: number) => void;
  onClose: () => void;
  activeDoc: StoredDocMeta | null;
  totalDocs: number;
  onOpenDocuments: () => void;
  onOpenFile: () => void;
}

const MIN_WIDTH = 260;
const MAX_WIDTH = 480;

/**
 * Resizable offline-only AI Assistant panel.
 * Strictly honest: PdfCraft never uses cloud AI or automatic model downloads.
 * Exposes live document context and local quick actions until an offline model is imported.
 */
export function OfflineAiPanel({
  width,
  onWidthChange,
  onClose,
  activeDoc,
  totalDocs,
  onOpenDocuments,
  onOpenFile,
}: OfflineAiPanelProps) {
  const dragStartRef = useRef<{ x: number; w: number } | null>(null);

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    e.currentTarget.setPointerCapture(e.pointerId);
    dragStartRef.current = { x: e.clientX, w: width };
  };

  const onPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!dragStartRef.current) return;
    const delta = dragStartRef.current.x - e.clientX;
    const next = Math.max(MIN_WIDTH, Math.min(MAX_WIDTH, dragStartRef.current.w + delta));
    onWidthChange(next);
  };

  const onPointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if (dragStartRef.current) {
      e.currentTarget.releasePointerCapture(e.pointerId);
      dragStartRef.current = null;
    }
  };

  return (
    <aside
      aria-label="Local AI assistant panel"
      className="no-print relative hidden h-full shrink-0 border-l border-[var(--pc-divider)] bg-[var(--pc-surface)] lg:flex"
      style={{ width }}
    >
      {/* Draggable resize handle (mouse, touch, stylus, and keyboard accessible) */}
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label="Resize assistant panel"
        aria-valuemin={MIN_WIDTH}
        aria-valuemax={MAX_WIDTH}
        aria-valuenow={width}
        tabIndex={0}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onKeyDown={(e) => {
          if (e.key === 'ArrowLeft') onWidthChange(Math.min(MAX_WIDTH, width + 24));
          if (e.key === 'ArrowRight') onWidthChange(Math.max(MIN_WIDTH, width - 24));
        }}
        className="group flex h-full w-3 -ml-1.5 cursor-col-resize items-center justify-center transition-colors hover:bg-[var(--pc-accent-soft)]/70"
      >
        <span className="flex h-8 w-2.5 items-center justify-center rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] shadow-xs group-hover:border-[var(--pc-accent)]">
          <GripVertical size={10} className="text-[var(--pc-handle)] group-hover:text-[var(--pc-accent)]" />
        </span>
      </div>

      <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
        <div className="flex h-14 shrink-0 items-center justify-between border-b border-[var(--pc-divider)] px-4">
          <h2 className="truncate text-[15px] font-semibold text-[var(--pc-label)]">
            Local Assistant
          </h2>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close assistant panel"
            className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] transition-colors hover:bg-[var(--pc-surface-raised)]"
          >
            <X size={18} />
          </button>
        </div>

        <div className="flex-1 space-y-5 overflow-y-auto p-4">
          <div className="rounded-2xl bg-[var(--pc-surface-raised)] p-4">
            <div className="flex items-start gap-2.5">
              <ShieldCheck size={18} className="mt-0.5 shrink-0 text-[var(--pc-accent)]" />
              <div>
                <p className="text-[13.5px] font-semibold text-[var(--pc-text)]">
                  Offline model required
                </p>
                <p className="mt-1 text-[12.5px] leading-relaxed text-[var(--pc-text-secondary)]">
                  PdfCraft never sends documents to cloud AI or downloads weights automatically. On
                  Android builds with the isolated AI runtime, import a verified local model
                  manually to enable summaries and grounded Q&amp;A.
                </p>
              </div>
            </div>
          </div>

          <section className="space-y-2">
            <h3 className="text-[12px] font-semibold text-[var(--pc-text-secondary)]">
              Active context
            </h3>
            {activeDoc ? (
              <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3.5">
                <p className="truncate text-[14px] font-medium text-[var(--pc-text)]">
                  {activeDoc.name}
                </p>
                <p className="mt-1 tabular-nums text-[12px] text-[var(--pc-text-secondary)]">
                  {activeDoc.pageCount} {activeDoc.pageCount === 1 ? 'page' : 'pages'} ·{' '}
                  {formatBytes(activeDoc.size)} · {activeDoc.folder}
                </p>
              </div>
            ) : (
              <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3.5">
                <p className="text-[13px] text-[var(--pc-text-secondary)]">
                  {totalDocs === 0
                    ? 'No documents stored locally yet.'
                    : `${totalDocs} local ${totalDocs === 1 ? 'document' : 'documents'} indexed by filename.`}
                </p>
              </div>
            )}
          </section>

          <section className="space-y-2">
            <h3 className="text-[12px] font-semibold text-[var(--pc-text-secondary)]">
              Available offline now
            </h3>
            <div className="flex flex-col gap-2">
              <button
                type="button"
                onClick={onOpenDocuments}
                className="flex min-h-[44px] w-full items-center gap-2.5 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 text-left text-[13.5px] font-medium text-[var(--pc-text)] transition-colors hover:bg-[var(--pc-surface-raised)]"
              >
                <Search size={16} className="shrink-0 text-[var(--pc-accent)]" />
                <span className="truncate">Search local document library</span>
              </button>
              <button
                type="button"
                onClick={onOpenFile}
                className="flex min-h-[44px] w-full items-center gap-2.5 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 text-left text-[13.5px] font-medium text-[var(--pc-text)] transition-colors hover:bg-[var(--pc-surface-raised)]"
              >
                <FolderOpen size={16} className="shrink-0 text-[var(--pc-accent)]" />
                <span className="truncate">Import a PDF from device</span>
              </button>
            </div>
          </section>
        </div>
      </div>
    </aside>
  );
}
