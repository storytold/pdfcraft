/**
 * Unified Open-Document Flow, Format Detection & Capability Routing (PC-016).
 *
 * Ensures every file opened, imported, duplicated, downloaded, or compared
 * routes directly to its dedicated native workspace without forcing DOCX, XLSX,
 * or PPTX into a generic editor that would destroy their OOXML structure.
 */

import { getCapabilitiesForFormat } from './capabilities.ts';
import { FORMAT_MIME_TYPES, detectDocumentFormat, isOleCompoundFile } from './runtime.ts';
import {
  DocumentError,
  type DocumentCapabilities,
  type DocumentFormat,
  type FormatDetectionResult,
} from './types.ts';

export type WorkspaceTarget =
  | 'pdf-viewer'
  | 'docx-editor'
  | 'xlsx-editor'
  | 'pptx-editor'
  | 'extended-preview'
  | 'convert-image-to-pdf'
  | 'unsupported';

export interface WorkspaceRouteDecision {
  readonly format: DocumentFormat;
  readonly workspace: WorkspaceTarget;
  readonly workspaceLabel: string;
  readonly mimeType: string;
  readonly detection: FormatDetectionResult | null;
  readonly capabilities: DocumentCapabilities;
  readonly preservesNativeStructure: boolean;
  readonly canConvertToPdf: boolean;
  readonly canExportOriginal: boolean;
  readonly canCompare: boolean;
  readonly recoveryHint?: string;
}

export interface UnifiedSavePlan {
  readonly mode: 'copy' | 'overwrite';
  readonly targetFormat: DocumentFormat;
  readonly mimeType: string;
  readonly preservesOriginalExtension: boolean;
  readonly warning?: string;
}

export const SUPPORTED_OPEN_ACCEPT =
  '.pdf,.docx,.xlsx,.pptx,.rtf,.odt,.ods,.odp,.epub,.xml,.json,.tsv,.csv,.md,.markdown,.txt,.log,.html,.htm,.png,.jpg,.jpeg,.webp,' +
  'application/pdf,' +
  'application/vnd.openxmlformats-officedocument.wordprocessingml.document,' +
  'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet,' +
  'application/vnd.openxmlformats-officedocument.presentationml.presentation,' +
  'application/rtf,text/rtf,' +
  'application/vnd.oasis.opendocument.text,' +
  'application/vnd.oasis.opendocument.spreadsheet,' +
  'application/vnd.oasis.opendocument.presentation,' +
  'application/epub+zip,application/xml,text/xml,application/json,text/tab-separated-values,' +
  'text/csv,text/markdown,text/plain,text/html,' +
  'image/png,image/jpeg,image/webp';

export function inferFormatFromFileName(name: string): DocumentFormat {
  const lower = name.toLowerCase();
  if (lower.endsWith('.docx')) return 'docx';
  if (lower.endsWith('.xlsx')) return 'xlsx';
  if (lower.endsWith('.pptx')) return 'pptx';
  if (lower.endsWith('.rtf')) return 'rtf';
  if (lower.endsWith('.odt')) return 'odt';
  if (lower.endsWith('.ods')) return 'ods';
  if (lower.endsWith('.odp')) return 'odp';
  if (lower.endsWith('.epub')) return 'epub';
  if (lower.endsWith('.xml')) return 'xml';
  if (lower.endsWith('.json')) return 'json';
  if (lower.endsWith('.tsv') || lower.endsWith('.tab')) return 'tsv';
  if (lower.endsWith('.csv')) return 'csv';
  if (lower.endsWith('.md') || lower.endsWith('.markdown')) return 'markdown';
  if (lower.endsWith('.html') || lower.endsWith('.htm')) return 'html';
  if (lower.endsWith('.txt') || lower.endsWith('.log')) return 'txt';
  if (lower.endsWith('.png')) return 'png';
  if (lower.endsWith('.jpg') || lower.endsWith('.jpeg')) return 'jpg';
  if (lower.endsWith('.webp')) return 'webp';
  return 'pdf';
}

