/**
 * Unified Document Adapter Architecture (PC-003) — Public Contracts.
 *
 * Designed as the runtime-agnostic TypeScript contract mirrored 1:1 by the
 * Android Kotlin/UniFFI contracts in `docs/architecture/API_INTERFACES.md`.
 * Every adapter reports honest, format-specific capabilities rather than
 * claiming uniform editing, search, annotation, or conversion support.
 */

export type DocumentFormat =
  | 'pdf'
  | 'docx'
  | 'xlsx'
  | 'pptx'
  | 'rtf'
  | 'odt'
  | 'ods'
  | 'odp'
  | 'epub'
  | 'txt'
  | 'csv'
  | 'tsv'
  | 'markdown'
  | 'html'
  | 'xml'
  | 'json'
  | 'jpg'
  | 'png'
  | 'webp';

export const ALL_DOCUMENT_FORMATS: readonly DocumentFormat[] = [
  'pdf',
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
] as const;

export type SupportLevel = 'none' | 'limited' | 'partial' | 'full';

export type DetectionMethod = 'magic_bytes' | 'zip_structure' | 'mime_type' | 'extension';

export interface FormatDetectionResult {
  readonly format: DocumentFormat;
  readonly mimeType: string;
  readonly extension: string;
  readonly confidence: number; // 0..1
  readonly detectedBy: DetectionMethod;
  /** True when the container appears encrypted (e.g., PDF /Encrypt or OLE CFB Office). */
  readonly maybeEncrypted: boolean;
}

export interface DocumentPermissions {
  readonly canRead: boolean;
  readonly canWrite: boolean;
  readonly canDelete: boolean;
  readonly canPrint: boolean;
  readonly canCopy: boolean;
  readonly canModifyAnnotations: boolean;
  readonly isUserOwned: boolean;
}

export interface FileVersion {
  /** Monotonic local revision counter starting at 1. */
  readonly revision: number;
  /** Full SHA-256 hex digest of the file contents. */
  readonly contentSha256: string;
  readonly byteLength: number;
  readonly modifiedAtMs: number;
  /** Optional remote or provider concurrency tag (e.g. WebDAV ETag / SAF stamp). */
  readonly etag?: string;
}

export interface DocumentErrorOptions {
  readonly detail?: string;
  readonly recoverable?: boolean;
  readonly cause?: unknown;
}

export type DocumentErrorCode =
  | 'PASSWORD_REQUIRED'
  | 'INVALID_PASSWORD'
  | 'UNSUPPORTED_FORMAT'
  | 'CORRUPTED_INPUT'
  | 'RESOURCE_LIMIT_EXCEEDED'
  | 'PERMISSION_DENIED'
  | 'INSUFFICIENT_STORAGE'
  | 'CANCELLED'
  | 'SAVE_CONFLICT'
  | 'SESSION_CLOSED'
  | 'CAPABILITY_UNSUPPORTED'
  | 'ENGINE_PANIC'
  | 'IO_FAILURE';

/**
 * Typed error returned across adapter, editor, exporter, and conversion boundaries.
 */
export class DocumentError extends Error {
  public readonly code: DocumentErrorCode;
  public readonly detail?: string;
  public readonly recoverable: boolean;
  public readonly cause?: unknown;

  constructor(code: DocumentErrorCode, message: string, options: DocumentErrorOptions = {}) {
    super(message);
    this.name = 'DocumentError';
    this.code = code;
    this.detail = options.detail;
    this.recoverable = options.recoverable ?? (code !== 'CORRUPTED_INPUT' && code !== 'ENGINE_PANIC');
    this.cause = options.cause;
  }
}

export interface CancellationToken {
  readonly isCancelled: boolean;
  readonly reason?: string;
  /** Registers a listener invoked immediately if already cancelled. Returns an unsubscribe function. */
  onCancel(listener: () => void): () => void;
  /** Throws `DocumentError('CANCELLED', ...)` when cancelled. */
  throwIfCancelled(): void;
}

export interface ProgressReport {
  readonly fraction: number; // clamped 0..1
  readonly stage: string;
  readonly completedUnits?: number;
  readonly totalUnits?: number;
}

export type ProgressCallback = (report: ProgressReport) => void;

