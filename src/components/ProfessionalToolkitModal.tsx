/**
 * PC-026: Professional PdfCraft Toolkit Modal.
 *
 * Unified, responsive, 100% offline workspace exposing all 16 professional tools:
 * - Organize: Merge (handoff), Split, Batch rename (with undo), Watermarks, Page numbering
 * - Optimize: Compress (handoff), Batch convert (handoff), PDF to images, Images to PDF
 * - Security: Metadata cleanup, Password protection, Verified irreversible redaction, PDF/A check & prepare
 * - Review: Document comparison (handoff), Accessibility audit, Local backup & restore (handoff)
 *
 * All destructive operations require explicit confirmation and save a safe copy by default.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  Accessibility,
  AlertTriangle,
  ArchiveRestore,
  CheckCircle2,
  Combine,
  Eraser,
  FileArchive,
  FileBadge2,
  FileCheck2,
  FileLock2,
  FileOutput,
  FileSpreadsheet,
  GitCompareArrows,
  Hash,
  Images,
  RotateCcw,
  Scissors,
  ShieldAlert,
  Stamp,
  TextCursorInput,
  Upload,
  X,
} from 'lucide-react';
import type { StoredDocMeta } from '../types';
import { loadDocBytes } from '../lib/storage';
import { formatBytes } from '../theme';
import {
  createPdfFromImages,
  downloadBytes,
  downloadDataUrl,
  getPdfPageCount,
  renderPageToDataUrl,
} from '../lib/pdfEngine';
import { splitPdfByRangesCore } from '../lib/pdfEditCore';
import { encryptPdfWithPassword, evaluatePasswordStrength } from '../security/pdfCryptoCore';
import {
  applyProPageNumbersCore,
  applyProWatermarkCore,
  auditPdfAccessibilityCore,
  cleanPdfMetadataCore,
  inspectPdfAComplianceCore,
  inspectPdfMetadataCore,
  planBatchRename,
  preparePdfABestEffortCore,
  redactPdfContentCore,
} from '../pro/proToolsEngine';
import {
  PRO_TOOLS_CATALOG,
  type AccessibilityAuditReport,
  type MetadataCleanupResult,
  type MetadataInspectionReport,
  type PdfAComplianceReport,
  type PdfAPrepareResult,
  type ProPageNumberPosition,
  type ProToolGroup,
  type ProToolId,
  type RedactionMode,
  type RedactionResult,
  type RenameCaseMode,
} from '../pro/proToolsTypes';
import { base64ToBytes } from '../docx/opcZip';
import { decodeImageDataUrlPure } from '../lib/pdfEditCore';

interface ProfessionalToolkitModalProps {
  open: boolean;
  initialTool?: ProToolId;
  docs: StoredDocMeta[];
  onClose: () => void;
  onSaveNewPdf: (fileName: string, bytes: Uint8Array, note: string) => Promise<{ docId: string; name: string }>;
  onRenameDocuments: (renames: Array<{ docId: string; newName: string }>) => void;
  onOpenMerge: () => void;
  onOpenCompress: (docId?: string) => void;
  onOpenBatchConvert: () => void;
  onOpenCompare: () => void;
  onOpenBackup: () => void;
  onOpenOcr?: () => void;
  onToast?: (msg: string) => void;
}

const TOOL_GROUPS: ProToolGroup[] = ['Organize', 'Optimize', 'Security', 'Review'];

function toolIcon(id: ProToolId) {
  switch (id) {
    case 'merge': return Combine;
    case 'split': return Scissors;
    case 'batch-rename': return TextCursorInput;
    case 'watermark': return Stamp;
    case 'page-numbers': return Hash;
    case 'compress': return FileArchive;
    case 'batch-convert': return FileSpreadsheet;
    case 'pdf-to-images': return FileOutput;
    case 'images-to-pdf': return Images;
    case 'metadata-clean': return Eraser;
    case 'protect': return FileLock2;
    case 'redact': return ShieldAlert;
    case 'pdfa': return FileBadge2;
    case 'compare': return GitCompareArrows;
    case 'accessibility': return Accessibility;
    case 'backup': return ArchiveRestore;
  }
}

function dataUrlToUint8(dataUrl: string): { bytes: Uint8Array; isPng: boolean } {
  const comma = dataUrl.indexOf(',');
  const header = comma >= 0 ? dataUrl.slice(0, comma) : '';
  const b64 = comma >= 0 ? dataUrl.slice(comma + 1) : dataUrl;
  return {
    bytes: base64ToBytes(b64),
    isPng: /image\/png/i.test(header),
  };
}

function stemOf(name: string): string {
  return name.replace(/\.pdf$/i, '') || 'document';
}

export function ProfessionalToolkitModal({
  open,
  initialTool = 'split',
  docs,
  onClose,
  onSaveNewPdf,
  onRenameDocuments,
  onOpenMerge,
  onOpenCompress,
  onOpenBatchConvert,
  onOpenCompare,
  onOpenBackup,
  onOpenOcr,
  onToast,
}: ProfessionalToolkitModalProps) {
  const pdfDocs = useMemo(
    () => docs.filter((d) => !d.deletedAt && (d.format === 'pdf' || d.name.toLowerCase().endsWith('.pdf'))),
    [docs]
  );
  const allActiveDocs = useMemo(() => docs.filter((d) => !d.deletedAt), [docs]);

  const [activeTool, setActiveTool] = useState<ProToolId>(initialTool);
  const [selectedDocId, setSelectedDocId] = useState<string>('');
  const [busy, setBusy] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [successMsg, setSuccessMsg] = useState<string | null>(null);

  // Split state
  const [splitRange, setSplitRange] = useState('1-1');

  // Batch rename state
  const [renameSelectedIds, setRenameSelectedIds] = useState<string[]>([]);
  const [renamePattern, setRenamePattern] = useState('{name}_{nn}');
  const [renamePrefix, setRenamePrefix] = useState('');
  const [renameSuffix, setRenameSuffix] = useState('');
  const [renameFind, setRenameFind] = useState('');
  const [renameReplace, setRenameReplace] = useState('');
  const [renameCase, setRenameCase] = useState<RenameCaseMode>('keep');
  const [renameConfirm, setRenameConfirm] = useState(false);
  const [lastRenameUndo, setLastRenameUndo] = useState<Array<{ docId: string; previousName: string; appliedName: string }>>([]);

  // Watermark state
  const [wmText, setWmText] = useState('CONFIDENTIAL');
  const [wmSize, setWmSize] = useState(48);
  const [wmOpacity, setWmOpacity] = useState(0.22);
  const [wmAngle, setWmAngle] = useState(45);
  const [wmColor, setWmColor] = useState('#B91C1C');
  const [wmSkipFirst, setWmSkipFirst] = useState(false);
  const [wmRange, setWmRange] = useState('');

  // Page numbering state
  const [pnTemplate, setPnTemplate] = useState('Page {page} of {total}');
  const [pnPosition, setPnPosition] = useState<ProPageNumberPosition>('bottom-center');
  const [pnStart, setPnStart] = useState(1);
  const [pnSize, setPnSize] = useState(10);
  const [pnSkipFirst, setPnSkipFirst] = useState(false);

  // PDF to images state
  const [imgMime, setImgMime] = useState<'image/png' | 'image/jpeg'>('image/png');
  const [imgScale, setImgScale] = useState(2);
  const [renderedImages, setRenderedImages] = useState<Array<{ page: number; dataUrl: string }>>([]);

  // Images to PDF state
  const [pickedImages, setPickedImages] = useState<Array<{ id: string; name: string; dataUrl: string }>>([]);
  const [imgPdfName, setImgPdfName] = useState('Combined Images.pdf');
  const imgInputRef = useRef<HTMLInputElement | null>(null);

  // Metadata cleanup state
  const [metaBefore, setMetaBefore] = useState<MetadataInspectionReport | null>(null);
  const [metaResult, setMetaResult] = useState<MetadataCleanupResult | null>(null);
  const [stripInfo, setStripInfo] = useState(true);
  const [stripXmp, setStripXmp] = useState(true);
  const [stripPiece, setStripPiece] = useState(true);
  const [stripJs, setStripJs] = useState(true);
  const [stripEmbeds, setStripEmbeds] = useState(false);
  const [stripAnnots, setStripAnnots] = useState(false);
  const [metaConfirm, setMetaConfirm] = useState(false);

  // Password protect state
  const [protectPw, setProtectPw] = useState('');
  const [protectPwConfirm, setProtectPwConfirm] = useState('');
  const protectStrength = useMemo(() => evaluatePasswordStrength(protectPw), [protectPw]);

  // PDF/A state
  const [pdfAReport, setPdfAReport] = useState<PdfAComplianceReport | null>(null);
  const [pdfAPrepare, setPdfAPrepare] = useState<PdfAPrepareResult | null>(null);

  // Accessibility state
  const [a11yReport, setA11yReport] = useState<AccessibilityAuditReport | null>(null);

  // Verified irreversible redaction state
  const [redactMode, setRedactMode] = useState<RedactionMode>('content-scrub');
  const [redactTermsInput, setRedactTermsInput] = useState('');
  const [redactPatterns, setRedactPatterns] = useState<Array<'email' | 'ssn' | 'phone' | 'card'>>([]);
  const [redactCaseSensitive, setRedactCaseSensitive] = useState(false);
  const [redactToken, setRedactToken] = useState('[REDACTED]');
  const [redactConfirm, setRedactConfirm] = useState(false);
  const [redactResult, setRedactResult] = useState<RedactionResult | null>(null);

  useEffect(() => {
    if (!open) {
      setProtectPw('');
      setProtectPwConfirm('');
      setErrorMsg(null);
      setSuccessMsg(null);
      setRedactConfirm(false);
      setMetaConfirm(false);
      setRenameConfirm(false);
      return;
    }
    setActiveTool(initialTool);
    if (!selectedDocId && pdfDocs[0]) setSelectedDocId(pdfDocs[0].id);
    if (renameSelectedIds.length === 0 && allActiveDocs.length > 0) {
      setRenameSelectedIds(allActiveDocs.map((d) => d.id));
    }
  }, [open, initialTool, pdfDocs, allActiveDocs, selectedDocId, renameSelectedIds.length]);

  // Capture-phase Escape handler
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        onClose();
      }
    };
    document.addEventListener('keydown', onKey, true);
    return () => document.removeEventListener('keydown', onKey, true);
  }, [open, onClose]);

  const selectedDoc = useMemo(
    () => pdfDocs.find((d) => d.id === selectedDocId) ?? pdfDocs[0] ?? null,
    [pdfDocs, selectedDocId]
  );

  const resetMessages = useCallback(() => {
    setErrorMsg(null);
    setSuccessMsg(null);
  }, []);

  const loadSelectedBytes = useCallback(async (): Promise<{ doc: StoredDocMeta; bytes: Uint8Array }> => {
    if (!selectedDoc) throw new Error('Select a PDF document from your library first.');
    const bytes = await loadDocBytes(selectedDoc.id);
    if (!bytes) throw new Error(`Could not read local bytes for "${selectedDoc.name}".`);
    return { doc: selectedDoc, bytes };
  }, [selectedDoc]);

  const handleSelectTool = (id: ProToolId) => {
    resetMessages();
    if (id === 'merge') {
      onClose();
      onOpenMerge();
      return;
    }
    if (id === 'compress') {
      onClose();
      onOpenCompress(selectedDoc?.id);
      return;
    }
    if (id === 'batch-convert') {
      onClose();
      onOpenBatchConvert();
      return;
    }
    if (id === 'compare') {
      onClose();
      onOpenCompare();
      return;
    }
    if (id === 'backup') {
      onClose();
      onOpenBackup();
      return;
    }
    setActiveTool(id);
  };

  // Batch rename live preview
  const renamePlan = useMemo(() => {
    const selectedSet = new Set(renameSelectedIds);
    const targetDocs = allActiveDocs.filter((d) => selectedSet.has(d.id));
    const otherNames = allActiveDocs.filter((d) => !selectedSet.has(d.id)).map((d) => d.name);
    return planBatchRename(targetDocs, otherNames, {
      pattern: renamePattern,
      prefix: renamePrefix,
      suffix: renameSuffix,
      findText: renameFind,
      replaceText: renameReplace,
      caseMode: renameCase,
      startNumber: 1,
    });
  }, [allActiveDocs, renameSelectedIds, renamePattern, renamePrefix, renameSuffix, renameFind, renameReplace, renameCase]);

  /* ──────────── Action Handlers ──────────── */

  const runSplit = async () => {
    resetMessages();
    setBusy(true);
    try {
      const { doc, bytes } = await loadSelectedBytes();
      const parts = await splitPdfByRangesCore(bytes, splitRange, doc.name);
      for (const p of parts) {
        await onSaveNewPdf(p.name, p.bytes, `Split from ${doc.name}`);
      }
      const msg = `Created ${parts.length} split PDF(s) from ${doc.name}.`;
      setSuccessMsg(msg);
      onToast?.(msg);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Split failed.');
    } finally {
      setBusy(false);
    }
  };

  const runBatchRename = () => {
    resetMessages();
    if (!renameConfirm) {
      setErrorMsg('Check the confirmation box before applying batch rename.');
      return;
    }
    if (renamePlan.changedCount === 0) {
      setErrorMsg('No filename changes to apply.');
      return;
    }
    const renames = renamePlan.undoMap.map((u) => ({ docId: u.docId, newName: u.appliedName }));
    onRenameDocuments(renames);
    setLastRenameUndo(renamePlan.undoMap);
    setRenameConfirm(false);
    const msg = `Renamed ${renames.length} document(s). Undo is available below.`;
    setSuccessMsg(msg);
    onToast?.(msg);
  };

  const runUndoRename = () => {
    if (lastRenameUndo.length === 0) return;
    onRenameDocuments(lastRenameUndo.map((u) => ({ docId: u.docId, newName: u.previousName })));
    setLastRenameUndo([]);
    const msg = 'Reverted previous batch rename.';
    setSuccessMsg(msg);
    onToast?.(msg);
  };

  const runWatermark = async () => {
    resetMessages();
    setBusy(true);
    try {
      const { doc, bytes } = await loadSelectedBytes();
      const res = await applyProWatermarkCore(bytes, {
        text: wmText,
        fontSize: wmSize,
        opacity: wmOpacity,
        rotationDeg: wmAngle,
        color: wmColor,
        skipFirstPage: wmSkipFirst,
        pageRange: wmRange || undefined,
      });
      const outName = `${stemOf(doc.name)} (watermarked).pdf`;
      await onSaveNewPdf(outName, res.bytes, `Watermarked copy of ${doc.name}`);
      const msg = `Saved "${outName}" (${res.stampedPages} page(s) stamped).`;
      setSuccessMsg(msg);
      onToast?.(msg);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Watermark failed.');
    } finally {
      setBusy(false);
    }
  };

  const runPageNumbers = async () => {
    resetMessages();
    setBusy(true);
    try {
      const { doc, bytes } = await loadSelectedBytes();
      const res = await applyProPageNumbersCore(bytes, {
        template: pnTemplate,
        position: pnPosition,
        fontSize: pnSize,
        color: '#374151',
        startNumber: pnStart,
        marginPt: 22,
        skipFirstPage: pnSkipFirst,
      });
      const outName = `${stemOf(doc.name)} (numbered).pdf`;
      await onSaveNewPdf(outName, res.bytes, `Page-numbered copy of ${doc.name}`);
      const msg = `Saved "${outName}" (${res.numberedPages} page(s) numbered).`;
      setSuccessMsg(msg);
      onToast?.(msg);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Page numbering failed.');
    } finally {
      setBusy(false);
    }
  };

  const runPdfToImages = async () => {
    resetMessages();
    setBusy(true);
    try {
      const { bytes } = await loadSelectedBytes();
      const count = await getPdfPageCount(bytes);
      const limit = Math.min(count, 20);
      const out: Array<{ page: number; dataUrl: string }> = [];
      for (let i = 0; i < limit; i++) {
        const dataUrl = await renderPageToDataUrl(bytes, i, imgScale, imgMime);
        out.push({ page: i + 1, dataUrl });
      }
      setRenderedImages(out);
      setSuccessMsg(`Rendered ${out.length} of ${count} page(s) locally as ${imgMime === 'image/png' ? 'PNG' : 'JPEG'}.`);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'PDF rendering failed.');
    } finally {
      setBusy(false);
    }
  };

  const runImagesToPdf = async () => {
    resetMessages();
    if (pickedImages.length === 0) {
      setErrorMsg('Add at least one PNG or JPEG image first.');
      return;
    }
    setBusy(true);
    try {
      const bytes = await createPdfFromImages(pickedImages.map((i) => i.dataUrl));
      const safeName = imgPdfName.trim().toLowerCase().endsWith('.pdf') ? imgPdfName.trim() : `${imgPdfName.trim() || 'Images'}.pdf`;
      await onSaveNewPdf(safeName, bytes, `Created from ${pickedImages.length} image(s)`);
      const msg = `Saved "${safeName}" (${pickedImages.length} page(s)).`;
      setSuccessMsg(msg);
      onToast?.(msg);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Images to PDF failed.');
    } finally {
      setBusy(false);
    }
  };

  const runInspectMeta = async () => {
    resetMessages();
    setMetaResult(null);
    setBusy(true);
    try {
      const { bytes } = await loadSelectedBytes();
      const report = await inspectPdfMetadataCore(bytes);
      setMetaBefore(report);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Metadata inspection failed.');
    } finally {
      setBusy(false);
    }
  };

  const runCleanMeta = async () => {
    resetMessages();
    if (!metaConfirm) {
      setErrorMsg('Confirm metadata removal before running cleanup.');
      return;
    }
    setBusy(true);
    try {
      const { doc, bytes } = await loadSelectedBytes();
      const res = await cleanPdfMetadataCore(bytes, {
        stripInfoDict: stripInfo,
        stripXmpMetadata: stripXmp,
        stripPieceInfo: stripPiece,
        stripJavaScript: stripJs,
        stripEmbeddedFiles: stripEmbeds,
        stripAnnotations: stripAnnots,
        confirmedDestructive: true,
      });
      setMetaResult(res);
      setMetaBefore(res.before);
      const outName = `${stemOf(doc.name)} (cleaned).pdf`;
      await onSaveNewPdf(outName, res.bytes, `Metadata-cleaned copy of ${doc.name}`);
      setMetaConfirm(false);
      const msg = res.verifiedClean
        ? `Saved "${outName}" — verified clean (${res.removedFields.length} item(s) stripped).`
        : `Saved "${outName}", but review remaining metadata fields.`;
      setSuccessMsg(msg);
      onToast?.(msg);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Metadata cleanup failed.');
    } finally {
      setBusy(false);
    }
  };

  const runProtect = async () => {
    resetMessages();
    if (protectPw.length < 6) {
      setErrorMsg('Enter a password of at least 6 characters.');
      return;
    }
    if (protectPw !== protectPwConfirm) {
      setErrorMsg('Passwords do not match.');
      return;
    }
    setBusy(true);
    try {
      const { doc, bytes } = await loadSelectedBytes();
      const enc = await encryptPdfWithPassword(bytes, protectPw, { originalName: doc.name });
      downloadBytes(enc.vaultBytes, `${stemOf(doc.name)}.pdf.pcvault`, 'application/octet-stream');
      setProtectPw('');
      setProtectPwConfirm('');
      const msg = `Encrypted "${doc.name}" with AES-256-GCM and downloaded portable .pcvault file.`;
      setSuccessMsg(msg);
      onToast?.(msg);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Password protection failed.');
    } finally {
      setBusy(false);
    }
  };

  const runPdfACheck = async () => {
    resetMessages();
    setPdfAPrepare(null);
    setBusy(true);
    try {
      const { bytes } = await loadSelectedBytes();
      setPdfAReport(await inspectPdfAComplianceCore(bytes));
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'PDF/A inspection failed.');
    } finally {
      setBusy(false);
    }
  };

  const runPdfAPrepare = async () => {
    resetMessages();
    setBusy(true);
    try {
      const { doc, bytes } = await loadSelectedBytes();
      const res = await preparePdfABestEffortCore(bytes);
      setPdfAPrepare(res);
      setPdfAReport(res.reportAfter);
      const outName = `${stemOf(doc.name)} (pdfa-prepared).pdf`;
      await onSaveNewPdf(outName, res.bytes, `Best-effort PDF/A-2b preparation of ${doc.name}`);
      const msg = `Saved "${outName}" (${res.actionsTaken.length} action(s) applied). Validate externally with veraPDF for ISO certification.`;
      setSuccessMsg(msg);
      onToast?.(msg);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'PDF/A preparation failed.');
    } finally {
      setBusy(false);
    }
  };

  const runAccessibilityAudit = async () => {
    resetMessages();
    setBusy(true);
    try {
      const { bytes } = await loadSelectedBytes();
      setA11yReport(await auditPdfAccessibilityCore(bytes));
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Accessibility audit failed.');
    } finally {
      setBusy(false);
    }
  };

  const runRedaction = async () => {
    resetMessages();
    if (!redactConfirm) {
      setErrorMsg('Explicit irreversible redaction confirmation is required.');
      return;
    }
    const terms = redactTermsInput
      .split(/[\n,;]+/)
      .map((t) => t.trim())
      .filter(Boolean);

    if (redactMode === 'content-scrub' && terms.length === 0 && redactPatterns.length === 0) {
      setErrorMsg('Enter at least one sensitive term or pick a PII pattern.');
      return;
    }

    setBusy(true);
    try {
      const { doc, bytes } = await loadSelectedBytes();
      let rasterizedPages:
        | Array<{ pageIndex: number; imageBytes: Uint8Array; format: 'png' | 'jpeg'; widthPt: number; heightPt: number }>
        | undefined;

      if (redactMode === 'rasterize-pages') {
        const count = await getPdfPageCount(bytes);
        rasterizedPages = [];
        for (let i = 0; i < count; i++) {
          const dataUrl = await renderPageToDataUrl(bytes, i, 2, 'image/png');
          const { bytes: imgBytes } = decodeImageDataUrlPure(dataUrl);
          // Default US Letter / proportional A4 point size preserving aspect
          const fallback = dataUrlToUint8(dataUrl);
          rasterizedPages.push({
            pageIndex: i,
            imageBytes: imgBytes.byteLength > 0 ? imgBytes : fallback.bytes,
            format: 'png',
            widthPt: 612,
            heightPt: 792,
          });
        }
      }

      const res = await redactPdfContentCore(bytes, {
        mode: redactMode,
        terms,
        patterns: redactPatterns,
        caseSensitive: redactCaseSensitive,
        replacementToken: redactToken || '[REDACTED]',
        scrubMetadata: true,
        scrubAnnotations: true,
        rasterizedPages,
        confirmedIrreversible: true,
      });
      setRedactResult(res);
      const outName = `${stemOf(doc.name)} (redacted).pdf`;
      await onSaveNewPdf(outName, res.bytes, `Verified redacted copy of ${doc.name}`);
      setRedactConfirm(false);
      const msg = res.verification.verifiedClean
        ? `Saved "${outName}" — verified clean (0 matching strings remain). Original preserved.`
        : `Saved "${outName}" with ${res.verification.remainingMatches.length} warning(s) — review report below.`;
      setSuccessMsg(msg);
      onToast?.(msg);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : 'Redaction failed.');
    } finally {
      setBusy(false);
    }
  };

  if (!open) return null;

  const activeMeta = PRO_TOOLS_CATALOG.find((t) => t.id === activeTool) ?? PRO_TOOLS_CATALOG[0]!;
  const needsDocPicker = activeTool !== 'batch-rename' && activeTool !== 'images-to-pdf';

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Professional PdfCraft Toolkit"
      className="fixed inset-0 z-50 flex items-center justify-center bg-[var(--pc-scrim)] p-0 sm:p-4"
    >
      <div className="flex h-full w-full max-w-5xl flex-col overflow-hidden bg-[var(--pc-surface)] shadow-2xl sm:h-[90vh] sm:rounded-3xl sm:border sm:border-[var(--pc-divider)]">
        {/* Header */}
        <header className="flex shrink-0 items-center justify-between border-b border-[var(--pc-divider)] px-4 py-3.5 sm:px-6">
          <div className="min-w-0">
            <h2 className="truncate text-[17px] font-semibold text-[var(--pc-label)]">
              Professional Toolkit
            </h2>
            <p className="truncate text-[12px] text-[var(--pc-text-secondary)]">
              16 offline tools · Copy-safe defaults · Verified irreversible redaction
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close professional toolkit"
            className="flex h-10 w-10 shrink-0 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-surface-raised)]"
          >
            <X size={20} />
          </button>
        </header>

        {/* Mobile horizontal tool chip rail */}
        <nav
          aria-label="Toolkit navigation mobile"
          className="no-scrollbar flex shrink-0 gap-1.5 overflow-x-auto border-b border-[var(--pc-divider)] px-3 py-2 md:hidden"
        >
          {PRO_TOOLS_CATALOG.map((t) => {
            const active = t.id === activeTool;
            return (
              <button
                key={t.id}
                type="button"
                onClick={() => handleSelectTool(t.id)}
                className={`min-h-[34px] shrink-0 rounded-full px-3 text-[12px] font-medium transition-colors ${
                  active
                    ? 'bg-[var(--pc-accent-soft)] text-[var(--pc-accent)]'
                    : 'text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface-raised)]'
                }`}
              >
                {t.shortLabel}
              </button>
            );
          })}
        </nav>

        {/* Main body */}
        <div className="flex min-h-0 flex-1">
          {/* Desktop / Tablet sidebar */}
          <aside className="hidden w-60 shrink-0 flex-col gap-4 overflow-y-auto border-r border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3 md:flex">
            {TOOL_GROUPS.map((group) => (
              <div key={group}>
                <p className="px-2.5 pb-1 text-[11px] font-semibold tracking-wider text-[var(--pc-text-tertiary)] uppercase">
                  {group}
                </p>
                <div className="space-y-0.5">
                  {PRO_TOOLS_CATALOG.filter((t) => t.group === group).map((t) => {
                    const Icon = toolIcon(t.id);
                    const active = t.id === activeTool;
                    return (
                      <button
                        key={t.id}
                        type="button"
                        onClick={() => handleSelectTool(t.id)}
                        className={`flex w-full items-center gap-2.5 rounded-xl px-2.5 py-2 text-left text-[13px] transition-colors ${
                          active
                            ? 'bg-[var(--pc-accent-soft)] font-semibold text-[var(--pc-accent)]'
                            : 'text-[var(--pc-text)] hover:bg-[var(--pc-surface)]'
                        }`}
                      >
                        <Icon size={16} className="shrink-0" />
                        <span className="truncate">{t.label}</span>
                      </button>
                    );
                  })}
                </div>
              </div>
            ))}
          </aside>

          {/* Workspace */}
          <section className="min-h-0 flex-1 overflow-y-auto px-4 py-5 sm:px-6">
            <div className="mb-4 flex flex-col gap-2 sm:flex-row sm:items-start sm:justify-between">
              <div>
                <h3 className="text-[16px] font-semibold text-[var(--pc-label)]">{activeMeta.label}</h3>
                <p className="mt-0.5 text-[12.5px] text-[var(--pc-text-secondary)]">{activeMeta.description}</p>
              </div>
              {activeMeta.destructive && (
                <span className="w-fit rounded-full bg-amber-100 px-2.5 py-1 text-[11px] font-semibold text-amber-900 dark:bg-amber-950/60 dark:text-amber-200">
                  Confirmation required
                </span>
              )}
            </div>

            {needsDocPicker && (
              <div className="mb-4 rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3.5">
                <label htmlFor="pro-tool-doc" className="block text-[12px] font-medium text-[var(--pc-text-secondary)]">
                  Target PDF document (source is never overwritten)
                </label>
                {pdfDocs.length === 0 ? (
                  <p className="mt-1 text-[13px] text-[var(--pc-text-secondary)]">
                    No PDF documents in your library yet. Import or create a PDF first.
                  </p>
                ) : (
                  <select
                    id="pro-tool-doc"
                    value={selectedDoc?.id ?? ''}
                    onChange={(e) => {
                      setSelectedDocId(e.target.value);
                      setMetaBefore(null);
                      setMetaResult(null);
                      setPdfAReport(null);
                      setA11yReport(null);
                      setRedactResult(null);
                      setRenderedImages([]);
                      resetMessages();
                    }}
                    className="mt-1.5 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px] text-[var(--pc-text)]"
                  >
                    {pdfDocs.map((d) => (
                      <option key={d.id} value={d.id}>
                        {d.name} ({d.pageCount} pg · {formatBytes(d.size)})
                      </option>
                    ))}
                  </select>
                )}
              </div>
            )}

            {errorMsg && (
              <div
                role="alert"
                className="mb-4 flex items-start gap-2 rounded-2xl border border-red-300 bg-red-50 px-3.5 py-3 text-[12.5px] text-red-900 dark:border-red-900 dark:bg-red-950/50 dark:text-red-200"
              >
                <AlertTriangle size={16} className="mt-0.5 shrink-0" />
                <span>{errorMsg}</span>
              </div>
            )}
            {successMsg && (
              <div
                role="status"
                className="mb-4 flex items-start gap-2 rounded-2xl border border-emerald-300 bg-emerald-50 px-3.5 py-3 text-[12.5px] text-emerald-900 dark:border-emerald-900 dark:bg-emerald-950/40 dark:text-emerald-200"
              >
                <CheckCircle2 size={16} className="mt-0.5 shrink-0" />
                <span>{successMsg}</span>
              </div>
            )}

            {/* SPLIT */}
            {activeTool === 'split' && (
              <div className="space-y-4">
                <div>
                  <label htmlFor="pro-split-range" className="block text-[12.5px] font-medium text-[var(--pc-text)]">
                    Page ranges (1-indexed, comma-separated)
                  </label>
                  <input
                    id="pro-split-range"
                    type="text"
                    value={splitRange}
                    onChange={(e) => setSplitRange(e.target.value)}
                    placeholder="e.g. 1-2, 3-4, 5"
                    className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13.5px]"
                  />
                </div>
                <button
                  type="button"
                  disabled={busy || !selectedDoc}
                  onClick={() => void runSplit()}
                  className="min-h-[42px] rounded-full bg-[var(--pc-accent)] px-5 text-[13.5px] font-semibold text-white disabled:opacity-50"
                >
                  {busy ? 'Splitting…' : 'Split into separate PDFs'}
                </button>
              </div>
            )}

            {/* BATCH RENAME */}
            {activeTool === 'batch-rename' && (
              <div className="space-y-4">
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <div>
                    <label htmlFor="rename-pattern" className="block text-[12px] font-medium text-[var(--pc-text)]">
                      Pattern (supports {'{name}'}, {'{n}'}, {'{nn}'}, {'{nnn}'}, {'{date}'})
                    </label>
                    <input
                      id="rename-pattern"
                      type="text"
                      value={renamePattern}
                      onChange={(e) => setRenamePattern(e.target.value)}
                      className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]"
                    />
                  </div>
                  <div>
                    <label htmlFor="rename-case" className="block text-[12px] font-medium text-[var(--pc-text)]">
                      Case transform
                    </label>
                    <select
                      id="rename-case"
                      value={renameCase}
                      onChange={(e) => setRenameCase(e.target.value as RenameCaseMode)}
                      className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]"
                    >
                      <option value="keep">Keep original</option>
                      <option value="lower">lowercase</option>
                      <option value="upper">UPPERCASE</option>
                      <option value="title">Title Case</option>
                    </select>
                  </div>
                  <input
                    type="text"
                    placeholder="Prefix"
                    value={renamePrefix}
                    onChange={(e) => setRenamePrefix(e.target.value)}
                    className="h-10 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]"
                  />
                  <input
                    type="text"
                    placeholder="Suffix"
                    value={renameSuffix}
                    onChange={(e) => setRenameSuffix(e.target.value)}
                    className="h-10 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]"
                  />
                  <input
                    type="text"
                    placeholder="Find text"
                    value={renameFind}
                    onChange={(e) => setRenameFind(e.target.value)}
                    className="h-10 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]"
                  />
                  <input
                    type="text"
                    placeholder="Replace with"
                    value={renameReplace}
                    onChange={(e) => setRenameReplace(e.target.value)}
                    className="h-10 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]"
                  />
                </div>

                <div className="max-h-56 overflow-y-auto rounded-2xl border border-[var(--pc-divider)]">
                  {allActiveDocs.length === 0 ? (
                    <p className="p-4 text-[13px] text-[var(--pc-text-secondary)]">No documents available to rename.</p>
                  ) : (
                    <div className="divide-y divide-[var(--pc-divider)]">
                      {allActiveDocs.map((d) => {
                        const checked = renameSelectedIds.includes(d.id);
                        const previewItem = renamePlan.items.find((i) => i.docId === d.id);
                        return (
                          <label key={d.id} className="flex cursor-pointer items-start gap-2.5 px-3.5 py-2.5 text-[12.5px]">
                            <input
                              type="checkbox"
                              checked={checked}
                              onChange={(e) =>
                                setRenameSelectedIds((prev) =>
                                  e.target.checked ? [...prev, d.id] : prev.filter((id) => id !== d.id)
                                )
                              }
                              className="mt-0.5 h-4 w-4 accent-[var(--pc-accent)]"
                            />
                            <div className="min-w-0 flex-1">
                              <p className="truncate font-medium text-[var(--pc-text-secondary)]">{d.name}</p>
                              {previewItem && (
                                <p className={previewItem.blockedReason ? 'text-red-600' : 'truncate font-semibold text-[var(--pc-label)]'}>
                                  {previewItem.blockedReason ? `Blocked: ${previewItem.blockedReason}` : `→ ${previewItem.proposedName}`}
                                  {previewItem.collisionResolved ? ' (auto-numbered)' : ''}
                                </p>
                              )}
                            </div>
                          </label>
                        );
                      })}
                    </div>
                  )}
                </div>

                <label className="flex cursor-pointer items-center gap-2 text-[12.5px] text-[var(--pc-text)]">
                  <input
                    type="checkbox"
                    checked={renameConfirm}
                    onChange={(e) => setRenameConfirm(e.target.checked)}
                    className="h-4 w-4 accent-[var(--pc-accent)]"
                  />
                  <span>I confirm renaming {renamePlan.changedCount} document(s). Original extensions are preserved.</span>
                </label>

                <div className="flex flex-wrap gap-2">
                  <button
                    type="button"
                    disabled={renamePlan.changedCount === 0}
                    onClick={runBatchRename}
                    className="min-h-[42px] rounded-full bg-[var(--pc-accent)] px-5 text-[13.5px] font-semibold text-white disabled:opacity-50"
                  >
                    Apply batch rename
                  </button>
                  {lastRenameUndo.length > 0 && (
                    <button
                      type="button"
                      onClick={runUndoRename}
                      className="flex min-h-[42px] items-center gap-1.5 rounded-full border border-[var(--pc-divider)] px-4 text-[13px] font-medium"
                    >
                      <RotateCcw size={15} />
                      <span>Undo last rename</span>
                    </button>
                  )}
                </div>
              </div>
            )}

            {/* WATERMARK */}
            {activeTool === 'watermark' && (
              <div className="space-y-4">
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <div className="sm:col-span-2">
                    <label htmlFor="wm-text" className="block text-[12px] font-medium text-[var(--pc-text)]">Watermark text</label>
                    <input
                      id="wm-text"
                      type="text"
                      value={wmText}
                      onChange={(e) => setWmText(e.target.value)}
                      className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13.5px]"
                    />
                  </div>
                  <div>
                    <label htmlFor="wm-size" className="block text-[12px] font-medium">Font size ({wmSize}pt)</label>
                    <input id="wm-size" type="range" min={14} max={110} value={wmSize} onChange={(e) => setWmSize(Number(e.target.value))} className="mt-1 w-full accent-[var(--pc-accent)]" />
                  </div>
                  <div>
                    <label htmlFor="wm-opacity" className="block text-[12px] font-medium">Opacity ({Math.round(wmOpacity * 100)}%)</label>
                    <input id="wm-opacity" type="range" min={0.05} max={0.8} step={0.05} value={wmOpacity} onChange={(e) => setWmOpacity(Number(e.target.value))} className="mt-1 w-full accent-[var(--pc-accent)]" />
                  </div>
                  <div>
                    <label htmlFor="wm-angle" className="block text-[12px] font-medium">Angle ({wmAngle}°)</label>
                    <input id="wm-angle" type="range" min={-90} max={90} value={wmAngle} onChange={(e) => setWmAngle(Number(e.target.value))} className="mt-1 w-full accent-[var(--pc-accent)]" />
                  </div>
                  <div>
                    <label htmlFor="wm-range" className="block text-[12px] font-medium">Page range (optional)</label>
                    <input id="wm-range" type="text" placeholder="All pages" value={wmRange} onChange={(e) => setWmRange(e.target.value)} className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]" />
                  </div>
                  <div className="flex items-center gap-3">
                    <label htmlFor="wm-color" className="text-[12px] font-medium">Color</label>
                    <input id="wm-color" type="color" value={wmColor} onChange={(e) => setWmColor(e.target.value)} className="h-9 w-12 cursor-pointer rounded border border-[var(--pc-divider)]" />
                    <label className="flex items-center gap-2 text-[12.5px]">
                      <input type="checkbox" checked={wmSkipFirst} onChange={(e) => setWmSkipFirst(e.target.checked)} className="h-4 w-4 accent-[var(--pc-accent)]" />
                      <span>Skip first page</span>
                    </label>
                  </div>
                </div>
                <button type="button" disabled={busy || !selectedDoc} onClick={() => void runWatermark()} className="min-h-[42px] rounded-full bg-[var(--pc-accent)] px-5 text-[13.5px] font-semibold text-white disabled:opacity-50">
                  {busy ? 'Applying…' : 'Save watermarked copy'}
                </button>
              </div>
            )}

            {/* PAGE NUMBERS */}
            {activeTool === 'page-numbers' && (
              <div className="space-y-4">
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <div>
                    <label htmlFor="pn-tpl" className="block text-[12px] font-medium">Format template</label>
                    <input id="pn-tpl" type="text" value={pnTemplate} onChange={(e) => setPnTemplate(e.target.value)} className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]" />
                  </div>
                  <div>
                    <label htmlFor="pn-pos" className="block text-[12px] font-medium">Position</label>
                    <select id="pn-pos" value={pnPosition} onChange={(e) => setPnPosition(e.target.value as ProPageNumberPosition)} className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]">
                      <option value="bottom-center">Bottom center</option>
                      <option value="bottom-right">Bottom right</option>
                      <option value="bottom-left">Bottom left</option>
                      <option value="top-center">Top center</option>
                      <option value="top-right">Top right</option>
                      <option value="top-left">Top left</option>
                    </select>
                  </div>
                  <div>
                    <label htmlFor="pn-start" className="block text-[12px] font-medium">Start number</label>
                    <input id="pn-start" type="number" min={1} value={pnStart} onChange={(e) => setPnStart(Number(e.target.value) || 1)} className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]" />
                  </div>
                  <div>
                    <label htmlFor="pn-size" className="block text-[12px] font-medium">Font size (pt)</label>
                    <input id="pn-size" type="number" min={7} max={24} value={pnSize} onChange={(e) => setPnSize(Number(e.target.value) || 10)} className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]" />
                  </div>
                </div>
                <label className="flex items-center gap-2 text-[12.5px]">
                  <input type="checkbox" checked={pnSkipFirst} onChange={(e) => setPnSkipFirst(e.target.checked)} className="h-4 w-4 accent-[var(--pc-accent)]" />
                  <span>Skip cover / first page</span>
                </label>
                <button type="button" disabled={busy || !selectedDoc} onClick={() => void runPageNumbers()} className="min-h-[42px] rounded-full bg-[var(--pc-accent)] px-5 text-[13.5px] font-semibold text-white disabled:opacity-50">
                  {busy ? 'Numbering…' : 'Save numbered copy'}
                </button>
              </div>
            )}

            {/* PDF TO IMAGES */}
            {activeTool === 'pdf-to-images' && (
              <div className="space-y-4">
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <div>
                    <label htmlFor="img-mime" className="block text-[12px] font-medium">Image format</label>
                    <select id="img-mime" value={imgMime} onChange={(e) => setImgMime(e.target.value as 'image/png' | 'image/jpeg')} className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]">
                      <option value="image/png">PNG (lossless)</option>
                      <option value="image/jpeg">JPEG (compact)</option>
                    </select>
                  </div>
                  <div>
                    <label htmlFor="img-scale" className="block text-[12px] font-medium">Resolution scale ({imgScale}x)</label>
                    <select id="img-scale" value={imgScale} onChange={(e) => setImgScale(Number(e.target.value))} className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]">
                      <option value={1}>1x (Fast preview)</option>
                      <option value={2}>2x (Sharp standard)</option>
                      <option value={3}>3x (High DPI)</option>
                    </select>
                  </div>
                </div>
                <button type="button" disabled={busy || !selectedDoc} onClick={() => void runPdfToImages()} className="min-h-[42px] rounded-full bg-[var(--pc-accent)] px-5 text-[13.5px] font-semibold text-white disabled:opacity-50">
                  {busy ? 'Rendering pages…' : 'Render pages to images'}
                </button>
                {renderedImages.length > 0 && (
                  <div className="grid grid-cols-2 gap-3 sm:grid-cols-3">
                    {renderedImages.map((img) => (
                      <div key={img.page} className="overflow-hidden rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)]">
                        <img src={img.dataUrl} alt={`Page ${img.page}`} className="aspect-[3/4] w-full object-contain bg-white" />
                        <div className="flex items-center justify-between px-2.5 py-1.5 text-[11.5px]">
                          <span>Page {img.page}</span>
                          <button
                            type="button"
                            onClick={() => downloadDataUrl(img.dataUrl, `${stemOf(selectedDoc?.name ?? 'doc')}-p${img.page}.${imgMime === 'image/png' ? 'png' : 'jpg'}`)}
                            className="font-semibold text-[var(--pc-accent)]"
                          >
                            Save
                          </button>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}

            {/* IMAGES TO PDF */}
            {activeTool === 'images-to-pdf' && (
              <div className="space-y-4">
                <input
                  ref={imgInputRef}
                  type="file"
                  accept="image/png,image/jpeg"
                  multiple
                  className="hidden"
                  onChange={async (e) => {
                    const files = Array.from(e.target.files ?? []);
                    for (const f of files) {
                      const reader = new FileReader();
                      const url = await new Promise<string>((res) => {
                        reader.onload = () => res(String(reader.result ?? ''));
                        reader.readAsDataURL(f);
                      });
                      if (url) {
                        setPickedImages((prev) => [...prev, { id: `${Date.now()}-${Math.random()}`, name: f.name, dataUrl: url }]);
                      }
                    }
                    e.target.value = '';
                  }}
                />
                <div className="flex flex-wrap items-center gap-3">
                  <button
                    type="button"
                    onClick={() => imgInputRef.current?.click()}
                    className="flex min-h-[40px] items-center gap-1.5 rounded-full border border-[var(--pc-divider)] px-4 text-[13px] font-medium"
                  >
                    <Upload size={15} />
                    <span>Add PNG / JPEG images</span>
                  </button>
                  <input
                    type="text"
                    value={imgPdfName}
                    onChange={(e) => setImgPdfName(e.target.value)}
                    aria-label="Output PDF filename"
                    className="h-10 flex-1 min-w-[180px] rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]"
                  />
                </div>
                {pickedImages.length > 0 && (
                  <ul className="divide-y divide-[var(--pc-divider)] rounded-2xl border border-[var(--pc-divider)]">
                    {pickedImages.map((img, i) => (
                      <li key={img.id} className="flex items-center justify-between px-3.5 py-2 text-[12.5px]">
                        <span className="truncate">{i + 1}. {img.name}</span>
                        <button type="button" onClick={() => setPickedImages((p) => p.filter((x) => x.id !== img.id))} className="text-[var(--pc-red)] font-medium">Remove</button>
                      </li>
                    ))}
                  </ul>
                )}
                <button type="button" disabled={busy || pickedImages.length === 0} onClick={() => void runImagesToPdf()} className="min-h-[42px] rounded-full bg-[var(--pc-accent)] px-5 text-[13.5px] font-semibold text-white disabled:opacity-50">
                  {busy ? 'Creating PDF…' : 'Create PDF from images'}
                </button>
              </div>
            )}

            {/* METADATA CLEANUP */}
            {activeTool === 'metadata-clean' && (
              <div className="space-y-4">
                <button type="button" disabled={busy || !selectedDoc} onClick={() => void runInspectMeta()} className="min-h-[38px] rounded-full border border-[var(--pc-divider)] px-4 text-[12.5px] font-semibold text-[var(--pc-accent)]">
                  Inspect metadata
                </button>
                {metaBefore && (
                  <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3.5 text-[12px] space-y-1">
                    <p><strong>Title:</strong> {metaBefore.title || '(empty)'} · <strong>Author:</strong> {metaBefore.author || '(empty)'}</p>
                    <p><strong>Creator:</strong> {metaBefore.creator || '(empty)'} · <strong>Producer:</strong> {metaBefore.producer || '(empty)'}</p>
                    <p><strong>XMP:</strong> {metaBefore.hasXmpMetadata ? `${metaBefore.xmpBytes} B` : 'None'} · <strong>JS/Launch:</strong> {metaBefore.hasJavaScript || metaBefore.hasOpenActionJs ? 'Present' : 'None'} · <strong>Annotations:</strong> {metaBefore.annotationCount} · <strong>Embedded files:</strong> {metaBefore.embeddedFileCount}</p>
                  </div>
                )}
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 text-[13px]">
                  {[
                    ['Info dictionary (Title/Author/Dates)', stripInfo, setStripInfo],
                    ['XMP XML Metadata stream', stripXmp, setStripXmp],
                    ['Private app PieceInfo', stripPiece, setStripPiece],
                    ['JavaScript & Launch actions', stripJs, setStripJs],
                    ['Embedded attachments', stripEmbeds, setStripEmbeds],
                    ['Page annotations & comments', stripAnnots, setStripAnnots],
                  ].map(([lbl, val, setter]) => (
                    <label key={String(lbl)} className="flex cursor-pointer items-center gap-2">
                      <input type="checkbox" checked={Boolean(val)} onChange={(e) => (setter as (v: boolean) => void)(e.target.checked)} className="h-4 w-4 accent-[var(--pc-accent)]" />
                      <span>{String(lbl)}</span>
                    </label>
                  ))}
                </div>
                <label className="flex cursor-pointer items-start gap-2.5 rounded-2xl border border-amber-300 bg-amber-50 p-3 text-[12.5px] text-amber-950 dark:border-amber-800 dark:bg-amber-950/40 dark:text-amber-100">
                  <input type="checkbox" checked={metaConfirm} onChange={(e) => setMetaConfirm(e.target.checked)} className="mt-0.5 h-4 w-4 accent-amber-600" />
                  <span>I confirm permanently removing the selected metadata fields into a new cleaned copy (original preserved).</span>
                </label>
                <button type="button" disabled={busy || !selectedDoc} onClick={() => void runCleanMeta()} className="min-h-[42px] rounded-full bg-[var(--pc-accent)] px-5 text-[13.5px] font-semibold text-white disabled:opacity-50">
                  {busy ? 'Cleaning…' : 'Clean & save verified copy'}
                </button>
                {metaResult && (
                  <div className="rounded-xl border border-[var(--pc-divider)] p-3 text-[12px]">
                    <p className="font-semibold">{metaResult.verifiedClean ? 'Verified clean after re-parse' : 'Review remaining metadata'}</p>
                    <p className="mt-0.5 text-[var(--pc-text-secondary)]">Removed: {metaResult.removedFields.join(', ') || 'none present'} · SHA-256: {metaResult.sha256.slice(0, 16)}…</p>
                  </div>
                )}
              </div>
            )}

            {/* PASSWORD PROTECT */}
            {activeTool === 'protect' && (
              <div className="space-y-4">
                <p className="text-[12.5px] text-[var(--pc-text-secondary)]">
                  Wraps the PDF in a tamper-evident AES-256-GCM + PBKDF2-SHA256 (200k iterations) <code>.pcvault</code> archive. Passwords are never saved.
                </p>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <div>
                    <label htmlFor="pro-pw" className="block text-[12px] font-medium">Password (min 6 chars)</label>
                    <input id="pro-pw" type="password" value={protectPw} onChange={(e) => setProtectPw(e.target.value)} autoComplete="new-password" className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]" />
                    {protectPw && <p className="mt-1 text-[11px] text-[var(--pc-text-secondary)]">Strength: <strong>{protectStrength.label}</strong></p>}
                  </div>
                  <div>
                    <label htmlFor="pro-pw2" className="block text-[12px] font-medium">Confirm password</label>
                    <input id="pro-pw2" type="password" value={protectPwConfirm} onChange={(e) => setProtectPwConfirm(e.target.value)} autoComplete="new-password" className="mt-1 h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]" />
                  </div>
                </div>
                <button type="button" disabled={busy || !selectedDoc} onClick={() => void runProtect()} className="min-h-[42px] rounded-full bg-[var(--pc-accent)] px-5 text-[13.5px] font-semibold text-white disabled:opacity-50">
                  {busy ? 'Encrypting…' : 'Encrypt & download .pcvault'}
                </button>
              </div>
            )}

            {/* PDF/A COMPLIANCE */}
            {activeTool === 'pdfa' && (
              <div className="space-y-4">
                <div className="flex flex-wrap gap-2">
                  <button type="button" disabled={busy || !selectedDoc} onClick={() => void runPdfACheck()} className="min-h-[40px] rounded-full bg-[var(--pc-accent)] px-4 text-[13px] font-semibold text-white disabled:opacity-50">
                    Run PDF/A-2b check
                  </button>
                  <button type="button" disabled={busy || !selectedDoc} onClick={() => void runPdfAPrepare()} className="min-h-[40px] rounded-full border border-[var(--pc-divider)] px-4 text-[13px] font-medium disabled:opacity-50">
                    Prepare best-effort copy
                  </button>
                </div>
                {pdfAReport && (
                  <div className="space-y-3">
                    <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3.5 text-[12.5px]">
                      <p className="font-semibold text-[var(--pc-label)]">
                        Status: {pdfAReport.overallStatus} ({pdfAReport.standard})
                      </p>
                      <p className="mt-1 text-[12px] text-[var(--pc-text-secondary)]">{pdfAReport.honestDisclosure}</p>
                    </div>
                    <ul className="divide-y divide-[var(--pc-divider)] rounded-2xl border border-[var(--pc-divider)]">
                      {pdfAReport.checks.map((c) => (
                        <li key={c.id} className="flex items-start justify-between gap-3 px-3.5 py-2.5 text-[12.5px]">
                          <div>
                            <p className="font-semibold text-[var(--pc-label)]">{c.label} <span className="font-normal text-[var(--pc-text-tertiary)]">({c.requirement})</span></p>
                            <p className="text-[12px] text-[var(--pc-text-secondary)]">{c.detail}</p>
                          </div>
                          <span className={`shrink-0 rounded-full px-2 py-0.5 text-[11px] font-semibold uppercase ${c.status === 'pass' ? 'bg-emerald-100 text-emerald-900 dark:bg-emerald-950/60 dark:text-emerald-200' : c.status === 'warn' ? 'bg-amber-100 text-amber-900 dark:bg-amber-950/60 dark:text-amber-200' : 'bg-red-100 text-red-900 dark:bg-red-950/60 dark:text-red-200'}`}>
                            {c.status}
                          </span>
                        </li>
                      ))}
                    </ul>
                  </div>
                )}
                {pdfAPrepare && (
                  <p className="text-[12px] text-[var(--pc-text-secondary)]">Actions taken: {pdfAPrepare.actionsTaken.join('; ')}</p>
                )}
              </div>
            )}

            {/* ACCESSIBILITY CHECK */}
            {activeTool === 'accessibility' && (
              <div className="space-y-4">
                <button type="button" disabled={busy || !selectedDoc} onClick={() => void runAccessibilityAudit()} className="min-h-[42px] rounded-full bg-[var(--pc-accent)] px-5 text-[13.5px] font-semibold text-white disabled:opacity-50">
                  {busy ? 'Auditing…' : 'Run accessibility audit'}
                </button>
                {a11yReport && (
                  <div className="space-y-3">
                    <div className="flex flex-wrap items-center justify-between gap-2 rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-4">
                      <div>
                        <p className="text-[18px] font-bold text-[var(--pc-label)]">{a11yReport.score} / 100 · {a11yReport.grade}</p>
                        <p className="text-[12px] text-[var(--pc-text-secondary)]">{a11yReport.summary}</p>
                      </div>
                      {a11yReport.scannedPages.length > 0 && onOpenOcr && (
                        <button type="button" onClick={() => { onClose(); onOpenOcr(); }} className="min-h-[36px] rounded-full bg-[var(--pc-accent)] px-4 text-[12px] font-semibold text-white">
                          Open Offline OCR
                        </button>
                      )}
                    </div>
                    <ul className="divide-y divide-[var(--pc-divider)] rounded-2xl border border-[var(--pc-divider)]">
                      {a11yReport.checks.map((c) => (
                        <li key={c.id} className="flex items-start justify-between gap-3 px-3.5 py-2.5 text-[12.5px]">
                          <div>
                            <p className="font-semibold text-[var(--pc-label)]">{c.label}</p>
                            <p className="text-[12px] text-[var(--pc-text-secondary)]">{c.detail}</p>
                            {c.recommendation && <p className="mt-0.5 text-[11.5px] text-[var(--pc-accent)]">{c.recommendation}</p>}
                          </div>
                          <span className={`shrink-0 rounded-full px-2 py-0.5 text-[11px] font-semibold uppercase ${c.status === 'pass' ? 'bg-emerald-100 text-emerald-900 dark:bg-emerald-950/60 dark:text-emerald-200' : c.status === 'warn' ? 'bg-amber-100 text-amber-900 dark:bg-amber-950/60 dark:text-amber-200' : 'bg-red-100 text-red-900 dark:bg-red-950/60 dark:text-red-200'}`}>
                            {c.status}
                          </span>
                        </li>
                      ))}
                    </ul>
                  </div>
                )}
              </div>
            )}

            {/* VERIFIED IRREVERSIBLE REDACTION */}
            {activeTool === 'redact' && (
              <div className="space-y-4">
                <div className="rounded-2xl border border-red-300 bg-red-50 p-3.5 text-[12px] text-red-950 dark:border-red-900 dark:bg-red-950/40 dark:text-red-100">
                  <strong>True irreversible removal:</strong> PdfCraft rewrites actual decompressed PDF content streams, annotations, and metadata (or flattens pages to raster images), then re-opens the output to verify zero matching strings remain. Original files are preserved.
                </div>
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  <button
                    type="button"
                    onClick={() => setRedactMode('content-scrub')}
                    className={`rounded-xl border p-3 text-left text-[12.5px] ${redactMode === 'content-scrub' ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)]' : 'border-[var(--pc-divider)]'}`}
                  >
                    <p className="font-semibold text-[var(--pc-label)]">Content-stream scrub</p>
                    <p className="mt-0.5 text-[var(--pc-text-secondary)]">Removes literal &amp; hex strings directly from PDF streams, annotations, and metadata.</p>
                  </button>
                  <button
                    type="button"
                    onClick={() => setRedactMode('rasterize-pages')}
                    className={`rounded-xl border p-3 text-left text-[12.5px] ${redactMode === 'rasterize-pages' ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)]' : 'border-[var(--pc-divider)]'}`}
                  >
                    <p className="font-semibold text-[var(--pc-label)]">Rasterize &amp; destroy text layer</p>
                    <p className="mt-0.5 text-[var(--pc-text-secondary)]">Deletes original streams, fonts, annotations &amp; tags, flattening pages into pure images.</p>
                  </button>
                </div>

                {redactMode === 'content-scrub' && (
                  <>
                    <div>
                      <label htmlFor="redact-terms" className="block text-[12px] font-medium">
                        Terms to permanently remove (comma or newline separated)
                      </label>
                      <textarea
                        id="redact-terms"
                        rows={3}
                        value={redactTermsInput}
                        onChange={(e) => setRedactTermsInput(e.target.value)}
                        placeholder="e.g. Jane Doe, ACCT-9988, secret phrase"
                        className="mt-1 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 text-[13px]"
                      />
                    </div>
                    <div className="flex flex-wrap gap-3 text-[12.5px]">
                      {(['email', 'ssn', 'phone', 'card'] as const).map((p) => {
                        const checked = redactPatterns.includes(p);
                        return (
                          <label key={p} className="flex cursor-pointer items-center gap-1.5 uppercase">
                            <input
                              type="checkbox"
                              checked={checked}
                              onChange={(e) =>
                                setRedactPatterns((prev) => (e.target.checked ? [...prev, p] : prev.filter((x) => x !== p)))
                              }
                              className="h-4 w-4 accent-[var(--pc-accent)]"
                            />
                            <span>{p}</span>
                          </label>
                        );
                      })}
                      <label className="flex cursor-pointer items-center gap-1.5">
                        <input type="checkbox" checked={redactCaseSensitive} onChange={(e) => setRedactCaseSensitive(e.target.checked)} className="h-4 w-4 accent-[var(--pc-accent)]" />
                        <span>Case-sensitive</span>
                      </label>
                    </div>
                    <div>
                      <label htmlFor="redact-token" className="block text-[12px] font-medium">Replacement marker</label>
                      <input id="redact-token" type="text" value={redactToken} onChange={(e) => setRedactToken(e.target.value)} className="mt-1 h-10 w-full max-w-xs rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px]" />
                    </div>
                  </>
                )}

                <label className="flex cursor-pointer items-start gap-2.5 rounded-2xl border border-amber-300 bg-amber-50 p-3.5 text-[12.5px] text-amber-950 dark:border-amber-800 dark:bg-amber-950/40 dark:text-amber-100">
                  <input type="checkbox" checked={redactConfirm} onChange={(e) => setRedactConfirm(e.target.checked)} className="mt-0.5 h-4 w-4 accent-amber-600" />
                  <span><strong>Confirm irreversible redaction:</strong> I understand matched underlying content will be permanently destroyed in the new redacted copy.</span>
                </label>

                <button type="button" disabled={busy || !selectedDoc} onClick={() => void runRedaction()} className="min-h-[42px] rounded-full bg-red-700 px-5 text-[13.5px] font-semibold text-white disabled:opacity-50">
                  {busy ? 'Redacting & verifying…' : 'Redact & verify removal'}
                </button>

                {redactResult && (
                  <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3.5 text-[12px] space-y-1">
                    <p className="flex items-center gap-1.5 font-semibold text-[var(--pc-label)]">
                      <FileCheck2 size={16} className={redactResult.verification.verifiedClean ? 'text-emerald-600' : 'text-amber-600'} />
                      {redactResult.verification.verifiedClean ? 'Verification passed: 0 matching strings remain' : `${redactResult.verification.remainingMatches.length} residual match(es) flagged`}
                    </p>
                    <p className="text-[var(--pc-text-secondary)]">
                      Streams scrubbed: {redactResult.verification.removedStreamMatches} · Annotations scrubbed: {redactResult.verification.removedAnnotationMatches} · Metadata scrubbed: {redactResult.verification.removedMetadataMatches} · Pages rasterized: {redactResult.verification.rasterizedPageCount}
                    </p>
                    {redactResult.verification.warnings.map((w, idx) => (
                      <p key={idx} className="text-amber-700 dark:text-amber-300">{w}</p>
                    ))}
                    <p className="font-mono text-[11px] text-[var(--pc-text-tertiary)]">SHA-256: {redactResult.sha256.slice(0, 16)}…</p>
                  </div>
                )}
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