export function getWorkspaceForFormat(format: DocumentFormat): {
  workspace: WorkspaceTarget;
  label: string;
  preservesNativeStructure: boolean;
} {
  switch (format) {
    case 'pdf':
      return { workspace: 'pdf-viewer', label: 'PDF Reader & Editor', preservesNativeStructure: true };
    case 'docx':
      return { workspace: 'docx-editor', label: 'Native DOCX Editor', preservesNativeStructure: true };
    case 'xlsx':
      return { workspace: 'xlsx-editor', label: 'Native XLSX Spreadsheet Editor', preservesNativeStructure: true };
    case 'pptx':
      return { workspace: 'pptx-editor', label: 'Native PPTX Presentation Editor', preservesNativeStructure: true };
    case 'rtf':
    case 'odt':
    case 'ods':
    case 'odp':
    case 'epub':
    case 'xml':
    case 'json':
    case 'tsv':
    case 'txt':
    case 'csv':
    case 'markdown':
    case 'html':
      return { workspace: 'extended-preview', label: `${format.toUpperCase()} Preview & Export`, preservesNativeStructure: true };
    case 'png':
    case 'jpg':
    case 'webp':
      return { workspace: 'convert-image-to-pdf', label: 'Image to PDF Import', preservesNativeStructure: true };
    default:
      return { workspace: 'unsupported', label: 'Unsupported Workspace', preservesNativeStructure: false };
  }
}

export function getMimeTypeForFormat(format: DocumentFormat): string {
  return FORMAT_MIME_TYPES[format] ?? 'application/octet-stream';
}

export function getSupportedConvertTargets(format: DocumentFormat): readonly DocumentFormat[] {
  const caps = getCapabilitiesForFormat(format);
  return caps.supportedExportFormats.filter((target) => target !== format);
}

/**
 * Detects true document format via magic bytes / OOXML ZIP structure before trusting
 * filename extensions, and returns an honest workspace route decision with recovery hints.
 */
export function resolveWorkspaceRoute(
  bytes: Uint8Array | null,
  fileName: string,
  mimeTypeHint?: string
): WorkspaceRouteDecision {
  const detection = bytes ? detectDocumentFormat(bytes, fileName, mimeTypeHint) : null;

  if (bytes && bytes.length === 0) {
    const fallbackFmt = inferFormatFromFileName(fileName);
    return {
      format: fallbackFmt,
      workspace: 'unsupported',
      workspaceLabel: 'Empty File',
      mimeType: getMimeTypeForFormat(fallbackFmt),
      detection: null,
      capabilities: getCapabilitiesForFormat(fallbackFmt),
      preservesNativeStructure: false,
      canConvertToPdf: false,
      canExportOriginal: false,
      canCompare: false,
      recoveryHint: `"${fileName}" is empty (0 bytes). Restore a backup copy or pick another file.`,
    };
  }

  if (bytes && isOleCompoundFile(bytes)) {
    const inferred = detection?.format ?? inferFormatFromFileName(fileName);
    return {
      format: inferred,
      workspace: 'unsupported',
      workspaceLabel: 'Protected Office Container',
      mimeType: getMimeTypeForFormat(inferred),
      detection,
      capabilities: getCapabilitiesForFormat(inferred),
      preservesNativeStructure: true,
      canConvertToPdf: false,
      canExportOriginal: true,
      canCompare: false,
      recoveryHint:
        `"${fileName}" uses legacy or password-protected OLE Office encryption. ` +
        'Decrypt it in the originating app before opening in PdfCraft.',
    };
  }

  const format = detection?.format ?? inferFormatFromFileName(fileName);
  const target = getWorkspaceForFormat(format);
  const capabilities = getCapabilitiesForFormat(format);
  const canConvertToPdf = format !== 'pdf' && capabilities.supportedExportFormats.includes('pdf');
  const canCompare = format === 'pdf' || format === 'docx' || format === 'xlsx' || format === 'pptx';

  let recoveryHint: string | undefined;
  if (detection && detection.detectedBy === 'zip_structure') {
    const extFmt = inferFormatFromFileName(fileName);
    if (extFmt !== format) {
      recoveryHint =
        `File content detected as ${format.toUpperCase()} despite "${fileName}" extension; ` +
        `routed to ${target.label} to preserve its native structure.`;
    }
  } else if (!detection && target.workspace === 'unsupported') {
    recoveryHint =
      `Format "${format.toUpperCase()}" does not have an interactive workspace in PdfCraft yet. ` +
      'Original bytes remain untouched.';
  }

  return {
    format,
    workspace: target.workspace,
    workspaceLabel: target.label,
    mimeType: getMimeTypeForFormat(format),
    detection,
    capabilities,
    preservesNativeStructure: target.preservesNativeStructure,
    canConvertToPdf,
    canExportOriginal: capabilities.originalFormatExport !== 'none',
    canCompare,
    recoveryHint,
  };
}

