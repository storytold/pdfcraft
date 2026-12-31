import { useEffect, useState } from 'react';
import {
  ArrowLeft,
  ArrowRight,
  Plus,
  RotateCcw,
  RotateCw,
  Trash2,
} from 'lucide-react';
import type { StoredDocMeta } from '../types';
import {
  type PagePlanItem,
  applyOrganizePlan,
  cropPdfPages,
  renderPageThumbnail,
} from '../lib/pdfEngine';
import { loadDocBytes } from '../lib/storage';
import { ModalShell } from './ToolModals';

interface OrganizeModalProps {
  doc: StoredDocMeta;
  onClose: () => void;
  onSaveBytes: (bytes: Uint8Array) => Promise<void>;
}

export function OrganizePagesModal({ doc, onClose, onSaveBytes }: OrganizeModalProps) {
  const [plan, setPlan] = useState<PagePlanItem[]>([]);
  const [thumbs, setThumbs] = useState<Record<number, string>>({});
  const [busy, setBusy] = useState(false);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    let active = true;
    (async () => {
      const bytes = await loadDocBytes(doc.id);
      if (!bytes || !active) return;
      const count = doc.pageCount || 1;
      setPlan(Array.from({ length: count }, (_, i) => ({ kind: 'source', sourceIndex: i, rotateDelta: 0 })));
      setLoading(false);
      for (let i = 0; i < count; i++) {
        if (!active) break;
        try {
          const { dataUrl } = await renderPageThumbnail(bytes, i, 150);
          if (active) setThumbs((prev) => ({ ...prev, [i]: dataUrl }));
        } catch {
          // Ignore individual thumbnail failure
        }
      }
    })();
    return () => {
      active = false;
    };
  }, [doc.id, doc.pageCount]);

  const move = (idx: number, dir: -1 | 1) => {
    const next = idx + dir;
    if (next < 0 || next >= plan.length) return;
    setPlan((prev) => {
      const arr = [...prev];
      [arr[idx], arr[next]] = [arr[next], arr[idx]];
      return arr;
    });
  };

  const rotate = (idx: number, delta: number) => {
    setPlan((prev) =>
      prev.map((item, i) =>
        i === idx && item.kind === 'source'
          ? { ...item, rotateDelta: (item.rotateDelta + delta + 360) % 360 }
          : item
      )
    );
  };

  const remove = (idx: number) => {
    if (plan.length <= 1) return;
    setPlan((prev) => prev.filter((_, i) => i !== idx));
  };

  const insertBlank = () => {
    setPlan((prev) => [...prev, { kind: 'blank' }]);
  };

  const apply = async () => {
    setBusy(true);
    try {
      const src = await loadDocBytes(doc.id);
      if (!src) return;
      const updated = await applyOrganizePlan(src, plan);
      await onSaveBytes(updated);
      onClose();
    } finally {
      setBusy(false);
    }
  };

  return (
    <ModalShell title="Organize pages" onClose={onClose} maxWidth="max-w-3xl">
      {loading ? (
        <div className="py-12 text-center text-[14px] text-[var(--pc-text-secondary)]">
          Loading pages…
        </div>
      ) : (
        <>
          <div className="mb-4 flex items-center justify-between">
            <span className="text-[13px] font-medium text-[var(--pc-text-secondary)]">
              {plan.length} {plan.length === 1 ? 'page' : 'pages'}
            </span>
            <button
              type="button"
              onClick={insertBlank}
              className="flex items-center gap-1.5 rounded-full border border-[var(--pc-divider)] px-3 py-1.5 text-[13px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
            >
              <Plus size={15} />
              Insert blank page
            </button>
          </div>

          <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 md:grid-cols-4">
            {plan.map((item, idx) => (
              <div
                key={`${item.kind === 'source' ? item.sourceIndex : 'blank'}-${idx}`}
                className="flex flex-col rounded-[10px] border border-[var(--pc-divider)] bg-[var(--pc-page-card)] p-2"
              >
                <div className="flex aspect-[3/4] items-center justify-center overflow-hidden rounded-[6px] bg-white">
                  {item.kind === 'blank' ? (
                    <span className="text-[12px] text-neutral-400">Blank page</span>
                  ) : thumbs[item.sourceIndex] ? (
                    <img
                      src={thumbs[item.sourceIndex]}
                      alt={`Page ${idx + 1}`}
                      className="max-h-full max-w-full object-contain transition-transform"
                      style={{ transform: `rotate(${item.rotateDelta}deg)` }}
                    />
                  ) : (
                    <span className="text-[12px] text-neutral-400">{item.sourceIndex + 1}</span>
                  )}
                </div>
                <div className="mt-2 flex items-center justify-between px-0.5">
                  <span className="text-[12px] font-semibold text-[var(--pc-text)]">{idx + 1}</span>
                  <div className="flex items-center gap-0.5">
                    <button
                      type="button"
                      disabled={idx === 0}
                      onClick={() => move(idx, -1)}
                      className="rounded p-1 text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)] disabled:opacity-30"
                      aria-label="Move earlier"
                    >
                      <ArrowLeft size={14} />
                    </button>
                    <button
                      type="button"
                      disabled={idx === plan.length - 1}
                      onClick={() => move(idx, 1)}
                      className="rounded p-1 text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)] disabled:opacity-30"
                      aria-label="Move later"
                    >
                      <ArrowRight size={14} />
                    </button>
                    {item.kind === 'source' && (
                      <>
                        <button
                          type="button"
                          onClick={() => rotate(idx, -90)}
                          className="rounded p-1 text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
                          aria-label="Rotate left"
                        >
                          <RotateCcw size={14} />
                        </button>
                        <button
                          type="button"
                          onClick={() => rotate(idx, 90)}
                          className="rounded p-1 text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
                          aria-label="Rotate right"
                        >
                          <RotateCw size={14} />
                        </button>
                      </>
                    )}
                    <button
                      type="button"
                      disabled={plan.length <= 1}
                      onClick={() => remove(idx)}
                      className="rounded p-1 text-[var(--pc-red)] hover:bg-[var(--pc-pressed)] disabled:opacity-30"
                      aria-label="Delete page"
                    >
                      <Trash2 size={14} />
                    </button>
                  </div>
                </div>
              </div>
            ))}
          </div>

          <div className="mt-5 flex justify-end gap-2">
            <button type="button" onClick={onClose} className="rounded-full px-4 py-2 text-[14px] font-medium text-[var(--pc-text)]">
              Cancel
            </button>
            <button
              type="button"
              disabled={busy}
              onClick={apply}
              className="rounded-full bg-[var(--pc-button)] px-5 py-2 text-[14px] font-semibold text-white disabled:opacity-50"
            >
              {busy ? 'Applying…' : 'Apply changes'}
            </button>
          </div>
        </>
      )}
    </ModalShell>
  );
}

