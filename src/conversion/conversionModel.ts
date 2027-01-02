/**
 * Universal Offline Document Conversion Model (PC-017).
 *
 * Pure TypeScript, runtime-agnostic (zero DOM / Vite imports) so both the
 * browser workspace and Node/Bun golden-file test suites share identical rules.
 *
 * Never claims perfect fidelity: every conversion produces an explicit
 * validation result and an honest fidelity report documenting preserved,
 * approximated, dropped, and unsupported elements.
 */

import type { DocumentFormat } from '../document/types.ts';

export const ALL_CONVERSION_INPUT_FORMATS: readonly DocumentFormat[] = [
  'docx',
  'xlsx',
  'pptx',
  'rtf',
  'odt',
  'ods',
  'odp',
  'epub',
  'txt',
  'csv',
  'tsv',
  'markdown',
  'html',
  'xml',
  'json',
  'jpg',
  'png',
  'webp',
  'pdf',
] as const;

export type ConversionOutputTarget =
  | 'pdf'
  | 'original'
  | 'png'
  | 'jpg'
  | 'webp'
  | 'txt'
  | 'csv';

export type PageSizePreset = 'auto' | 'letter' | 'a4' | 'legal';
export type PageOrientation = 'auto' | 'portrait' | 'landscape';
export type CompressionPreset = 'none' | 'balanced' | 'compact';
export type FidelityRating = 'high' | 'moderate' | 'limited' | 'lossy';

export interface ConversionOptions {
  /** Optional 1-based page/slide/sheet range expression (e.g. "1-3, 5"). */
  readonly pageRange?: string;
  readonly pageSize: PageSizePreset;
  readonly orientation: PageOrientation;
  /** Uniform page margins in PDF points (0..144). */
  readonly marginsPt: number;
  /** Raster output quality (0.1..1.0) for JPG/WebP and image embedding. */
  readonly imageQuality: number;
  readonly compression: CompressionPreset;
  /** Optional PDF title metadata override. */
  readonly title?: string;
}

export const DEFAULT_CONVERSION_OPTIONS: ConversionOptions = {
  pageRange: '',
  pageSize: 'auto',
  orientation: 'auto',
  marginsPt: 48,
  imageQuality: 0.85,
  compression: 'balanced',
};

export interface MarginPreset {
  readonly id: 'none' | 'narrow' | 'normal' | 'wide';
  readonly label: string;
  readonly pt: number;
}

export const MARGIN_PRESETS: readonly MarginPreset[] = [
  { id: 'none', label: 'None', pt: 0 },
  { id: 'narrow', label: 'Narrow', pt: 24 },
  { id: 'normal', label: 'Normal', pt: 48 },
  { id: 'wide', label: 'Wide', pt: 72 },
];

export const COMPRESSION_PRESETS: ReadonlyArray<{
  readonly id: CompressionPreset;
  readonly label: string;
  readonly description: string;
  readonly useObjectStreams: boolean;
  readonly imageScale: number;
  readonly defaultJpegQuality: number;
}> = [
  {
    id: 'none',
    label: 'Maximum',
    description: 'No extra compression; largest file size',
    useObjectStreams: false,
    imageScale: 2.0,
    defaultJpegQuality: 0.95,
  },
  {
    id: 'balanced',
    label: 'Balanced',
    description: 'PDF object streams + crisp quality',
    useObjectStreams: true,
    imageScale: 1.5,
    defaultJpegQuality: 0.85,
  },
  {
    id: 'compact',
    label: 'Compact',
    description: 'Smaller files for sharing offline',
    useObjectStreams: true,
    imageScale: 1.0,
    defaultJpegQuality: 0.65,
  },
];

export const UNIVERSAL_CONVERTER_ACCEPT =
  '.pdf,.docx,.xlsx,.pptx,.rtf,.odt,.ods,.odp,.epub,.txt,.log,.csv,.tsv,.tab,.md,.markdown,.html,.htm,.xml,.json,.jpg,.jpeg,.png,.webp,' +
  'application/pdf,' +
  'application/vnd.openxmlformats-officedocument.wordprocessingml.document,' +
  'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet,' +
  'application/vnd.openxmlformats-officedocument.presentationml.presentation,' +
  'application/rtf,text/rtf,' +
  'application/vnd.oasis.opendocument.text,' +
  'application/vnd.oasis.opendocument.spreadsheet,' +
  'application/vnd.oasis.opendocument.presentation,' +
  'application/epub+zip,application/xml,text/xml,application/json,text/tab-separated-values,' +
  'text/plain,text/csv,text/markdown,text/html,image/jpeg,image/png,image/webp';

