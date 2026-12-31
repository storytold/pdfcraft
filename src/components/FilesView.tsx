import { useState } from 'react';
import { ArrowLeft, Check, EllipsisVertical, FileText, FolderOpen, Image as ImageIcon, Smartphone } from 'lucide-react';
import type { StoredDocMeta } from '../types';
import { FileListRow } from './FileRowItem';

interface FilesViewProps {
  docs: StoredDocMeta[];
  onBrowse: () => void;
  onPhotosToPdf: () => void;
  onOpenDoc: (doc: StoredDocMeta) => void;
  onDocMenu: (doc: StoredDocMeta) => void;
}

export function FilesView({
  docs,
  onBrowse,
  onPhotosToPdf,
  onOpenDoc,
  onDocMenu,
}: FilesViewProps) {
  const [showLocal, setShowLocal] = useState(false);
  const [sort, setSort] = useState<'date' | 'name'>('date');
  const [menuOpen, setMenuOpen] = useState(false);

  if (showLocal) {
    const sorted = [...docs].sort((a, b) =>
      sort === 'name'
        ? a.name.toLowerCase().localeCompare(b.name.toLowerCase())
        : b.updatedAt - a.updatedAt
    );

    return (
      <div className="flex h-full w-full flex-col bg-[var(--pc-home)]">
        <header className="flex h-14 shrink-0 items-center px-1">
          <button
            type="button"
            onClick={() => setShowLocal(false)}
            className="flex h-12 w-12 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
            aria-label="Back"
          >
            <ArrowLeft size={22} />
          </button>
          <h1 className="flex-1 text-[18px] font-semibold text-[var(--pc-text)]">On this device</h1>
          <div className="relative">
            <button
              type="button"
              onClick={() => setMenuOpen((v) => !v)}
              className="flex h-11 w-11 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
              aria-label="More options"
            >
              <EllipsisVertical size={20} />
            </button>
            {menuOpen && (
              <>
                <div className="fixed inset-0 z-20" onClick={() => setMenuOpen(false)} />
                <div className="absolute right-1 z-30 mt-1 w-44 rounded-[10px] border border-[var(--pc-divider)] bg-[var(--pc-menu)] py-1 shadow-lg">
                  <button
                    type="button"
                    onClick={() => {
                      setSort('name');
                      setMenuOpen(false);
                    }}
                    className="flex w-full items-center justify-between px-4 py-2.5 text-[14px] text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                  >
                    <span>Sort by name</span>
                    {sort === 'name' && <Check size={16} className="text-[var(--pc-accent)]" />}
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setSort('date');
                      setMenuOpen(false);
                    }}
                    className="flex w-full items-center justify-between px-4 py-2.5 text-[14px] text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
                  >
                    <span>Sort by date</span>
                    {sort === 'date' && <Check size={16} className="text-[var(--pc-accent)]" />}
                  </button>
                </div>
              </>
            )}
          </div>
        </header>

        <div className="flex-1 overflow-y-auto">
          <div className="mx-auto w-full max-w-4xl">
            {sorted.length === 0 ? (
              <div className="flex flex-col items-center px-8 py-14 text-center">
                <div className="flex h-[72px] w-[72px] items-center justify-center rounded-full bg-[var(--pc-surface-raised)] text-[var(--pc-text-secondary)]">
                  <FileText size={34} />
                </div>
                <h2 className="mt-4 text-[17px] font-semibold text-[var(--pc-text)]">
                  No PDFs saved here yet
                </h2>
                <p className="mt-1.5 max-w-sm text-[14px] text-[var(--pc-text-secondary)]">
                  Open PDFs from your computer to view, edit, and keep them handy.
                </p>
                <button
                  type="button"
                  onClick={onBrowse}
                  className="mt-5 rounded-full bg-[var(--pc-button)] px-5 py-2 text-[14px] font-semibold text-white"
                >
                  Open file
                </button>
              </div>
            ) : (
              <div>
                <div className="px-4 pt-4 pb-1 text-[12px] font-semibold tracking-wide text-[var(--pc-text-secondary)] uppercase">
                  LOCAL STORAGE
                </div>
                {sorted.map((d) => (
                  <FileListRow
                    key={d.id}
                    doc={d}
                    selecting={false}
                    selected={false}
                    onOpen={() => onOpenDoc(d)}
                    onToggleSelect={() => {}}
                    onMenu={() => onDocMenu(d)}
                  />
                ))}
              </div>
            )}
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="flex h-full w-full flex-col bg-[var(--pc-home)]">
      <div className="mx-auto w-full max-w-4xl">
        <div className="flex h-[120px] items-end px-4 pb-8">
          <h1 className="text-[26px] font-bold text-[var(--pc-label)]">Files</h1>
        </div>
        {[
          { label: 'On this device', Icon: Smartphone, onClick: () => setShowLocal(true) },
          { label: 'Photos', Icon: ImageIcon, onClick: onPhotosToPdf },
          { label: 'Look in other folders', Icon: FolderOpen, onClick: onBrowse },
        ].map(({ label, Icon, onClick }) => (
          <button
            key={label}
            type="button"
            onClick={onClick}
            className="flex min-h-[62px] w-full items-center gap-4 px-4 text-[17px] text-[var(--pc-text)] transition-colors hover:bg-[var(--pc-surface-raised)]"
          >
            <Icon size={22} className="text-[var(--pc-icon)]" />
            <span>{label}</span>
          </button>
        ))}
      </div>
    </div>
  );
}