export interface TempFileEntry {
  readonly id: string;
  readonly sessionId?: string;
  readonly path: string;
  readonly mimeType: string;
  /** Sensitive temp files (e.g., decrypted print copies) must be scrubbed immediately on release. */
  readonly sensitive: boolean;
  readonly createdAtMs: number;
  readonly byteLength: number;
}

export interface TempFileManager {
  create(options: {
    sessionId?: string;
    prefix: string;
    extension: string;
    mimeType: string;
    bytes: Uint8Array;
    sensitive?: boolean;
  }): TempFileEntry;
  read(id: string): Uint8Array | null;
  release(id: string): boolean;
  releaseAllForSession(sessionId: string): number;
  sweepOrphans(maxAgeMs: number, nowMs?: number): number;
  listActive(): readonly TempFileEntry[];
}

export type SaveConflictPolicy =
  | 'keep_both_conflict_copy'
  | 'overwrite'
  | 'abort_and_report';

export interface DocumentConflictInfo {
  readonly expectedVersion: FileVersion;
  readonly actualVersion: FileVersion;
  readonly conflictCopyName?: string;
}

export interface DocumentWriteOutcome {
  readonly version: FileVersion;
  readonly savedPath: string;
  readonly conflictCopyCreated: boolean;
}

/**
 * Abstract readable/writable backing source (SAF URI, local file, WebDAV item, or memory buffer).
 */
export interface DocumentSource {
  readonly id: string;
  readonly uri: string;
  readonly displayName: string;
  readonly mimeTypeHint?: string;
  readonly sizeBytes?: number;
  readonly permissions: DocumentPermissions;
  /** Returns the latest known on-disk/remote version for optimistic concurrency checks. */
  getVersion(): Promise<FileVersion>;
  readBytes(token?: CancellationToken): Promise<Uint8Array>;
  writeBytes?(
    bytes: Uint8Array,
    options: {
      expectedVersion?: FileVersion;
      forceOverwrite?: boolean;
      token?: CancellationToken;
    }
  ): Promise<DocumentWriteOutcome>;
  writeConflictCopy?(
    bytes: Uint8Array,
    suggestedName: string,
    token?: CancellationToken
  ): Promise<DocumentWriteOutcome>;
}

/**
 * Honest capability declaration reported by every adapter for a specific format.
 */
export interface DocumentCapabilities {
  readonly format: DocumentFormat;
  readonly mimeType: string;
  readonly formatIdentification: boolean;
  readonly preview: SupportLevel;
  readonly nativeEditing: SupportLevel;
  readonly pdfConversion: SupportLevel;
  readonly originalFormatExport: SupportLevel;
  readonly search: SupportLevel;
  readonly annotations: SupportLevel;
  readonly encryption: SupportLevel;
  readonly supportedExportFormats: readonly DocumentFormat[];
  readonly maxRecommendedBytes: number;
  /** Human-readable explanation of limitations so UI never overpromises. */
  readonly limitations: readonly string[];
}

export interface OpenDocumentOptions {
  readonly password?: string;
  readonly readOnly?: boolean;
  readonly tempFiles?: TempFileManager;
  readonly cancellationToken?: CancellationToken;
  readonly onProgress?: ProgressCallback;
}

export interface DocumentSaveOptions {
  readonly conflictPolicy?: SaveConflictPolicy;
  readonly cancellationToken?: CancellationToken;
  readonly onProgress?: ProgressCallback;
  /** Optional device label included in generated conflict copy filenames. */
  readonly deviceTag?: string;
}

export type DocumentSaveStatus =
  | 'saved'
  | 'saved_no_changes'
  | 'conflict_copy_created'
  | 'aborted_conflict';

export interface DocumentSaveResult {
  readonly status: DocumentSaveStatus;
  readonly version: FileVersion;
  readonly targetUri: string;
  readonly conflictCopyUri?: string;
  readonly conflict?: DocumentConflictInfo;
  readonly warnings: readonly string[];
}

export interface DocumentPreviewRequest {
  readonly unitIndex?: number; // page index for PDF, line window or slide index otherwise
  readonly maxChars?: number;
  readonly cancellationToken?: CancellationToken;
}