/**
 * Ensures consistent, non-destructive save behavior across PDF, DOCX, XLSX, and PPTX.
 * Always defaults to `'copy'` unless the caller explicitly requests `'overwrite'`.
 */
export function buildUnifiedSavePlan(params: {
  sourceFormat: DocumentFormat;
  targetFormat?: DocumentFormat;
  mode?: 'copy' | 'overwrite';
  hasWarnings?: boolean;
}): UnifiedSavePlan {
  const mode = params.mode ?? 'copy';
  const targetFormat = params.targetFormat ?? params.sourceFormat;
  const preservesOriginalExtension = targetFormat === params.sourceFormat;

  if (!preservesOriginalExtension && mode === 'overwrite') {
    throw new DocumentError(
      'CAPABILITY_UNSUPPORTED',
      `Cannot overwrite original ${params.sourceFormat.toUpperCase()} with ${targetFormat.toUpperCase()}. Save as a separate copy instead.`
    );
  }

  let warning: string | undefined;
  if (mode === 'overwrite') {
    warning = `Overwriting replaces the original ${params.sourceFormat.toUpperCase()} after archive validation.`;
  } else if (params.hasWarnings) {
    warning = `Compatibility warnings were detected; untouched ${params.sourceFormat.toUpperCase()} parts are preserved on save.`;
  }

  return {
    mode,
    targetFormat,
    mimeType: getMimeTypeForFormat(targetFormat),
    preservesOriginalExtension,
    warning,
  };
}

export function classifyOpenError(err: unknown, fileName: string): {
  code: string;
  message: string;
  recoveryHint: string;
} {
  if (err instanceof DocumentError) {
    switch (err.code) {
      case 'PASSWORD_REQUIRED':
        return {
          code: err.code,
          message: err.message,
          recoveryHint: 'Provide the document password (PDF) or remove password protection before opening (Office).',
        };
      case 'CORRUPTED_INPUT':
        return {
          code: err.code,
          message: err.message,
          recoveryHint: 'Verify the file finished downloading, or restore an autosave checkpoint if available.',
        };
      case 'RESOURCE_LIMIT_EXCEEDED':
        return {
          code: err.code,
          message: err.message,
          recoveryHint: 'Close other documents or split large files before retrying.',
        };
      case 'CANCELLED':
        return {
          code: err.code,
          message: err.message,
          recoveryHint: 'Operation cancelled safely; your original file was not modified.',
        };
      default:
        return {
          code: err.code,
          message: err.message,
          recoveryHint: 'Your original file remains untouched. Retry or open a backup copy.',
        };
    }
  }
  const msg = err instanceof Error ? err.message : String(err);
  return {
    code: 'IO_FAILURE',
    message: `Could not open "${fileName}": ${msg}`,
    recoveryHint: 'Check file integrity and try again. Original bytes remain untouched.',
  };
}
