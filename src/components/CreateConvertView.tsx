import { useMemo } from 'react';
import {
  Camera,
  Combine,
  FileOutput,
  FilePlus2,
  FileSearch,
  FileSpreadsheet,
  FolderOpen,
  ImagePlus,
  Presentation,
} from 'lucide-react';
import { getAllFormatCapabilities } from '../document/capabilities';
import { PC018_FORMAT_EVALUATIONS } from '../formats/formatEvaluation';
import type { StoredDocMeta } from '../types';
import { ToolHues, tileTint } from '../theme';

interface CreateConvertViewProps {
  dark: boolean;
  docs: StoredDocMeta[];
  onOpenCreate: () => void;
  onOpenCreateDocx: () => void;
  onOpenCreateXlsx: () => void;
  onOpenCreatePptx: () => void;
  onPhotosToPdf: () => void;
  onOpenScan: () => void;
  onOpenOcr: () => void;
  onOpenCombine: () => void;
  onBrowse: () => void;
  onExportDoc: (doc: StoredDocMeta) => void;
  onOpenUniversalConverter: (initialDoc?: StoredDocMeta | null) => void;
}

function formatSupportLabel(level: string): string {
  if (level === 'full') return 'Full';
  if (level === 'partial') return 'Partial';
  if (level === 'limited') return 'Container only';
  return 'Not yet';
}

