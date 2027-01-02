/**
 * Browser-only bridges connecting PdfCraft's pdf.js renderer and HTML5 canvas
 * transcoder to the pure PC-017 universal conversion pipeline.
 */

import { extractPdfTexts, openPdfJsDoc } from '../lib/pdfEngine';
import { clampCanvasDimensions } from '../lib/pdfCore';
import type { ConversionPipelineBridges } from './conversionPipeline';

function releaseCanvas(canvas: HTMLCanvasElement): void {
  canvas.width = 0;
  canvas.height = 0;
}

async function transcodeImageInBrowser(params: {
  bytes: Uint8Array;
  sourceFormat: 'jpg' | 'png' | 'webp';
  targetFormat: 'jpg' | 'png' | 'webp';
  quality: number;
  maxDimensionPx: number;
}): Promise<Uint8Array> {
  const mimeIn =
    params.sourceFormat === 'jpg'
      ? 'image/jpeg'
      : params.sourceFormat === 'png'
        ? 'image/png'
        : 'image/webp';
  const mimeOut =
    params.targetFormat === 'jpg'
      ? 'image/jpeg'
      : params.targetFormat === 'png'
        ? 'image/png'
        : 'image/webp';

  const copy = new Uint8Array(params.bytes.byteLength);
  copy.set(params.bytes);
  const blob = new Blob([copy], { type: mimeIn });
  const bitmap = await createImageBitmap(blob);
  try {
    const scale = Math.min(
      1,
      params.maxDimensionPx / Math.max(1, bitmap.width, bitmap.height)
    );
    const w = Math.max(1, Math.round(bitmap.width * scale));
    const h = Math.max(1, Math.round(bitmap.height * scale));
    const canvas = document.createElement('canvas');
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext('2d');
    if (!ctx) throw new Error('Canvas 2D context unavailable.');
    if (params.targetFormat === 'jpg') {
      ctx.fillStyle = '#FFFFFF';
      ctx.fillRect(0, 0, w, h);
    }
    ctx.drawImage(bitmap, 0, 0, w, h);
    const outBlob = await new Promise<Blob>((resolve, reject) => {
      canvas.toBlob(
        (b) => (b ? resolve(b) : reject(new Error(`Could not encode ${params.targetFormat.toUpperCase()}.`))),
        mimeOut,
        params.targetFormat === 'png' ? undefined : params.quality
      );
    });
    const out = new Uint8Array(await outBlob.arrayBuffer());
    releaseCanvas(canvas);
    return out;
  } finally {
    bitmap.close();
  }
}

export function createBrowserConversionBridges(): ConversionPipelineBridges {
  return {
    pdfTextExtractor: extractPdfTexts,
    async pdfPageRenderer({ pdfBytes, pageIndices, targetFormat, quality, scale, cancellationToken, onProgress }) {
      const mime =
        targetFormat === 'jpg'
          ? 'image/jpeg'
          : targetFormat === 'webp'
            ? 'image/webp'
            : 'image/png';
      const doc = await openPdfJsDoc(pdfBytes);
      const results: Array<{ pageIndex: number; bytes: Uint8Array }> = [];
      try {
        for (let i = 0; i < pageIndices.length; i++) {
          cancellationToken?.throwIfCancelled();
          const pageIndex = pageIndices[i]!;
          onProgress?.({
            fraction: 0.2 + ((i + 0.5) / Math.max(1, pageIndices.length)) * 0.65,
            stage: `Rendering page ${pageIndex + 1} (${i + 1}/${pageIndices.length})`,
          });
          const page = await doc.getPage(pageIndex + 1);
          const canvas = document.createElement('canvas');
          try {
            const rawVp = page.getViewport({ scale });
            const dims = clampCanvasDimensions(rawVp.width, rawVp.height);
            const vp = page.getViewport({ scale: scale * dims.clampedScaleFactor });
            canvas.width = dims.width;
            canvas.height = dims.height;
            const ctx = canvas.getContext('2d');
            if (ctx) {
              ctx.fillStyle = '#ffffff';
              ctx.fillRect(0, 0, canvas.width, canvas.height);
              await page.render({ canvasContext: ctx, viewport: vp }).promise;
            }
            const blob = await new Promise<Blob>((resolve, reject) => {
              canvas.toBlob(
                (b) => (b ? resolve(b) : reject(new Error(`Failed to encode ${targetFormat.toUpperCase()}.`))),
                mime,
                targetFormat === 'png' ? undefined : quality
              );
            });
            results.push({ pageIndex, bytes: new Uint8Array(await blob.arrayBuffer()) });
          } finally {
            releaseCanvas(canvas);
            page.cleanup();
          }
        }
        return results;
      } finally {
        await doc.destroy();
      }
    },
    imageTranscoder: transcodeImageInBrowser,
  };
}
