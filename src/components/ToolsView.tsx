import { useState } from 'react';
import {
  Accessibility,
  ArchiveRestore,
  Briefcase,
  Camera,
  Combine,
  Cpu,
  Crop,
  Eraser,
  FileArchive,
  FileBadge2,
  FileLock2,
  FileOutput,
  FilePenLine,
  FilePlus2,
  FileSearch,
  FolderSync,
  LayoutGrid,
  MessageSquareText,
  ShieldAlert,
  Signature,
  Sparkles,
  Volume2,
} from 'lucide-react';
import type { FileToolAction, ToolCategory } from '../types';
import type { ProToolId } from '../pro/proToolsTypes';
import { ToolHues, tileTint } from '../theme';

interface ToolsViewProps {
  dark: boolean;
  onToolForFile: (tool: FileToolAction) => void;
  onOpenCreate: () => void;
  onOpenScan: () => void;
  onOpenOcr: () => void;
  onOpenCombine: () => void;
  onOpenModelHub?: () => void;
  onOpenAssistant?: () => void;
  onOpenSync?: () => void;
  onOpenBackup?: () => void;
  onOpenProToolkit?: (initialTool?: ProToolId) => void;
}

const CATEGORIES: ToolCategory[] = ['All', 'Read', 'Create', 'Edit', 'Convert'];

const CATEGORY_ORDER: Partial<Record<ToolCategory, string[]>> = {
  Edit: ['Edit PDF', 'Crop pages', 'Organize pages', 'Combine files', 'Set password'],
  Convert: ['Export PDF', 'Compress PDF'],
};