export interface DocumentPreviewResult {
  readonly format: DocumentFormat;
  readonly title: string;
  readonly unitCount: number;
  readonly unitIndex: number;
  readonly textSnippet?: string;
  readonly dimensions?: { readonly width: number; readonly height: number };
  readonly metadata: Readonly<Record<string, string | number | boolean>>;
  readonly warnings: readonly string[];
}

export interface DocumentSearchOptions {
  readonly caseSensitive?: boolean;
  readonly wholeWords?: boolean;
  readonly maxHits?: number;
  readonly cancellationToken?: CancellationToken;
}

export interface DocumentSearchHit {
  readonly unitIndex: number; // 0-based page/line/row index
  readonly offset: number;
  readonly length: number;
  readonly snippet: string;
}

export type DocumentEditOperation =
  | { readonly type: 'replace_text'; readonly content: string }
  | { readonly type: 'append_text'; readonly text: string }
  | { readonly type: 'replace_range'; readonly start: number; readonly end: number; readonly replacement: string }
  | { readonly type: 'add_comment'; readonly page: number; readonly x: number; readonly y: number; readonly text: string }
  | { readonly type: 'add_highlight'; readonly page: number; readonly x: number; readonly y: number; readonly width: number; readonly height: number; readonly color: string }
  | { readonly type: 'rotate_page'; readonly page: number; readonly degrees: 90 | 180 | 270 }
  | { readonly type: 'delete_page'; readonly page: number };

export interface EditOutcome {
  readonly applied: boolean;
  readonly description: string;
  readonly version: FileVersion;
  readonly warnings: readonly string[];
}

export interface DocumentEditor {
  readonly canUndo: boolean;
  readonly canRedo: boolean;
  canApply(operation: DocumentEditOperation): boolean;
  apply(operation: DocumentEditOperation, token?: CancellationToken): Promise<EditOutcome>;
  undo(): Promise<boolean>;
  redo(): Promise<boolean>;
}

export interface ExportOptions {
  readonly includeAnnotations?: boolean;
  readonly title?: string;
  readonly cancellationToken?: CancellationToken;
  readonly onProgress?: ProgressCallback;
}

export interface DocumentExporter {
  readonly supportedFormats: readonly DocumentFormat[];
  export(targetFormat: DocumentFormat, options?: ExportOptions): Promise<ConversionResult>;
}

export interface ConversionRequest {
  readonly source: DocumentSource;
  readonly targetFormat: DocumentFormat;
  readonly password?: string;
  readonly title?: string;
  readonly tempFiles?: TempFileManager;
  readonly cancellationToken?: CancellationToken;
  readonly onProgress?: ProgressCallback;
}

export interface ConversionResult {
  readonly sourceFormat: DocumentFormat;
  readonly targetFormat: DocumentFormat;
  readonly mimeType: string;
  readonly bytes: Uint8Array;
  readonly suggestedFileName: string;
  readonly unitCount?: number;
  readonly truncatedUnits: readonly number[];
  readonly warnings: readonly string[];
}

export interface DocumentSession {
  readonly sessionId: string;
  readonly source: DocumentSource;
  readonly format: DocumentFormat;
  readonly capabilities: DocumentCapabilities;
  readonly permissions: DocumentPermissions;
  readonly version: FileVersion;
  readonly isDirty: boolean;
  readonly isClosed: boolean;
  readonly unitCount: number;
  /** Non-null only when the adapter supports native editing for this format. */
  readonly editor: DocumentEditor | null;
  readonly exporter: DocumentExporter;

  preview(request?: DocumentPreviewRequest): Promise<DocumentPreviewResult>;
  search(query: string, options?: DocumentSearchOptions): Promise<DocumentSearchHit[]>;
  save(options?: DocumentSaveOptions): Promise<DocumentSaveResult>;
  releaseMemory(): void;
  close(): Promise<void>;
}

export interface DocumentAdapter {
  readonly adapterId: string;
  readonly supportedFormats: readonly DocumentFormat[];

  detect(bytes: Uint8Array, fileName?: string, mimeType?: string): FormatDetectionResult | null;
  capabilitiesFor(format: DocumentFormat): DocumentCapabilities;
  open(source: DocumentSource, options?: OpenDocumentOptions): Promise<DocumentSession>;
  convert(request: ConversionRequest): Promise<ConversionResult>;
}