export interface ParsedPageRangeResult {
  readonly ok: boolean;
  readonly indices: readonly number[]; // 0-based, deduplicated, sorted in requested order
  readonly error?: string;
}

/**
 * Parses a 1-based range string like "1-3, 5, 7-9" against a document unit count.
 * Rejects empty tokens, non-numeric text, inverted ranges, and out-of-bounds pages.
 */
export function parseConversionPageRange(
  raw: string | undefined,
  totalUnits: number
): ParsedPageRangeResult {
  const safeTotal = Math.max(0, Math.floor(totalUnits));
  if (!raw || raw.trim() === '') {
    return {
      ok: true,
      indices: Array.from({ length: safeTotal }, (_, i) => i),
    };
  }
  if (safeTotal === 0) {
    return { ok: false, indices: [], error: 'Document has no pages or units to select.' };
  }

  const tokens = raw
    .split(',')
    .map((t) => t.trim())
    .filter((t) => t.length > 0);
  if (tokens.length === 0) {
    return { ok: true, indices: Array.from({ length: safeTotal }, (_, i) => i) };
  }

  const seen = new Set<number>();
  const out: number[] = [];

  for (const token of tokens) {
    const match = token.match(/^(\d+)(?:\s*-\s*(\d+))?$/);
    if (!match) {
      return {
        ok: false,
        indices: [],
        error: `Invalid page range token "${token}". Use formats like "1-3, 5".`,
      };
    }
    const start = Number.parseInt(match[1]!, 10);
    const end = match[2] ? Number.parseInt(match[2], 10) : start;
    if (start < 1 || end < 1) {
      return { ok: false, indices: [], error: 'Page numbers must start at 1.' };
    }
    if (end < start) {
      return {
        ok: false,
        indices: [],
        error: `Range "${token}" is reversed (${start} > ${end}).`,
      };
    }
    if (end > safeTotal) {
      return {
        ok: false,
        indices: [],
        error: `Range "${token}" exceeds document length (${safeTotal}).`,
      };
    }
    for (let p = start; p <= end; p++) {
      const idx = p - 1;
      if (!seen.has(idx)) {
        seen.add(idx);
        out.push(idx);
      }
    }
  }

  return { ok: true, indices: out };
}

export function clampConversionOptions(input: Partial<ConversionOptions>): ConversionOptions {
  const margins = Number.isFinite(input.marginsPt)
    ? Math.max(0, Math.min(144, Math.round(input.marginsPt!)))
    : DEFAULT_CONVERSION_OPTIONS.marginsPt;
  const quality = Number.isFinite(input.imageQuality)
    ? Math.max(0.1, Math.min(1, Number(input.imageQuality!.toFixed(2))))
    : DEFAULT_CONVERSION_OPTIONS.imageQuality;
  const pageSize: PageSizePreset =
    input.pageSize === 'letter' ||
    input.pageSize === 'a4' ||
    input.pageSize === 'legal' ||
    input.pageSize === 'auto'
      ? input.pageSize
      : DEFAULT_CONVERSION_OPTIONS.pageSize;
  const orientation: PageOrientation =
    input.orientation === 'portrait' ||
    input.orientation === 'landscape' ||
    input.orientation === 'auto'
      ? input.orientation
      : DEFAULT_CONVERSION_OPTIONS.orientation;
  const compression: CompressionPreset =
    input.compression === 'none' ||
    input.compression === 'balanced' ||
    input.compression === 'compact'
      ? input.compression
      : DEFAULT_CONVERSION_OPTIONS.compression;

  return {
    pageRange: (input.pageRange ?? '').trim(),
    pageSize,
    orientation,
    marginsPt: margins,
    imageQuality: quality,
    compression,
    title: input.title,
  };
}

