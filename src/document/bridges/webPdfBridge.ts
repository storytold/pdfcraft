import {
  PDF_LIMITS,
  PdfEngineError,
  bytesToBase64Chunked,
  createPdfFromTextCore,
  extractAllPageTexts,
  hasPdfEncryptMarker,
  normalizePdfError,
  searchPageTexts,
  validatePdfBytes,
  type PdfJsLikeDocument,
} from '../../lib/pdfCore.ts';
import type { ImageToPdfConverter } from '../adapters/imageAdapter.ts';
import type { PdfBridgeOpenInfo, PdfEngineBridge } from '../adapters/pdfAdapter.ts';
import type { TextToPdfConverter } from '../adapters/textAdapter.ts';
import {
  DocumentError,
  type CancellationToken,
  type DocumentEditOperation,
  type DocumentSearchHit,
  type DocumentSearchOptions,
} from '../types.ts';

export type PdfJsDocumentLoader = (
  data: Uint8Array,
  password?: string
) => Promise<PdfJsLikeDocument>;

interface HandleEntry {
  bytes: Uint8Array;
  pageCount: number;
  password?: string;
  cachedTexts: string[] | null;
  textLoadPromise: Promise<string[]> | null;
}

function mapPdfError(err: unknown): DocumentError {
  if (err instanceof DocumentError) return err;
  const pdfErr = normalizePdfError(err, 'web PDF bridge');
  switch (pdfErr.code) {
    case 'CANCELLED':
      return new DocumentError('CANCELLED', pdfErr.message, { cause: err });
    case 'PASSWORD_REQUIRED':
      return new DocumentError('PASSWORD_REQUIRED', pdfErr.message, { cause: err });
    case 'INVALID_PASSWORD':
      return new DocumentError('INVALID_PASSWORD', pdfErr.message, { cause: err });
    case 'RESOURCE_LIMIT_EXCEEDED':
      return new DocumentError('RESOURCE_LIMIT_EXCEEDED', pdfErr.message, { cause: err });
    case 'UNSUPPORTED_FEATURE':
      return new DocumentError('CAPABILITY_UNSUPPORTED', pdfErr.message, { cause: err });
    case 'INVALID_INPUT':
    case 'CORRUPTED_PDF':
      return new DocumentError('CORRUPTED_INPUT', pdfErr.message, { cause: err });
    default:
      return new DocumentError('ENGINE_PANIC', pdfErr.message, { cause: err });
  }
}

async function defaultBrowserLoader(
  data: Uint8Array,
  password?: string
): Promise<PdfJsLikeDocument> {
  const { openPdfJsDoc } = await import('../../lib/pdfEngine.ts');
  return (await openPdfJsDoc(data, password)) as unknown as PdfJsLikeDocument;
}

export interface WebPdfEngineBridgeOptions {
  loader?: PdfJsDocumentLoader;
  maxConcurrentHandles?: number;
}

/**
 * Browser/Node `PdfEngineBridge` wrapping `src/lib/pdfCore.ts` (and `pdfEngine.ts` in browser).
 * PC-007 upgrades:
 * - Session-scoped page text cache (eliminates full-PDF re-parse per `extractPageText` / `search`).
 * - Password forwarding and bounded `/Encrypt` pre-check.
 * - Handle cap, idempotent `close()`, `SESSION_CLOSED` guard on use-after-close, and cache clearing on `releaseMemory()`.
 * - Chunked base64 encoding for image-to-PDF conversion.
 */
export class WebPdfEngineBridge implements PdfEngineBridge {
  public readonly engineName = 'pdfcraft-web-pdfjs-pdflib';
  private readonly loader: PdfJsDocumentLoader;
  private readonly maxConcurrentHandles: number;
  private readonly docs = new Map<number, HandleEntry>();
  private nextId = 1;

  constructor(options?: WebPdfEngineBridgeOptions) {
    this.loader = options?.loader ?? defaultBrowserLoader;
    this.maxConcurrentHandles = options?.maxConcurrentHandles ?? PDF_LIMITS.maxConcurrentHandles;
  }

  public get openHandleCount(): number {
    return this.docs.size;
  }

  public async open(
    bytes: Uint8Array,
    password?: string,
    token?: CancellationToken
  ): Promise<PdfBridgeOpenInfo> {
    token?.throwIfCancelled();
    if (this.docs.size >= this.maxConcurrentHandles) {
      throw new DocumentError(
        'RESOURCE_LIMIT_EXCEEDED',
        `Maximum concurrent PDF handles (${this.maxConcurrentHandles}) reached. Close unused documents first.`
      );
    }

    try {
      validatePdfBytes(bytes);
    } catch (err) {
      throw mapPdfError(err);
    }

    const encrypted = hasPdfEncryptMarker(bytes);
    let doc: PdfJsLikeDocument | null = null;
    try {
      doc = await this.loader(bytes.slice(), password);
      token?.throwIfCancelled();
      const pageCount = doc.numPages;
      if (pageCount < 0 || pageCount > PDF_LIMITS.maxPagesPerOperation) {
        throw new PdfEngineError(
          'RESOURCE_LIMIT_EXCEEDED',
          `PDF page count (${pageCount}) exceeds the allowed limit.`
        );
      }
      const id = this.nextId++;
      this.docs.set(id, {
        bytes: bytes.slice(),
        pageCount,
        password,
        cachedTexts: null,
        textLoadPromise: null,
      });
      return {
        handleId: id,
        pageCount,
        title: `PDF-${id}`,
        encrypted,
        allowsPrinting: true,
        allowsCopying: true,
        allowsAnnotations: true,
      };
    } catch (err) {
      throw mapPdfError(err);
    } finally {
      if (doc) {
        await doc.destroy().catch(() => undefined);
      }
    }
  }

