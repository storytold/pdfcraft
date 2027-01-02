import { useEffect, useMemo, useState } from 'react';
import {
  AlertTriangle,
  ArrowLeft,
  CheckCircle2,
  Download,
  FileOutput,
  FileText,
  Search,
  Table2,
  X,
} from 'lucide-react';
import { getCapabilitiesForFormat } from '../document/capabilities';
import { FORMAT_MIME_TYPES, replaceExtension } from '../document/runtime';
import type { DocumentFormat } from '../document/types';
import { downloadBytes } from '../lib/pdfEngine';
import { loadDocBytes } from '../lib/storage';
import { formatBytes } from '../theme';
import type { StoredDocMeta } from '../types';
import {
  exportEpubToPdf,
  extractEpubPlainText,
  parseEpubBytes,
  type EpubDocument,
} from '../formats/epubCodec';
import {
  exportOdpToPdf,
  exportOdsSheetToCsv,
  exportOdsToPdf,
  exportOdtToPdf,
  extractOdpPlainText,
  extractOdsPlainText,
  extractOdtPlainText,
  parseOdpBytes,
  parseOdsBytes,
  parseOdtBytes,
  type OdpPresentation,
  type OdsWorkbook,
  type OdtDocument,
} from '../formats/odfCodec';
import {
  exportRtfToPdf,
  extractRtfPlainText,
  parseRtfBytes,
  type RtfDocument,
} from '../formats/rtfCodec';
import {
  extractXmlPlainText,
  jsonArrayToCsv,
  parseTsvRows,
  renderMonospaceTextToPdf,
  tsvToCsv,
  validateJsonText,
  validateSafeXml,
} from '../formats/structuredTextCodec';

interface ExtendedDocumentWorkspaceProps {
  docMeta: StoredDocMeta;
  format: 'rtf' | 'odt' | 'ods' | 'odp' | 'epub' | 'xml' | 'json' | 'tsv' | 'txt' | 'csv' | 'markdown' | 'html';
  onClose: () => void;
  onSaveExportedPdf: (name: string, bytes: Uint8Array) => Promise<void>;
  onOpenConverter: (doc: StoredDocMeta) => void;
  onShowToast: (msg: string) => void;
}

const decoder = new TextDecoder('utf-8', { fatal: false });
const encoder = new TextEncoder();