export function ToolsView({
  dark,
  onToolForFile,
  onOpenCreate,
  onOpenScan,
  onOpenOcr,
  onOpenCombine,
  onOpenModelHub,
  onOpenAssistant,
  onOpenSync,
  onOpenBackup,
  onOpenProToolkit,
}: ToolsViewProps) {
  const [cat, setCat] = useState<ToolCategory>('All');

  const tools = [
    {
      name: 'Fill & Sign',
      about: 'Fill in forms and sign them',
      Icon: Signature,
      hue: ToolHues.sign,
      cats: [] as ToolCategory[],
      onClick: () => onToolForFile('fillSign'),
    },
    {
      name: 'Add comment',
      about: 'Comment, highlight and draw',
      Icon: MessageSquareText,
      hue: ToolHues.comment,
      cats: [] as ToolCategory[],
      onClick: () => onToolForFile('comment'),
    },
    {
      name: 'Read aloud',
      about: 'Listen to a PDF',
      Icon: Volume2,
      hue: ToolHues.read,
      cats: ['Read'] as ToolCategory[],
      onClick: () => onToolForFile('readAloud'),
    },
    {
      name: 'Create PDF',
      about: 'Turn images and text into PDFs',
      Icon: FilePlus2,
      hue: ToolHues.create,
      cats: ['Create'] as ToolCategory[],
      onClick: onOpenCreate,
    },
    {
      name: 'New scan',
      about: 'Scan paper with the camera',
      Icon: Camera,
      hue: ToolHues.scan,
      cats: ['Create'] as ToolCategory[],
      onClick: onOpenScan,
    },
    {
      name: 'Offline OCR',
      about: 'Extract text & create searchable PDFs',
      Icon: FileSearch,
      hue: ToolHues.ocr,
      cats: ['Create', 'Convert'] as ToolCategory[],
      onClick: onOpenOcr,
    },
    ...(onOpenAssistant
      ? [
          {
            name: 'Local AI Assistant',
            about: 'Ask, summarize, quiz & review locally',
            Icon: Sparkles,
            hue: ToolHues.sign,
            cats: [] as ToolCategory[],
            onClick: onOpenAssistant,
          },
        ]
      : []),
    ...(onOpenModelHub
      ? [
          {
            name: 'AI Model Hub',
            about: 'Import, verify & manage offline GGUF models',
            Icon: Cpu,
            hue: ToolHues.read,
            cats: [] as ToolCategory[],
            onClick: onOpenModelHub,
          },
        ]
      : []),
    ...(onOpenSync
      ? [
          {
            name: 'Document Sync',
            about: 'Configure your own folder or WebDAV sync',
            Icon: FolderSync,
            hue: ToolHues.create,
            cats: [] as ToolCategory[],
            onClick: onOpenSync,
          },
        ]
      : []),
    ...(onOpenBackup
      ? [
          {
            name: 'Backup & Recovery',
            about: 'Encrypted local backups & selective restore',
            Icon: ArchiveRestore,
            hue: ToolHues.protect,
            cats: [] as ToolCategory[],
            onClick: onOpenBackup,
          },
        ]
      : []),
    ...(onOpenProToolkit
      ? [
          {
            name: 'Professional Toolkit',
            about: '16 pro tools: split, rename, watermark, redact & audit',
            Icon: Briefcase,
            hue: ToolHues.edit,
            cats: ['Edit', 'Convert'] as ToolCategory[],
            onClick: () => onOpenProToolkit('split'),
          },
          {
            name: 'Verified Redaction',
            about: 'Irreversibly scrub content & verify removal',
            Icon: ShieldAlert,
            hue: ToolHues.protect,
            cats: ['Edit'] as ToolCategory[],
            onClick: () => onOpenProToolkit('redact'),
          },
          {
            name: 'Metadata Cleanup',
            about: 'Strip author, Info dict, XMP & hidden JS',
            Icon: Eraser,
            hue: ToolHues.crop,
            cats: ['Edit'] as ToolCategory[],
            onClick: () => onOpenProToolkit('metadata-clean'),
          },
          {
            name: 'Accessibility Check',
            about: 'Inspect tags, language, title & OCR needs',
            Icon: Accessibility,
            hue: ToolHues.read,
            cats: ['Read'] as ToolCategory[],
            onClick: () => onOpenProToolkit('accessibility'),
          },
          {
            name: 'PDF/A Check',
            about: 'Honest ISO 19005-2 audit & preparation',
            Icon: FileBadge2,
            hue: ToolHues.export,
            cats: ['Convert'] as ToolCategory[],
            onClick: () => onOpenProToolkit('pdfa'),
          },
        ]
      : []),
    {
      name: 'Combine files',
      about: 'Join several files into one PDF',
      Icon: Combine,
      hue: ToolHues.combine,
      cats: ['Create', 'Edit'] as ToolCategory[],
      onClick: onOpenCombine,
    },
    {
      name: 'Organize pages',
      about: 'Reorder, rotate, delete and insert pages',
      Icon: LayoutGrid,
      hue: ToolHues.organize,
      cats: ['Edit'] as ToolCategory[],
      onClick: () => onToolForFile('organize'),
    },
    {
      name: 'Crop pages',
      about: 'Trim margins or change page size',
      Icon: Crop,
      hue: ToolHues.crop,
      cats: ['Edit'] as ToolCategory[],
      onClick: () => onToolForFile('crop'),
    },
    {
      name: 'Edit PDF',
      about: 'Add text, markups and annotations',
      Icon: FilePenLine,
      hue: ToolHues.edit,
      cats: ['Edit'] as ToolCategory[],
      onClick: () => onToolForFile('edit'),
    },
    {
      name: 'Compress PDF',
      about: 'Make a PDF smaller',
      Icon: FileArchive,
      hue: ToolHues.compress,
      cats: ['Convert'] as ToolCategory[],
      onClick: () => onToolForFile('compress'),
    },
    {
      name: 'Export PDF',
      about: 'Save a PDF as images or text',
      Icon: FileOutput,
      hue: ToolHues.export,
      cats: ['Convert'] as ToolCategory[],
      onClick: () => onToolForFile('export'),
    },
    {
      name: 'Set password',
      about: 'Protect a PDF with a password',
      Icon: FileLock2,
      hue: ToolHues.protect,
      cats: ['Edit'] as ToolCategory[],
      onClick: () => onToolForFile('protect'),
    },
  ];

  const order = CATEGORY_ORDER[cat];
  const filtered = tools
    .filter((t) => cat === 'All' || t.cats.includes(cat))
    .sort((a, b) => {
      if (!order) return 0;
      const ai = order.indexOf(a.name);
      const bi = order.indexOf(b.name);
      return (ai === -1 ? 99 : ai) - (bi === -1 ? 99 : bi);
    });

  return (
    <div className="flex h-full w-full flex-col bg-[var(--pc-home)]">
      <header className="flex h-16 shrink-0 items-center justify-between border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 sm:px-6">
        <div className="flex items-baseline gap-2.5">
          <h1 className="text-[20px] font-semibold tracking-tight text-[var(--pc-label)]">
            Tools
          </h1>
          <span className="tabular-nums text-[13px] text-[var(--pc-text-secondary)]">
            {filtered.length}
          </span>
        </div>
      </header>

      <div className="mx-auto flex min-h-0 w-full max-w-5xl flex-1 flex-col">
        <div className="no-scrollbar flex shrink-0 gap-2 overflow-x-auto px-4 pt-4 pb-2 sm:px-6">
          {CATEGORIES.map((c) => {
            const active = c === cat;
            return (
              <button
                key={c}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => setCat(c)}
                className={`min-h-[40px] shrink-0 rounded-full px-4 text-[14px] font-medium transition-colors ${
                  active
                    ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                    : 'text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface-raised)] hover:text-[var(--pc-text)]'
                }`}
              >
                {c}
              </button>
            );
          })}
        </div>

        <div className="flex-1 overflow-y-auto px-4 pt-3 pb-24 sm:px-6 md:pb-10">
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
            {filtered.map(({ name, about, Icon, hue, onClick }) => (
              <button
                key={name}
                type="button"
                onClick={onClick}
                className="flex min-h-[128px] flex-col items-start rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4 text-left transition-colors hover:bg-[var(--pc-surface-raised)] active:opacity-80"
              >
                <div
                  className="flex h-12 w-12 items-center justify-center rounded-xl"
                  style={{ backgroundColor: tileTint(hue, dark) }}
                >
                  <Icon size={24} style={{ color: hue }} strokeWidth={1.9} />
                </div>
                <span className="mt-3.5 text-[15px] leading-snug font-semibold text-[var(--pc-label)]">
                  {name}
                </span>
                <span className="mt-1 text-[13.5px] leading-snug text-[var(--pc-text-secondary)]">
                  {about}
                </span>
              </button>
            ))}
          </div>
        </div>
      </div>
    </div>
  );
}