  public async extractPageText(
    handleId: number,
    pageIndex: number,
    token?: CancellationToken
  ): Promise<string> {
    token?.throwIfCancelled();
    const entry = this.requireDoc(handleId);
    if (pageIndex < 0 || pageIndex >= entry.pageCount) return '';
    const texts = await this.ensureTexts(entry, token);
    return texts[pageIndex] ?? '';
  }

  public async search(
    handleId: number,
    query: string,
    options?: DocumentSearchOptions
  ): Promise<DocumentSearchHit[]> {
    options?.cancellationToken?.throwIfCancelled();
    const entry = this.requireDoc(handleId);
    const trimmed = query.trim();
    if (!trimmed) return [];
    const texts = await this.ensureTexts(entry, options?.cancellationToken);
    const cap = options?.maxHits ?? PDF_LIMITS.maxSearchHits;
    const hits = searchPageTexts(texts, trimmed, cap, options?.cancellationToken);
    return hits.map((h) => ({
      unitIndex: h.page,
      offset: h.matchIndexInPage,
      length: trimmed.length,
      snippet: h.snippet,
    }));
  }

  public async applyEdit(
    _handleId: number,
    operation: DocumentEditOperation,
    token?: CancellationToken
  ): Promise<{ bytes: Uint8Array; pageCount: number; description: string }> {
    token?.throwIfCancelled();
    throw new DocumentError(
      'CAPABILITY_UNSUPPORTED',
      `Web bridge edit "${operation.type}" should execute through exportPdfWithAnnotations / applyOrganizePlan.`
    );
  }

  public async save(handleId: number, token?: CancellationToken): Promise<Uint8Array> {
    token?.throwIfCancelled();
    return this.requireDoc(handleId).bytes.slice();
  }

  public releaseMemory(handleId: number): void {
    const entry = this.docs.get(handleId);
    if (!entry) return;
    entry.cachedTexts = null;
    entry.textLoadPromise = null;
  }

  public async close(handleId: number): Promise<void> {
    const entry = this.docs.get(handleId);
    if (!entry) return;
    entry.cachedTexts = null;
    entry.textLoadPromise = null;
    entry.bytes = new Uint8Array(0);
    entry.password = undefined;
    this.docs.delete(handleId);
  }

  public async closeAll(): Promise<void> {
    const ids = Array.from(this.docs.keys());
    for (const id of ids) {
      await this.close(id);
    }
  }

  private async ensureTexts(entry: HandleEntry, token?: CancellationToken): Promise<string[]> {
    token?.throwIfCancelled();
    if (entry.cachedTexts) return entry.cachedTexts;
    if (entry.textLoadPromise) {
      const texts = await entry.textLoadPromise;
      token?.throwIfCancelled();
      return texts;
    }

    const load = (async () => {
      let doc: PdfJsLikeDocument | null = null;
      try {
        doc = await this.loader(entry.bytes.slice(), entry.password);
        const texts = await extractAllPageTexts(doc, token);
        entry.cachedTexts = texts;
        return texts;
      } catch (err) {
        throw mapPdfError(err);
      } finally {
        entry.textLoadPromise = null;
        if (doc) {
          await doc.destroy().catch(() => undefined);
        }
      }
    })();

    entry.textLoadPromise = load;
    return load;
  }

  private requireDoc(handleId: number): HandleEntry {
    const doc = this.docs.get(handleId);
    if (!doc) {
      throw new DocumentError('SESSION_CLOSED', `Unknown or closed PDF handle ${handleId}.`);
    }
    return doc;
  }
}

export const webTextToPdfConverter: TextToPdfConverter = async (title, plainText, token) => {
  token?.throwIfCancelled();
  try {
    const bytes = await createPdfFromTextCore(title, plainText, token);
    const { PDFDocument } = await import('pdf-lib');
    const parsed = await PDFDocument.load(bytes, { ignoreEncryption: true });
    return { bytes, pageCount: parsed.getPageCount() };
  } catch (err) {
    throw mapPdfError(err);
  }
};

export const webImageToPdfConverter: ImageToPdfConverter = async (bytes, format, _title, token) => {
  token?.throwIfCancelled();
  if (format === 'webp') {
    throw new DocumentError(
      'CAPABILITY_UNSUPPORTED',
      'WebP-to-PDF conversion requires raster decoding support on the host runtime; convert to PNG or JPEG first.'
    );
  }
  const { createPdfFromImages, getPdfPageCount } = await import('../../lib/pdfEngine.ts');
  const mime = format === 'jpg' ? 'image/jpeg' : 'image/png';
  const dataUrl = `data:${mime};base64,${bytesToBase64Chunked(bytes)}`;
  const pdfBytes = await createPdfFromImages([dataUrl], token);
  const pageCount = await getPdfPageCount(pdfBytes);
  return { bytes: pdfBytes, pageCount };
};
