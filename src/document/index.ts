export * from './types.ts';
export * from './capabilities.ts';
export * from './runtime.ts';
export * from './registry.ts';
export * from './adapters/pdfAdapter.ts';
export * from './adapters/textAdapter.ts';
export * from './adapters/officeAdapter.ts';
export * from './adapters/imageAdapter.ts';
export * from './adapters/extendedAdapter.ts';
export * from './workspaceRouter.ts';
export * from './conversionQueue.ts';
export * from './documentCompare.ts';

import { ExtendedDocumentAdapter } from './adapters/extendedAdapter.ts';
import { ImageDocumentAdapter, type ImageToPdfConverter } from './adapters/imageAdapter.ts';
import { OfficeDocumentAdapter } from './adapters/officeAdapter.ts';
import { PdfDocumentAdapter, type PdfEngineBridge } from './adapters/pdfAdapter.ts';
import { TextDocumentAdapter, type TextToPdfConverter } from './adapters/textAdapter.ts';
import { DocumentAdapterRegistry } from './registry.ts';

export interface CreateRegistryOptions {
  readonly pdfBridge: PdfEngineBridge;
  readonly textToPdf?: TextToPdfConverter;
  readonly imageToPdf?: ImageToPdfConverter;
}

/**
 * Wires the complete unified document adapter registry for all 19 supported formats:
 * PDF, DOCX, XLSX, PPTX, RTF, ODT, ODS, ODP, EPUB, TXT, CSV, TSV, Markdown, HTML, XML, JSON, JPG, PNG, WebP.
 */
export function createDocumentAdapterRegistry(options: CreateRegistryOptions): DocumentAdapterRegistry {
  return new DocumentAdapterRegistry()
    .register(new PdfDocumentAdapter(options.pdfBridge))
    .register(new OfficeDocumentAdapter())
    .register(new ExtendedDocumentAdapter())
    .register(new TextDocumentAdapter(options.textToPdf))
    .register(new ImageDocumentAdapter(options.imageToPdf));
}