export function ExtendedDocumentWorkspace({
  docMeta,
  format,
  onClose,
  onSaveExportedPdf,
  onOpenConverter,
  onShowToast,
}: ExtendedDocumentWorkspaceProps) {
  const [rawBytes, setRawBytes] = useState<Uint8Array | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [search, setSearch] = useState('');
  const [activeSheetIdx, setActiveSheetIdx] = useState(0);
  const [activeChapterIdx, setActiveChapterIdx] = useState(0);
  const [showWarnings, setShowWarnings] = useState(true);
  const [exporting, setExporting] = useState(false);

  const [rtfDoc, setRtfDoc] = useState<RtfDocument | null>(null);
  const [odtDoc, setOdtDoc] = useState<OdtDocument | null>(null);
  const [odsDoc, setOdsDoc] = useState<OdsWorkbook | null>(null);
  const [odpDoc, setOdpDoc] = useState<OdpPresentation | null>(null);
  const [epubDoc, setEpubDoc] = useState<EpubDocument | null>(null);
  const [rawText, setRawText] = useState('');
  const [warnings, setWarnings] = useState<string[]>([]);
  const [validationLabel, setValidationLabel] = useState<{ ok: boolean; text: string } | null>(null);

  const caps = useMemo(() => getCapabilitiesForFormat(format as DocumentFormat), [format]);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    setRtfDoc(null);
    setOdtDoc(null);
    setOdsDoc(null);
    setOdpDoc(null);
    setEpubDoc(null);
    setRawText('');
    setWarnings([]);
    setValidationLabel(null);
    setActiveSheetIdx(0);
    setActiveChapterIdx(0);

    (async () => {
      try {
        const bytes = await loadDocBytes(docMeta.id);
        if (cancelled) return;
        if (!bytes || bytes.byteLength === 0) {
          setError('Document bytes could not be read or file is empty.');
          setLoading(false);
          return;
        }
        setRawBytes(bytes);

        if (format === 'rtf') {
          const parsed = parseRtfBytes(bytes, docMeta.name);
          if (!cancelled) {
            setRtfDoc(parsed);
            setRawText(extractRtfPlainText(parsed));
            setWarnings([...parsed.warnings]);
            setValidationLabel({ ok: true, text: `${parsed.paragraphs.length} paragraph(s)` });
          }
        } else if (format === 'odt') {
          const parsed = await parseOdtBytes(bytes, docMeta.name);
          if (!cancelled) {
            setOdtDoc(parsed);
            setRawText(extractOdtPlainText(parsed));
            setWarnings([...parsed.warnings]);
            setValidationLabel({ ok: true, text: `${parsed.blocks.length} block(s)` });
          }
        } else if (format === 'ods') {
          const parsed = await parseOdsBytes(bytes, docMeta.name);
          if (!cancelled) {
            setOdsDoc(parsed);
            setRawText(extractOdsPlainText(parsed));
            setWarnings([...parsed.warnings]);
            setValidationLabel({ ok: true, text: `${parsed.sheets.length} sheet(s)` });
          }
        } else if (format === 'odp') {
          const parsed = await parseOdpBytes(bytes, docMeta.name);
          if (!cancelled) {
            setOdpDoc(parsed);
            setRawText(extractOdpPlainText(parsed));
            setWarnings([...parsed.warnings]);
            setValidationLabel({ ok: true, text: `${parsed.slides.length} slide(s)` });
          }
        } else if (format === 'epub') {
          const parsed = await parseEpubBytes(bytes, docMeta.name);
          if (!cancelled) {
            setEpubDoc(parsed);
            setRawText(extractEpubPlainText(parsed));
            setWarnings([...parsed.warnings]);
            setValidationLabel({ ok: true, text: `${parsed.chapters.length} chapter(s)` });
          }
        } else if (format === 'xml') {
          const txt = decoder.decode(bytes);
          const check = validateSafeXml(txt);
          if (check.securityBlocked) {
            throw new Error(check.error ?? 'Blocked unsafe XML.');
          }
          if (!cancelled) {
            setRawText(txt);
            setValidationLabel({
              ok: check.wellFormed,
              text: check.wellFormed ? `Well-formed <${check.rootTag}> (${check.elementCount} elems)` : check.error ?? 'Malformed XML',
            });
            if (!check.wellFormed && check.error) setWarnings([check.error]);
          }
        } else if (format === 'json') {
          const txt = decoder.decode(bytes);
          const check = validateJsonText(txt);
          if (!cancelled) {
            setRawText(check.valid ? JSON.stringify(JSON.parse(txt), null, 2) : txt);
            setValidationLabel({
              ok: check.valid,
              text: check.valid ? `Valid JSON ${check.kind} (${check.topLevelCount})` : check.error ?? 'Invalid JSON',
            });
            if (!check.valid && check.error) setWarnings([check.error]);
          }
        } else if (format === 'tsv') {
          const txt = decoder.decode(bytes);
          const rows = parseTsvRows(txt);
          if (!cancelled) {
            setRawText(txt);
            setValidationLabel({ ok: true, text: `${rows.length} row(s) × ${rows[0]?.length ?? 0} col(s)` });
          }
        } else if (format === 'csv') {
          const txt = decoder.decode(bytes);
          const rows = txt.split(/\r?\n/).filter((l) => l.length > 0);
          if (!cancelled) {
            setRawText(txt);
            setValidationLabel({ ok: true, text: `${rows.length} row(s)` });
          }
        } else if (format === 'txt' || format === 'markdown' || format === 'html') {
          const txt = decoder.decode(bytes);
          if (!cancelled) {
            setRawText(txt);
            const lines = txt.split(/\r?\n/).length;
            setValidationLabel({
              ok: true,
              text: format === 'html' ? `Safe inert source (${lines} lines, scripts disabled)` : `${lines} line(s)`,
            });
          }
        }
      } catch (err) {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : String(err));
        }
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [docMeta.id, docMeta.name, format]);

  const tsvRows = useMemo(() => (format === 'tsv' ? parseTsvRows(rawText) : []), [format, rawText]);
  const query = search.trim().toLowerCase();

  const matchCount = useMemo(() => {
    if (!query || !rawText) return 0;
    const hay = rawText.toLowerCase();
    let count = 0;
    let idx = 0;
    while (idx < hay.length && count < 999) {
      const f = hay.indexOf(query, idx);
      if (f === -1) break;
      count++;
      idx = f + Math.max(1, query.length);
    }
    return count;
  }, [query, rawText]);

  const handleExportPdf = async () => {
    if (!rawBytes) return;
    setExporting(true);
    try {
      let pdfBytes: Uint8Array;
      if (format === 'rtf' && rtfDoc) {
        pdfBytes = (await exportRtfToPdf(rtfDoc, { title: docMeta.name })).bytes;
      } else if (format === 'odt' && odtDoc) {
        pdfBytes = (await exportOdtToPdf(odtDoc, { title: docMeta.name })).bytes;
      } else if (format === 'ods' && odsDoc) {
        pdfBytes = (await exportOdsToPdf(odsDoc, { title: docMeta.name })).bytes;
      } else if (format === 'odp' && odpDoc) {
        pdfBytes = (await exportOdpToPdf(odpDoc, { title: docMeta.name })).bytes;
      } else if (format === 'epub' && epubDoc) {
        pdfBytes = (await exportEpubToPdf(epubDoc, { title: docMeta.name })).bytes;
      } else {
        pdfBytes = (await renderMonospaceTextToPdf({ title: docMeta.name, text: rawText })).bytes;
      }
      const pdfName = replaceExtension(docMeta.name, 'pdf');
      await onSaveExportedPdf(pdfName, pdfBytes);
      onShowToast(`Saved ${pdfName} to library`);
    } catch (err) {
      onShowToast(`Export failed: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      setExporting(false);
    }
  };

  const handleExportTxt = () => {
    try {
      const txt = format === 'xml' ? extractXmlPlainText(rawText) : rawText;
      const outName = replaceExtension(docMeta.name, 'txt');
      downloadBytes(encoder.encode(txt), outName, FORMAT_MIME_TYPES.txt);
      onShowToast(`Exported ${outName}`);
    } catch (err) {
      onShowToast(`TXT export failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const handleExportCsv = () => {
    try {
      let csv = '';
      if (format === 'ods' && odsDoc) {
        const s = odsDoc.sheets[activeSheetIdx] ?? odsDoc.sheets[0];
        csv = s ? exportOdsSheetToCsv(s) : '';
      } else if (format === 'json') {
        csv = jsonArrayToCsv(rawText);
      } else if (format === 'tsv') {
        csv = tsvToCsv(rawText);
      }
      const outName = replaceExtension(docMeta.name, 'csv');
      downloadBytes(encoder.encode(csv), outName, FORMAT_MIME_TYPES.csv);
      onShowToast(`Exported ${outName}`);
    } catch (err) {
      onShowToast(`CSV export failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  };

  const handleDownloadOriginal = () => {
    if (!rawBytes) return;
    downloadBytes(rawBytes, docMeta.name, FORMAT_MIME_TYPES[format]);
    onShowToast(`Downloaded ${docMeta.name}`);
  };

  const canExportCsv = format === 'ods' || format === 'json' || format === 'tsv';

  return (
    <div className="flex h-full w-full flex-col bg-[var(--pc-home)] text-[var(--pc-text)]">
      {/* Header Toolbar */}
      <header className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 sm:px-5">
        <div className="flex min-w-0 items-center gap-2.5">
          <button
            type="button"
            onClick={onClose}
            aria-label="Back to library"
            className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg border border-[var(--pc-divider)] text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)] hover:text-[var(--pc-label)]"
          >
            <ArrowLeft size={17} />
          </button>
          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <h1 className="truncate text-[14.5px] font-semibold text-[var(--pc-label)]">
                {docMeta.name}
              </h1>
              <span className="shrink-0 rounded bg-[var(--pc-surface-raised)] px-1.5 py-0.5 text-[10.5px] font-semibold uppercase text-[var(--pc-text-secondary)]">
                {format}
              </span>
            </div>
            <div className="flex flex-wrap items-center gap-2 text-[11.5px] text-[var(--pc-text-tertiary)]">
              <span>{formatBytes(docMeta.size)}</span>
              <span>•</span>
              <span>{caps.nativeEditing === 'none' ? 'Read-only preview' : 'Preview & export'}</span>
              {validationLabel && (
                <>
                  <span>•</span>
                  <span className={validationLabel.ok ? 'text-emerald-600 dark:text-emerald-400' : 'text-amber-600 dark:text-amber-400'}>
                    {validationLabel.ok ? '✓ ' : '⚠ '}
                    {validationLabel.text}
                  </span>
                </>
              )}
            </div>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <div className="relative flex items-center">
            <Search size={14} className="pointer-events-none absolute left-2.5 text-[var(--pc-text-tertiary)]" />
            <input
              type="search"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Search…"
              aria-label="Search document content"
              className="h-8 w-36 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] pl-8 pr-2 text-[12.5px] text-[var(--pc-text)] placeholder:text-[var(--pc-text-tertiary)] focus:border-[var(--pc-accent)] focus:outline-none sm:w-44"
            />
            {query && (
              <span className="ml-1.5 text-[11px] text-[var(--pc-text-secondary)]">
                {matchCount}
              </span>
            )}
          </div>

          <button
            type="button"
            onClick={handleExportPdf}
            disabled={loading || Boolean(error) || exporting}
            className="flex h-8 items-center gap-1.5 rounded-lg bg-[var(--pc-accent)] px-3 text-[12.5px] font-semibold text-white transition-opacity hover:opacity-90 disabled:opacity-50"
          >
            <FileOutput size={14} />
            <span>{exporting ? 'Exporting…' : 'Export PDF'}</span>
          </button>

          {canExportCsv && (
            <button
              type="button"
              onClick={handleExportCsv}
              disabled={loading || Boolean(error)}
              className="flex h-8 items-center gap-1 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-pressed)] disabled:opacity-50"
            >
              <Table2 size={13} />
              <span>CSV</span>
            </button>
          )}

          <button
            type="button"
            onClick={handleExportTxt}
            disabled={loading || Boolean(error)}
            className="flex h-8 items-center gap-1 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-pressed)] disabled:opacity-50"
          >
            <FileText size={13} />
            <span>TXT</span>
          </button>

          <button
            type="button"
            onClick={() => onOpenConverter(docMeta)}
            className="flex h-8 items-center gap-1 rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-pressed)]"
          >
            <span>Convert</span>
          </button>

          <button
            type="button"
            onClick={handleDownloadOriginal}
            disabled={!rawBytes}
            aria-label="Download original file"
            className="flex h-8 w-8 items-center justify-center rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)] disabled:opacity-50"
          >
            <Download size={14} />
          </button>
        </div>
      </header>

      {/* Compatibility Warnings Banner */}
      {warnings.length > 0 && showWarnings && (
        <div className="flex shrink-0 items-start justify-between gap-3 border-b border-amber-500/25 bg-amber-500/10 px-4 py-2 text-[12.5px] text-amber-800 dark:text-amber-200">
          <div className="flex items-start gap-2">
            <AlertTriangle size={15} className="mt-0.5 shrink-0" />
            <div className="space-y-0.5">
              {warnings.map((w, idx) => (
                <p key={idx}>{w}</p>
              ))}
            </div>
          </div>
          <button
            type="button"
            onClick={() => setShowWarnings(false)}
            aria-label="Dismiss warnings"
            className="rounded p-0.5 hover:bg-amber-500/20"
          >
            <X size={14} />
          </button>
        </div>
      )}

      {/* Body */}
      <div className="flex-1 overflow-y-auto p-4 sm:p-6">
        {loading ? (
          <div className="flex h-48 items-center justify-center text-[13.5px] text-[var(--pc-text-secondary)]">
            Reading {format.toUpperCase()} document offline…
          </div>
        ) : error ? (
          <div className="mx-auto max-w-xl rounded-2xl border border-rose-500/30 bg-rose-500/10 p-5 text-[13.5px] text-rose-700 dark:text-rose-200">
            <h2 className="font-semibold">Unable to open {docMeta.name}</h2>
            <p className="mt-1">{error}</p>
            <p className="mt-2 text-[12px] opacity-80">Your original file remains untouched in the library.</p>
          </div>
        ) : (
          <div className="mx-auto w-full max-w-4xl space-y-4">
            {/* RTF View */}
            {format === 'rtf' && rtfDoc && (
              <article className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-6 shadow-sm space-y-2.5">
                {rtfDoc.paragraphs.map((p, idx) => (
                  <p key={idx} className="min-h-[1em] whitespace-pre-wrap text-[14px] leading-relaxed">
                    {p.runs.map((r, ri) => (
                      <span
                        key={ri}
                        className={[
                          r.bold ? 'font-bold' : '',
                          r.italic ? 'italic' : '',
                          r.underline ? 'underline' : '',
                        ].join(' ')}
                      >
                        {r.text}
                      </span>
                    ))}
                  </p>
                ))}
              </article>
            )}

            {/* ODT View */}
            {format === 'odt' && odtDoc && (
              <article className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-6 shadow-sm space-y-3">
                {odtDoc.blocks.map((b, idx) => {
                  if (b.kind === 'heading') {
                    return (
                      <h2 key={idx} className="pt-2 text-[18px] font-semibold text-[var(--pc-label)]">
                        {b.text}
                      </h2>
                    );
                  }
                  if (b.kind === 'list-item') {
                    return (
                      <div key={idx} className="flex gap-2 pl-4 text-[14px]">
                        <span>•</span>
                        <span>{b.text}</span>
                      </div>
                    );
                  }
                  if (b.kind === 'table' && b.rows) {
                    return (
                      <div key={idx} className="overflow-x-auto rounded-lg border border-[var(--pc-divider)]">
                        <table className="w-full border-collapse text-[13px]">
                          <tbody>
                            {b.rows.map((row, ri) => (
                              <tr key={ri} className={ri === 0 ? 'bg-[var(--pc-surface-raised)] font-semibold' : 'border-t border-[var(--pc-divider)]'}>
                                {row.map((cell, ci) => (
                                  <td key={ci} className="px-3 py-1.5 border-r border-[var(--pc-divider)] last:border-r-0">
                                    {cell}
                                  </td>
                                ))}
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>
                    );
                  }
                  return (
                    <p key={idx} className="whitespace-pre-wrap text-[14px] leading-relaxed">
                      {b.text}
                    </p>
                  );
                })}
              </article>
            )}

            {/* ODS View */}
            {format === 'ods' && odsDoc && (
              <div className="space-y-3">
                <div className="flex flex-wrap gap-1.5">
                  {odsDoc.sheets.map((s, idx) => (
                    <button
                      key={s.name + idx}
                      type="button"
                      onClick={() => setActiveSheetIdx(idx)}
                      className={`rounded-lg px-3 py-1.5 text-[12.5px] font-medium transition-colors ${
                        idx === activeSheetIdx
                          ? 'bg-[var(--pc-accent)] text-white'
                          : 'border border-[var(--pc-divider)] bg-[var(--pc-surface)] text-[var(--pc-text)] hover:bg-[var(--pc-pressed)]'
                      }`}
                    >
                      {s.name}
                    </button>
                  ))}
                </div>
                <div className="overflow-x-auto rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)]">
                  <table className="w-full border-collapse text-[12.5px]">
                    <tbody>
                      {(odsDoc.sheets[activeSheetIdx]?.rows ?? []).slice(0, 500).map((row, ri) => (
                        <tr key={ri} className={ri === 0 ? 'bg-[var(--pc-surface-raised)] font-semibold' : 'border-t border-[var(--pc-divider)]'}>
                          <td className="w-10 border-r border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2 py-1 text-center text-[11px] text-[var(--pc-text-tertiary)]">
                            {ri + 1}
                          </td>
                          {row.map((cell, ci) => (
                            <td
                              key={ci}
                              title={cell.formula ? `Formula: ${cell.formula}` : undefined}
                              className="max-w-[240px] truncate border-r border-[var(--pc-divider)] px-2.5 py-1.5 last:border-r-0"
                            >
                              {cell.value || (cell.formula ? <span className="font-mono text-[11px] text-[var(--pc-accent)]">{cell.formula}</span> : '')}
                            </td>
                          ))}
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            )}

            {/* ODP View */}
            {format === 'odp' && odpDoc && (
              <div className="space-y-4">
                {odpDoc.slides.map((slide, idx) => (
                  <section
                    key={idx}
                    className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-5 shadow-sm"
                  >
                    <div className="mb-2 flex items-center justify-between text-[11.5px] font-semibold uppercase tracking-wide text-[var(--pc-text-tertiary)]">
                      <span>Slide {idx + 1}</span>
                      <span>{slide.name}</span>
                    </div>
                    <h2 className="text-[17px] font-semibold text-[var(--pc-label)]">{slide.title}</h2>
                    <div className="mt-2 space-y-1.5 text-[13.5px] leading-relaxed">
                      {slide.texts.slice(1).map((t, ti) => (
                        <p key={ti} className="whitespace-pre-wrap">{t}</p>
                      ))}
                    </div>
                    {slide.notes && (
                      <div className="mt-3 rounded-lg bg-[var(--pc-surface-raised)] px-3 py-2 text-[12px] text-[var(--pc-text-secondary)]">
                        <span className="font-semibold">Notes: </span>
                        {slide.notes}
                      </div>
                    )}
                  </section>
                ))}
              </div>
            )}

            {/* EPUB View */}
            {format === 'epub' && epubDoc && (
              <div className="grid grid-cols-1 gap-4 lg:grid-cols-[240px_1fr]">
                <nav className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3 space-y-1">
                  <div className="px-2 pb-2 border-b border-[var(--pc-divider)]">
                    <div className="font-semibold text-[13.5px] text-[var(--pc-label)]">{epubDoc.metadata.title}</div>
                    {epubDoc.metadata.creator && (
                      <div className="text-[12px] text-[var(--pc-text-secondary)]">{epubDoc.metadata.creator}</div>
                    )}
                  </div>
                  {epubDoc.chapters.map((ch, idx) => (
                    <button
                      key={ch.id + idx}
                      type="button"
                      onClick={() => setActiveChapterIdx(idx)}
                      className={`w-full truncate rounded-lg px-2.5 py-1.5 text-left text-[12.5px] ${
                        idx === activeChapterIdx
                          ? 'bg-[var(--pc-accent)]/12 font-semibold text-[var(--pc-accent)]'
                          : 'text-[var(--pc-text-secondary)] hover:bg-[var(--pc-pressed)]'
                      }`}
                    >
                      {ch.title}
                    </button>
                  ))}
                </nav>
                <article className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-6 shadow-sm">
                  <h2 className="text-[19px] font-semibold text-[var(--pc-label)]">
                    {epubDoc.chapters[activeChapterIdx]?.title}
                  </h2>
                  <div className="mt-4 whitespace-pre-wrap text-[14.5px] leading-relaxed">
                    {epubDoc.chapters[activeChapterIdx]?.text}
                  </div>
                </article>
              </div>
            )}

            {/* TSV View */}
            {format === 'tsv' && (
              <div className="overflow-x-auto rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)]">
                <table className="w-full border-collapse text-[12.5px]">
                  <tbody>
                    {tsvRows.slice(0, 500).map((row, ri) => (
                      <tr key={ri} className={ri === 0 ? 'bg-[var(--pc-surface-raised)] font-semibold' : 'border-t border-[var(--pc-divider)]'}>
                        {row.map((cell, ci) => (
                          <td key={ci} className="border-r border-[var(--pc-divider)] px-3 py-1.5 last:border-r-0">
                            {cell}
                          </td>
                        ))}
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}

            {/* XML / JSON / HTML / Markdown / CSV / TXT Inert Preview */}
            {(format === 'xml' || format === 'json' || format === 'html' || format === 'markdown' || format === 'csv' || format === 'txt') && (
              <pre className="overflow-x-auto whitespace-pre-wrap break-words rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-5 font-mono text-[12.5px] leading-relaxed text-[var(--pc-text)]">
                {rawText}
              </pre>
            )}

            {/* Honest Capability Footnote */}
            <footer className="flex items-start gap-2 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-4 py-3 text-[12px] text-[var(--pc-text-secondary)]">
              <CheckCircle2 size={14} className="mt-0.5 shrink-0 text-[var(--pc-accent)]" />
              <div className="space-y-0.5">
                {caps.limitations.map((lim, idx) => (
                  <p key={idx}>{lim}</p>
                ))}
              </div>
            </footer>
          </div>
        )}
      </div>
    </div>
  );
}