export function getPageDimensionsPt(
  sourceFormat: DocumentFormat,
  options: ConversionOptions
): { width: number; height: number } {
  let baseW = 612; // Letter portrait width
  let baseH = 792; // Letter portrait height
  let defaultOrientation: 'portrait' | 'landscape' = 'portrait';

  if (options.pageSize === 'a4') {
    baseW = 595.28;
    baseH = 841.89;
  } else if (options.pageSize === 'legal') {
    baseW = 612;
    baseH = 1008;
  } else if (options.pageSize === 'auto') {
    if (sourceFormat === 'xlsx' || sourceFormat === 'ods' || sourceFormat === 'csv' || sourceFormat === 'tsv') {
      baseW = 612;
      baseH = 792;
      defaultOrientation = 'landscape';
    } else if (sourceFormat === 'pptx' || sourceFormat === 'odp') {
      baseW = 540;
      baseH = 960;
      defaultOrientation = 'landscape';
    }
  }

  const resolvedOrientation: 'portrait' | 'landscape' =
    options.orientation === 'auto' ? defaultOrientation : options.orientation;

  if (resolvedOrientation === 'landscape') {
    return { width: Math.max(baseW, baseH), height: Math.min(baseW, baseH) };
  }
  return { width: Math.min(baseW, baseH), height: Math.max(baseW, baseH) };
}

export function getOutputTargetsForInput(format: DocumentFormat): readonly ConversionOutputTarget[] {
  switch (format) {
    case 'docx':
    case 'pptx':
    case 'rtf':
    case 'odt':
    case 'odp':
    case 'epub':
    case 'txt':
    case 'markdown':
    case 'xml':
      return ['pdf', 'txt', 'original'];
    case 'xlsx':
    case 'ods':
    case 'csv':
    case 'tsv':
    case 'json':
    case 'html':
      return ['pdf', 'csv', 'txt', 'original'];
    case 'jpg':
      return ['pdf', 'png', 'webp', 'original'];
    case 'png':
      return ['pdf', 'jpg', 'webp', 'original'];
    case 'webp':
      return ['pdf', 'png', 'jpg', 'original'];
    case 'pdf':
      return ['pdf', 'png', 'jpg', 'webp', 'txt', 'original'];
    default:
      return ['original'];
  }
}

export function resolveOutputFormat(
  sourceFormat: DocumentFormat,
  target: ConversionOutputTarget
): DocumentFormat {
  return target === 'original' ? sourceFormat : target;
}

export function getTargetLabel(target: ConversionOutputTarget): string {
  switch (target) {
    case 'pdf':
      return 'PDF';
    case 'original':
      return 'Original format';
    case 'png':
      return 'PNG image';
    case 'jpg':
      return 'JPEG image';
    case 'webp':
      return 'WebP image';
    case 'txt':
      return 'Plain text (.txt)';
    case 'csv':
      return 'CSV table (.csv)';
  }
}

export interface OutputValidationCheck {
  readonly name: string;
  readonly passed: boolean;
  readonly detail: string;
}

export interface OutputValidationResult {
  readonly valid: boolean;
  readonly format: DocumentFormat;
  readonly byteLength: number;
  readonly unitCount: number;
  readonly checks: readonly OutputValidationCheck[];
  readonly errors: readonly string[];
}

export interface ConversionFidelityReport {
  readonly rating: FidelityRating;
  readonly sourceFormat: DocumentFormat;
  readonly targetFormat: DocumentFormat;
  readonly sourceBytes: number;
  readonly outputBytes: number;
  readonly sizeRatio: number; // outputBytes / max(1, sourceBytes)
  readonly preservedElements: readonly string[];
  readonly approximatedElements: readonly string[];
  readonly droppedElements: readonly string[];
  readonly unsupportedElements: readonly string[];
  readonly warnings: readonly string[];
  readonly disclaimer: string;
}

export interface ConversionArtifact {
  readonly fileName: string;
  readonly format: DocumentFormat;
  readonly mimeType: string;
  readonly bytes: Uint8Array;
  readonly unitIndex?: number;
}

export interface UniversalConversionResult {
  readonly sourceName: string;
  readonly sourceFormat: DocumentFormat;
  readonly targetFormat: DocumentFormat;
  readonly targetKind: ConversionOutputTarget;
  readonly primaryArtifact: ConversionArtifact;
  readonly artifacts: readonly ConversionArtifact[]; // >1 when PDF→images produces multiple pages
  readonly selectedUnitIndices: readonly number[];
  readonly validation: OutputValidationResult;
  readonly fidelity: ConversionFidelityReport;
  readonly durationMs: number;
}

