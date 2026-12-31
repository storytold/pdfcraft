import {
  createPdfFromImages,
  createPdfFromText,
  extractPdfTexts,
  getPdfPageCount,
  searchPdfText,
} from '../../lib/pdfEngine.ts';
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

/**
 * Browser/web `PdfEngineBridge` wrapping the existing `src/lib/pdfEngine.ts`.
 * On Android/desktop targets, this slot is backed by Rust `MobileSession` via UniFFI.
 */
export class WebPdfEngineBridge implements PdfEngineBridge {
  public readonly engineName = 'pdfcraft-web-pdfjs-pdflib';
  private readonly docs = new Map<number, Uint8Array>();
  private nextId = 1;

  public async open(
    bytes: Uint8Array,
    _password?: string,
    token?: CancellationToken
  ): Promise<PdfBridgeOpenInfo> {
    token?.throwIfCancelled();
    const pageCount = await getPdfPageCount(bytes);
    const id = this.nextId++;
    this.docs.set(id, bytes.slice());
    return {
      handleId: id,
      pageCount,
      title: `PDF-${id}`,
      encrypted: false,
      allowsPrinting: true,
      allowsCopying: true,
      allowsAnnotations: true,
    };
  }

  public async extractPageText(
    handleId: number,
    pageIndex: number,
    token?: CancellationToken
  ): Promise<string> {
    token?.throwIfCancelled();
    const bytes = this.requireDoc(handleId);
    const texts = await extractPdfTexts(bytes);
    return texts[pageIndex] ?? '';
  }

  public async search(
    handleId: number,
    query: string,
    options?: DocumentSearchOptions
  ): Promise<DocumentSearchHit[]> {
    options?.cancellationToken?.throwIfCancelled();
    const bytes = this.requireDoc(handleId);
    const hits = await searchPdfText(bytes, query);
    return hits.map((h) => ({
      unitIndex: h.page,
      offset: h.matchIndexInPage,
      length: query.trim().length,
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
    return this.requireDoc(handleId).slice();
  }

  public releaseMemory(_handleId: number): void {
    // pdfjs documents are destroyed after each call in pdfEngine.ts.
  }

  public async close(handleId: number): Promise<void> {
    this.docs.delete(handleId);
  }

  private requireDoc(handleId: number): Uint8Array {
    const doc = this.docs.get(handleId);
    if (!doc) {
      throw new DocumentError('SESSION_CLOSED', `Unknown PDF handle ${handleId}.`);
    }
    return doc;
  }
}

export const webTextToPdfConverter: TextToPdfConverter = async (title, plainText, token) => {
  token?.throwIfCancelled();
  const bytes = await createPdfFromText(title, plainText);
  const pageCount = await getPdfPageCount(bytes);
  return { bytes, pageCount };
};

export const webImageToPdfConverter: ImageToPdfConverter = async (bytes, format, _title, token) => {
  token?.throwIfCancelled();
  if (format === 'webp') {
    throw new DocumentError(
      'CAPABILITY_UNSUPPORTED',
      'WebP-to-PDF conversion requires raster decoding support on the host runtime; convert to PNG or JPEG first.'
    );
  }
  const mime = format === 'jpg' ? 'image/jpeg' : 'image/png';
  let binary = '';
  for (let i = 0; i < bytes.length; i++) {
    binary += String.fromCharCode(bytes[i]);
  }
  const dataUrl = `data:${mime};base64,${btoa(binary)}`;
  const pdfBytes = await createPdfFromImages([dataUrl]);
  const pageCount = await getPdfPageCount(pdfBytes);
  return { bytes: pdfBytes, pageCount };
};