interface CropModalProps {
  doc: StoredDocMeta;
  currentPage: number;
  onClose: () => void;
  onSaveBytes: (bytes: Uint8Array) => Promise<void>;
}

export function CropPagesModal({ doc, currentPage, onClose, onSaveBytes }: CropModalProps) {
  const [preview, setPreview] = useState<string | null>(null);
  const [margins, setMargins] = useState({ top: 5, right: 5, bottom: 5, left: 5 });
  const [scope, setScope] = useState<'all' | 'current'>('all');
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let active = true;
    (async () => {
      const bytes = await loadDocBytes(doc.id);
      if (!bytes || !active) return;
      const { dataUrl } = await renderPageThumbnail(bytes, currentPage, 360);
      if (active) setPreview(dataUrl);
    })();
    return () => {
      active = false;
    };
  }, [doc.id, currentPage]);

  const apply = async () => {
    setBusy(true);
    try {
      const src = await loadDocBytes(doc.id);
      if (!src) return;
      const out = await cropPdfPages(src, margins, scope === 'all' ? null : currentPage);
      await onSaveBytes(out);
      onClose();
    } finally {
      setBusy(false);
    }
  };

  return (
    <ModalShell title="Crop pages" onClose={onClose} maxWidth="max-w-lg">
      <div className="mb-4 flex justify-center rounded-[10px] bg-[var(--pc-desk)] p-4">
        <div className="relative inline-block overflow-hidden bg-white shadow">
          {preview ? (
            <img src={preview} alt="Page preview" className="max-h-60 w-auto" />
          ) : (
            <div className="h-52 w-40 animate-pulse bg-neutral-200" />
          )}
          <div
            className="pointer-events-none absolute border-2 border-dashed border-[#0265dc] bg-[#0265dc]/10"
            style={{
              top: `${margins.top}%`,
              right: `${margins.right}%`,
              bottom: `${margins.bottom}%`,
              left: `${margins.left}%`,
            }}
          />
        </div>
      </div>

      <div className="grid grid-cols-2 gap-3">
        {(['top', 'bottom', 'left', 'right'] as const).map((side) => (
          <label key={side} className="block">
            <div className="flex justify-between text-[12px] font-medium text-[var(--pc-text-secondary)]">
              <span className="capitalize">{side}</span>
              <span>{margins[side]}%</span>
            </div>
            <input
              type="range"
              min={0}
              max={35}
              value={margins[side]}
              onChange={(e) => setMargins((m) => ({ ...m, [side]: Number(e.target.value) }))}
              className="mt-1 w-full accent-[#0265dc]"
            />
          </label>
        ))}
      </div>

      <div className="mt-4 flex gap-4 text-[14px]">
        <label className="flex cursor-pointer items-center gap-2 text-[var(--pc-text)]">
          <input
            type="radio"
            checked={scope === 'all'}
            onChange={() => setScope('all')}
            className="accent-[#0265dc]"
          />
          All pages
        </label>
        <label className="flex cursor-pointer items-center gap-2 text-[var(--pc-text)]">
          <input
            type="radio"
            checked={scope === 'current'}
            onChange={() => setScope('current')}
            className="accent-[#0265dc]"
          />
          Page {currentPage + 1} only
        </label>
      </div>

      <div className="mt-5 flex justify-end gap-2">
        <button type="button" onClick={onClose} className="rounded-full px-4 py-2 text-[14px] font-medium text-[var(--pc-text)]">
          Cancel
        </button>
        <button
          type="button"
          disabled={busy}
          onClick={apply}
          className="rounded-full bg-[var(--pc-button)] px-5 py-2 text-[14px] font-semibold text-white disabled:opacity-50"
        >
          {busy ? 'Cropping…' : 'Apply crop'}
        </button>
      </div>
    </ModalShell>
  );
}