export interface ConversionPreviewSummary {
  readonly sourceFormat: DocumentFormat;
  readonly targetFormat: DocumentFormat;
  readonly supported: boolean;
  readonly pageWidthPt: number | null;
  readonly pageHeightPt: number | null;
  readonly printableWidthPt: number | null;
  readonly printableHeightPt: number | null;
  readonly marginsPt: number;
  readonly compressionLabel: string;
  readonly qualityPercent: number;
  readonly expectedWarnings: readonly string[];
  readonly disclaimer: string;
}

export const NEVER_PERFECT_DISCLAIMER =
  'Offline conversion preserves supported content and structure but does not guarantee pixel-identical layout across Microsoft Office, LibreOffice, or Adobe Acrobat.';

export function buildConversionPreview(
  sourceFormat: DocumentFormat,
  target: ConversionOutputTarget,
  options: Partial<ConversionOptions>
): ConversionPreviewSummary {
  const opts = clampConversionOptions(options);
  const targets = getOutputTargetsForInput(sourceFormat);
  const targetFormat = resolveOutputFormat(sourceFormat, target);
  const supported = targets.includes(target);
  const isPdfOut = targetFormat === 'pdf';
  const dims = isPdfOut ? getPageDimensionsPt(sourceFormat, opts) : null;
  const preset = COMPRESSION_PRESETS.find((p) => p.id === opts.compression) ?? COMPRESSION_PRESETS[1]!;

  const expectedWarnings: string[] = [];
  if (!supported) {
    expectedWarnings.push(
      `Direct ${sourceFormat.toUpperCase()} → ${targetFormat.toUpperCase()} conversion is not supported offline.`
    );
  } else if (sourceFormat === targetFormat && target === 'original') {
    expectedWarnings.push('Copies the original file bytes untouched without re-encoding.');
  } else if (sourceFormat === 'html' && targetFormat === 'pdf') {
    expectedWarnings.push('Scripts, external stylesheets, and remote images are stripped for offline safety.');
  } else if (sourceFormat === 'xlsx' && targetFormat === 'csv') {
    expectedWarnings.push('CSV stores only one worksheet with plain values (formulas, styles, and charts are omitted).');
  } else if (sourceFormat === 'webp' && targetFormat === 'pdf') {
    expectedWarnings.push('WebP is transcoded via local browser canvas before embedding into PDF.');
  } else if (sourceFormat === 'docx' && targetFormat === 'pdf') {
    expectedWarnings.push('Track changes, comments, SmartArt, charts, and OMML math may be approximated or omitted.');
  } else if (sourceFormat === 'pptx' && targetFormat === 'pdf') {
    expectedWarnings.push('Animations, transitions, embedded media, and SmartArt are flattened to static slide PDFs.');
  } else if (sourceFormat === 'rtf' && targetFormat === 'pdf') {
    expectedWarnings.push('Embedded OLE objects are ignored; complex RTF tables and \\pict images are simplified.');
  } else if ((sourceFormat === 'odt' || sourceFormat === 'ods' || sourceFormat === 'odp') && targetFormat === 'pdf') {
    expectedWarnings.push('OpenDocument layout is approximated without LibreOffice; complex styles, charts, and animations are omitted.');
  } else if (sourceFormat === 'epub' && targetFormat === 'pdf') {
    expectedWarnings.push('EPUB chapters follow OPF spine order with scripts/styles stripped; complex CSS and MathML are flattened.');
  } else if (sourceFormat === 'xml' && targetFormat === 'pdf') {
    expectedWarnings.push('XML is validated as non-validating well-formed text with DTD/ENTITY declarations blocked.');
  } else if (sourceFormat === 'json' && targetFormat === 'csv') {
    expectedWarnings.push('JSON → CSV requires a top-level array of objects; nested objects serialize as JSON strings.');
  } else if (targetFormat === 'txt') {
    expectedWarnings.push('All visual layout, fonts, images, colors, and tables are flattened to plain text.');
  } else if (targetFormat === 'png' || targetFormat === 'jpg' || targetFormat === 'webp') {
    expectedWarnings.push('Vector text and selectable links are rasterized into flat pixel images.');
  }

  return {
    sourceFormat,
    targetFormat,
    supported,
    pageWidthPt: dims ? Math.round(dims.width) : null,
    pageHeightPt: dims ? Math.round(dims.height) : null,
    printableWidthPt: dims ? Math.max(0, Math.round(dims.width - opts.marginsPt * 2)) : null,
    printableHeightPt: dims ? Math.max(0, Math.round(dims.height - opts.marginsPt * 2)) : null,
    marginsPt: opts.marginsPt,
    compressionLabel: preset.label,
    qualityPercent: Math.round(opts.imageQuality * 100),
    expectedWarnings,
    disclaimer: NEVER_PERFECT_DISCLAIMER,
  };
}

