import { Check, EllipsisVertical, FileText, Smartphone, Star } from 'lucide-react';
import type { StoredDocMeta } from '../types';
import { formatBytes, formatWhen } from '../theme';

interface FileThumbProps {
  thumbnail?: string;
  width: number;
  height: number;
}

export function FileThumb({ thumbnail, width, height }: FileThumbProps) {
  return (
    <div
      className="flex shrink-0 items-center justify-center overflow-hidden rounded-[4px] border border-[var(--pc-divider)]"
      style={{
        width,
        height,
        backgroundColor: thumbnail ? '#ffffff' : 'var(--pc-surface-raised)',
      }}
    >
      {thumbnail ? (
        <img src={thumbnail} alt="" className="h-full w-full object-cover" />
      ) : (
        <div className="flex flex-col items-center justify-center gap-0.5">
          <FileText size={Math.round(width * 0.48)} className="text-[var(--pc-red)]" />
          <span className="text-[8px] font-bold tracking-tight text-[var(--pc-red)]">PDF</span>
        </div>
      )}
    </div>
  );
}

interface FileRowItemProps {
  doc: StoredDocMeta;
  selecting: boolean;
  selected: boolean;
  onOpen: () => void;
  onToggleSelect: () => void;
  onMenu: () => void;
}

export function FileListRow({
  doc,
  selecting,
  selected,
  onOpen,
  onToggleSelect,
  onMenu,
}: FileRowItemProps) {
  const displayName = doc.name.replace(/\.pdf$/i, '');
  const meta = ['PDF', formatWhen(doc.openedAt || doc.updatedAt), formatBytes(doc.size)]
    .filter(Boolean)
    .join('  •  ');

  return (
    <div
      className="flex w-full cursor-pointer items-center py-3 pr-1 pl-3 transition-colors hover:bg-[var(--pc-surface-raised)]"
      style={selected ? { backgroundColor: 'color-mix(in srgb, var(--pc-tool-accent) 12%, transparent)' } : undefined}
      onClick={() => (selecting ? onToggleSelect() : onOpen())}
      onContextMenu={(e) => {
        e.preventDefault();
        onToggleSelect();
      }}
    >
      <div className="flex w-12 shrink-0 items-center justify-center">
        <FileThumb thumbnail={doc.thumbnailDataUrl} width={36} height={44} />
      </div>
      <div className="ml-3 min-w-0 flex-1">
        <div className="flex items-center gap-1.5">
          <span className="truncate text-[16px] leading-[22px] font-medium text-[var(--pc-text)]">
            {displayName}
          </span>
          {doc.starred && (
            <Star size={14} className="shrink-0 fill-[#F5B800] text-[#F5B800]" aria-label="Starred" />
          )}
        </div>
        <div className="mt-0.5 flex items-center gap-1.5 text-[13px] font-medium text-[var(--pc-text-tertiary)]">
          <Smartphone size={13} className="shrink-0" />
          <span className="truncate">{meta}</span>
        </div>
      </div>
      {selecting ? (
        <button
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            onToggleSelect();
          }}
          className="flex h-12 w-12 shrink-0 items-center justify-center"
          aria-label={selected ? 'Deselect file' : 'Select file'}
        >
          <span
            className="flex h-[22px] w-[22px] items-center justify-center rounded-full border-2"
            style={{
              borderColor: selected ? 'var(--pc-tool-accent)' : 'var(--pc-text-secondary)',
              backgroundColor: selected ? 'var(--pc-tool-accent)' : 'transparent',
            }}
          >
            {selected && <Check size={14} strokeWidth={3} className="text-white" />}
          </span>
        </button>
      ) : (
        <button
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            onMenu();
          }}
          className="flex h-11 w-11 shrink-0 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
          aria-label={`More options for ${doc.name}`}
        >
          <EllipsisVertical size={20} />
        </button>
      )}
    </div>
  );
}

export function FileGridCell({
  doc,
  selecting,
  selected,
  onOpen,
  onToggleSelect,
  onMenu,
}: FileRowItemProps) {
  const displayName = doc.name.replace(/\.pdf$/i, '');
  return (
    <div
      onClick={() => (selecting ? onToggleSelect() : onOpen())}
      onContextMenu={(e) => {
        e.preventDefault();
        onToggleSelect();
      }}
      className="flex cursor-pointer flex-col rounded-[10px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-2.5 transition-colors hover:bg-[var(--pc-surface-raised)]"
      style={selected ? { borderColor: 'var(--pc-tool-accent)', borderWidth: 2 } : undefined}
    >
      <div className="relative flex aspect-[4/4.6] w-full items-center justify-center overflow-hidden rounded-[6px] bg-[var(--pc-surface-raised)]">
        {doc.thumbnailDataUrl ? (
          <img src={doc.thumbnailDataUrl} alt="" className="h-full w-full object-cover" />
        ) : (
          <div className="flex flex-col items-center gap-1">
            <FileText size={32} className="text-[var(--pc-red)]" />
            <span className="text-[11px] font-bold text-[var(--pc-red)]">PDF</span>
          </div>
        )}
        {doc.starred && (
          <Star
            size={15}
            className="absolute top-2 left-2 fill-[#F5B800] text-[#F5B800] drop-shadow"
          />
        )}
        {selecting && (
          <span
            className="absolute top-2 right-2 flex h-5 w-5 items-center justify-center rounded-full border-2 bg-[var(--pc-surface)]"
            style={{
              borderColor: selected ? 'var(--pc-tool-accent)' : 'var(--pc-text-secondary)',
              backgroundColor: selected ? 'var(--pc-tool-accent)' : 'var(--pc-surface)',
            }}
          >
            {selected && <Check size={12} strokeWidth={3} className="text-white" />}
          </span>
        )}
      </div>
      <div className="mt-2 flex items-start justify-between gap-1">
        <div className="min-w-0 flex-1">
          <div className="truncate text-[14px] font-medium text-[var(--pc-text)]">{displayName}</div>
          <div className="text-[12px] text-[var(--pc-text-tertiary)]">
            {formatWhen(doc.openedAt || doc.updatedAt)}
            {doc.size > 0 ? ` • ${formatBytes(doc.size)}` : ''}
          </div>
        </div>
        {!selecting && (
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              onMenu();
            }}
            className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
            aria-label={`More options for ${doc.name}`}
          >
            <EllipsisVertical size={16} />
          </button>
        )}
      </div>
    </div>
  );
}