export function CreateConvertView({
  dark,
  docs,
  onOpenCreate,
  onOpenCreateDocx,
  onOpenCreateXlsx,
  onOpenCreatePptx,
  onPhotosToPdf,
  onOpenScan,
  onOpenOcr,
  onOpenCombine,
  onBrowse,
  onExportDoc,
  onOpenUniversalConverter,
}: CreateConvertViewProps) {
  const capabilities = useMemo(() => getAllFormatCapabilities(), []);
  const deferredFormats = useMemo(
    () => PC018_FORMAT_EVALUATIONS.filter((f) => f.gateStatus === 'deferred'),
    []
  );

  const creationCards = [
    {
      title: 'Universal offline converter',
      description: 'Batch-convert 19 formats including PDF, Office, RTF, ODT, ODS, ODP, EPUB, XML, JSON, TSV, HTML, Markdown, CSV, TXT, and images with validation and fidelity reports.',
      Icon: FileOutput,
      hue: ToolHues.export,
      action: () => onOpenUniversalConverter(null),
      cta: 'Open converter',
    },
    {
      title: 'Word document (.docx)',
      description: 'Create and edit styled DOCX documents with tables, images, headers, and PDF export offline.',
      Icon: FilePlus2,
      hue: ToolHues.edit,
      action: onOpenCreateDocx,
      cta: 'New DOCX',
    },
    {
      title: 'Spreadsheet (.xlsx)',
      description: 'Create multi-sheet XLSX workbooks with formulas, formatting, charts, CSV, and PDF export offline.',
      Icon: FileSpreadsheet,
      hue: ToolHues.create,
      action: onOpenCreateXlsx,
      cta: 'New XLSX',
    },
    {
      title: 'Presentation (.pptx)',
      description: 'Create PPTX slide decks with layouts, shapes, images, tables, speaker notes, and PDF export offline.',
      Icon: Presentation,
      hue: ToolHues.text,
      action: onOpenCreatePptx,
      cta: 'New PPTX',
    },
    {
      title: 'Blank or text PDF',
      description: 'Write notes, choose page size, and generate a clean PDF locally.',
      Icon: FilePlus2,
      hue: ToolHues.create,
      action: onOpenCreate,
      cta: 'Create PDF',
    },
    {
      title: 'Photos to PDF',
      description: 'Convert JPEG, PNG, or WebP images into a multi-page PDF document.',
      Icon: ImagePlus,
      hue: ToolHues.crop,
      action: onPhotosToPdf,
      cta: 'Select images',
    },
    {
      title: 'Document scanner',
      description: 'Scan receipts, notes, books, and pages with edge detection, perspective crop, and offline B&W cleanup.',
      Icon: Camera,
      hue: ToolHues.scan,
      action: onOpenScan,
      cta: 'Open scanner',
    },
    {
      title: 'Offline OCR',
      description: 'Recognize text locally (English built-in; Hindi & Gujarati via explicit local packs) and build searchable PDFs.',
      Icon: FileSearch,
      hue: ToolHues.ocr,
      action: onOpenOcr,
      cta: 'Open OCR',
    },
    {
      title: 'Combine PDFs',
      description: 'Merge two or more PDFs into one ordered file directly offline.',
      Icon: Combine,
      hue: ToolHues.combine,
      action: onOpenCombine,
      cta: 'Combine files',
    },
    {
      title: 'Import existing PDF',
      description: 'Open a PDF from local storage to view, annotate, sign, or export.',
      Icon: FolderOpen,
      hue: ToolHues.read,
      action: onBrowse,
      cta: 'Browse device',
    },
    {
      title: 'Export PDF',
      description:
        docs.length > 0
          ? `Export “${docs[0].name}” to images or text.`
          : 'Import a PDF first to export pages as PNG, JPEG, or text.',
      Icon: FileOutput,
      hue: ToolHues.export,
      action: () => (docs.length > 0 ? onExportDoc(docs[0]) : onBrowse()),
      cta: docs.length > 0 ? 'Export latest' : 'Import PDF',
    },
  ];

  return (
    <div className="flex h-full w-full flex-col bg-[var(--pc-home)]">
      <header className="flex h-16 shrink-0 items-center justify-between border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 sm:px-6">
        <h1 className="text-[20px] font-semibold tracking-tight text-[var(--pc-label)]">
          Create &amp; Convert
        </h1>
      </header>

      <div className="flex-1 overflow-y-auto pb-24 md:pb-10">
        <div className="mx-auto w-full max-w-5xl space-y-8 px-4 py-6 sm:px-6 lg:py-8">
          <section className="space-y-3">
            <h2 className="text-[16px] font-semibold text-[var(--pc-label)]">Create a document</h2>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
              {creationCards.map(({ title, description, Icon, hue, action, cta }) => (
                <div
                  key={title}
                  className="flex flex-col rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-5"
                >
                  <span
                    className="flex h-11 w-11 items-center justify-center rounded-xl"
                    style={{ backgroundColor: tileTint(hue, dark) }}
                  >
                    <Icon size={22} style={{ color: hue }} strokeWidth={1.9} />
                  </span>
                  <h3 className="mt-4 text-[15.5px] font-semibold text-[var(--pc-label)]">
                    {title}
                  </h3>
                  <p className="mt-1 flex-1 text-[13.5px] leading-relaxed text-[var(--pc-text-secondary)]">
                    {description}
                  </p>
                  <button
                    type="button"
                    onClick={action}
                    className="mt-4 flex min-h-[42px] w-full items-center justify-center rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[13.5px] font-semibold text-[var(--pc-text)] transition-colors hover:bg-[var(--pc-pressed)]"
                  >
                    {cta}
                  </button>
                </div>
              ))}
            </div>
          </section>

          {/* Honest Format Conversion Matrix powered directly by PC-003 capabilities.ts */}
          <section className="space-y-3">
            <div>
              <h2 className="text-[16px] font-semibold text-[var(--pc-label)]">
                Format capabilities
              </h2>
              <p className="mt-1 text-[13.5px] text-[var(--pc-text-secondary)]">
                Actual engine support reported by the unified document adapter layer. Native DOCX,
                XLSX, and PPTX editing with PDF export run offline on your device.
              </p>
            </div>

            <div className="overflow-x-auto rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)]">
              <table className="w-full min-w-[600px] border-collapse text-left text-[13.5px]">
                <thead>
                  <tr className="border-b border-[var(--pc-divider)] text-[12px] font-semibold text-[var(--pc-text-secondary)]">
                    <th className="px-4 py-3">Format</th>
                    <th className="px-4 py-3">Preview</th>
                    <th className="px-4 py-3">Edit</th>
                    <th className="px-4 py-3">To PDF</th>
                    <th className="px-4 py-3">Search</th>
                    <th className="px-4 py-3">Action</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--pc-divider)]">
                  {capabilities.map((cap) => {
                    const isImage = cap.format === 'jpg' || cap.format === 'png' || cap.format === 'webp';
                    const isText = cap.format === 'txt' || cap.format === 'markdown';
                    const isPdf = cap.format === 'pdf';
                    return (
                      <tr key={cap.format} className="hover:bg-[var(--pc-surface-raised)]/60">
                        <td className="px-4 py-3 font-semibold uppercase text-[var(--pc-label)]">
                          {cap.format}
                        </td>
                        <td className="px-4 py-3 text-[var(--pc-text-secondary)]">
                          {formatSupportLabel(cap.preview)}
                        </td>
                        <td className="px-4 py-3 text-[var(--pc-text-secondary)]">
                          {formatSupportLabel(cap.nativeEditing)}
                        </td>
                        <td className="px-4 py-3 text-[var(--pc-text)]">
                          {isPdf ? 'Source' : formatSupportLabel(cap.pdfConversion)}
                        </td>
                        <td className="px-4 py-3 text-[var(--pc-text-secondary)]">
                          {formatSupportLabel(cap.search)}
                        </td>
                        <td className="px-4 py-3">
                          {isImage ? (
                            <button
                              type="button"
                              onClick={onPhotosToPdf}
                              className="text-[13px] font-semibold text-[var(--pc-accent)] hover:underline"
                            >
                              Convert image
                            </button>
                          ) : isText ? (
                            <button
                              type="button"
                              onClick={onOpenCreate}
                              className="text-[13px] font-semibold text-[var(--pc-accent)] hover:underline"
                            >
                              Create from text
                            </button>
                          ) : isPdf ? (
                            <button
                              type="button"
                              onClick={onBrowse}
                              className="text-[13px] font-semibold text-[var(--pc-accent)] hover:underline"
                            >
                              Open PDF
                            </button>
                          ) : cap.format === 'docx' ? (
                            <button
                              type="button"
                              onClick={onOpenCreateDocx}
                              className="text-[13px] font-semibold text-[var(--pc-accent)] hover:underline"
                            >
                              New DOCX
                            </button>
                          ) : cap.format === 'xlsx' ? (
                            <button
                              type="button"
                              onClick={onOpenCreateXlsx}
                              className="text-[13px] font-semibold text-[var(--pc-accent)] hover:underline"
                            >
                              New XLSX
                            </button>
                          ) : cap.format === 'pptx' ? (
                            <button
                              type="button"
                              onClick={onOpenCreatePptx}
                              className="text-[13px] font-semibold text-[var(--pc-accent)] hover:underline"
                            >
                              New PPTX
                            </button>
                          ) : (
                            <button
                              type="button"
                              onClick={() => onOpenUniversalConverter(null)}
                              className="text-[13px] font-semibold text-[var(--pc-accent)] hover:underline"
                            >
                              Convert
                            </button>
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </section>

          <section className="space-y-3">
            <div>
              <h2 className="text-[16px] font-semibold text-[var(--pc-label)]">
                Deferred by quality gate
              </h2>
              <p className="mt-1 text-[13.5px] text-[var(--pc-text-secondary)]">
                Evaluated in PC-018 and intentionally kept out of production until an audited,
                lightweight, license-compatible offline engine is approved.
              </p>
            </div>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              {deferredFormats.map((entry) => (
                <div
                  key={entry.id}
                  className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4"
                >
                  <div className="flex items-center justify-between gap-2">
                    <h3 className="text-[14.5px] font-semibold text-[var(--pc-label)]">
                      {entry.label}
                    </h3>
                    <span className="shrink-0 rounded bg-amber-500/12 px-2 py-0.5 text-[11px] font-semibold text-amber-700 dark:text-amber-300">
                      Deferred
                    </span>
                  </div>
                  <p className="mt-1.5 text-[12.5px] leading-relaxed text-[var(--pc-text-secondary)]">
                    {entry.rationale}
                  </p>
                  <p className="mt-1.5 text-[11.5px] text-[var(--pc-text-tertiary)]">
                    Bundle impact: {entry.estimatedBinaryDelta}
                  </p>
                </div>
              ))}
            </div>
          </section>
        </div>
      </div>
    </div>
  );
}