export function buildFidelityReport(params: {
  sourceFormat: DocumentFormat;
  targetFormat: DocumentFormat;
  sourceBytes: number;
  outputBytes: number;
  warnings: readonly string[];
  preserved?: readonly string[];
  approximated?: readonly string[];
  dropped?: readonly string[];
  unsupported?: readonly string[];
  ratingOverride?: FidelityRating;
}): ConversionFidelityReport {
  const { sourceFormat, targetFormat, sourceBytes, outputBytes, warnings } = params;
  const sizeRatio = Number((outputBytes / Math.max(1, sourceBytes)).toFixed(2));

  let rating: FidelityRating = params.ratingOverride ?? 'moderate';
  if (!params.ratingOverride) {
    if (sourceFormat === targetFormat && warnings.length === 0) {
      rating = 'high';
    } else if (
      (sourceFormat === 'png' || sourceFormat === 'jpg' || sourceFormat === 'txt') &&
      targetFormat === 'pdf'
    ) {
      rating = 'high';
    } else if (
      targetFormat === 'txt' ||
      ((sourceFormat === 'xlsx' || sourceFormat === 'ods') && targetFormat === 'csv')
    ) {
      rating = 'lossy';
    } else if (sourceFormat === 'html' && targetFormat === 'pdf') {
      rating = 'limited';
    } else if (
      (sourceFormat === 'docx' ||
        sourceFormat === 'xlsx' ||
        sourceFormat === 'pptx' ||
        sourceFormat === 'rtf' ||
        sourceFormat === 'odt' ||
        sourceFormat === 'ods' ||
        sourceFormat === 'odp' ||
        sourceFormat === 'epub') &&
      targetFormat === 'pdf'
    ) {
      rating = warnings.length > 0 ? 'limited' : 'moderate';
    } else {
      rating = 'moderate';
    }
  }

  return {
    rating,
    sourceFormat,
    targetFormat,
    sourceBytes,
    outputBytes,
    sizeRatio,
    preservedElements: params.preserved ?? [],
    approximatedElements: params.approximated ?? [],
    droppedElements: params.dropped ?? [],
    unsupportedElements: params.unsupported ?? [],
    warnings: [...warnings],
    disclaimer: NEVER_PERFECT_DISCLAIMER,
  };
}

export interface BatchConversionSummary {
  readonly total: number;
  readonly completed: number;
  readonly failed: number;
  readonly cancelled: number;
  readonly totalSourceBytes: number;
  readonly totalOutputBytes: number;
  readonly totalArtifacts: number;
}

export function buildBatchConversionSummary(
  items: ReadonlyArray<{
    status: 'queued' | 'running' | 'completed' | 'failed' | 'cancelled';
    sourceBytes: number;
    outputBytes?: number;
    artifactCount?: number;
  }>
): BatchConversionSummary {
  let completed = 0;
  let failed = 0;
  let cancelled = 0;
  let totalSourceBytes = 0;
  let totalOutputBytes = 0;
  let totalArtifacts = 0;

  for (const it of items) {
    totalSourceBytes += it.sourceBytes;
    if (it.status === 'completed') {
      completed++;
      totalOutputBytes += it.outputBytes ?? 0;
      totalArtifacts += it.artifactCount ?? 1;
    } else if (it.status === 'failed') {
      failed++;
    } else if (it.status === 'cancelled') {
      cancelled++;
    }
  }

  return {
    total: items.length,
    completed,
    failed,
    cancelled,
    totalSourceBytes,
    totalOutputBytes,
    totalArtifacts,
  };
}
