/**
 * PC-019: Thin Browser Canvas Bridge for On-Device Document Scanning.
 *
 * Converts between File / Data URL / HTMLVideoElement and pure PixelBuffer
 * values with EXIF orientation awareness and safe max-dimension capping.
 */

import {
  MAX_SCAN_DIMENSION,
  type PixelBuffer,
} from './imageProcessing.ts';
import {
  SCAN_QUALITY_JPEG,
  SCAN_QUALITY_MAX_DIM,
  type ScanQualityPreset,
} from './scannerModel.ts';

function readFileAsDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === 'string') resolve(reader.result);
      else reject(new Error(`Could not read "${file.name}".`));
    };
    reader.onerror = () => reject(new Error(`Failed to read "${file.name}".`));
    reader.readAsDataURL(file);
  });
}

function loadHtmlImage(src: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error('Could not decode image file.'));
    img.src = src;
  });
}

function drawSourceToPixelBuffer(
  source: CanvasImageSource,
  rawW: number,
  rawH: number,
  maxDim: number
): PixelBuffer {
  const safeW = Math.max(1, rawW);
  const safeH = Math.max(1, rawH);
  const longest = Math.max(safeW, safeH);
  const scale = longest > maxDim ? maxDim / longest : 1;
  const w = Math.max(1, Math.round(safeW * scale));
  const h = Math.max(1, Math.round(safeH * scale));

  const canvas = document.createElement('canvas');
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  if (!ctx) throw new Error('2D canvas context is unavailable on this device.');

  ctx.fillStyle = '#ffffff';
  ctx.fillRect(0, 0, w, h);
  ctx.drawImage(source, 0, 0, w, h);
  const imgData = ctx.getImageData(0, 0, w, h);
  return { data: new Uint8ClampedArray(imgData.data), width: w, height: h };
}

export function pixelBufferToDataUrl(
  buf: PixelBuffer,
  options?: { format?: 'image/jpeg' | 'image/png'; quality?: number }
): string {
  const canvas = document.createElement('canvas');
  canvas.width = buf.width;
  canvas.height = buf.height;
  const ctx = canvas.getContext('2d');
  if (!ctx) throw new Error('2D canvas context is unavailable on this device.');
  const imgData = new ImageData(new Uint8ClampedArray(buf.data), buf.width, buf.height);
  ctx.putImageData(imgData, 0, 0);
  const format = options?.format ?? 'image/jpeg';
  return format === 'image/png'
    ? canvas.toDataURL('image/png')
    : canvas.toDataURL('image/jpeg', options?.quality ?? 0.86);
}

/**
 * Loads an image File safely with EXIF orientation support when available,
 * capped to `maxDim` so mobile devices do not hit OOM limits.
 */
export async function fileToPixelBuffer(
  file: File,
  maxDim = MAX_SCAN_DIMENSION
): Promise<{ buffer: PixelBuffer; sourceDataUrl: string }> {
  if (!file.type.startsWith('image/') && !/\.(jpe?g|png|webp|bmp)$/i.test(file.name)) {
    throw new Error(`"${file.name}" is not a supported image format (JPEG, PNG, or WebP).`);
  }
  if (file.size === 0) {
    throw new Error(`"${file.name}" is empty (0 bytes).`);
  }

  let buffer: PixelBuffer;
  if (typeof createImageBitmap === 'function') {
    try {
      const bitmap = await createImageBitmap(file, { imageOrientation: 'from-image' });
      try {
        buffer = drawSourceToPixelBuffer(bitmap, bitmap.width, bitmap.height, maxDim);
      } finally {
        bitmap.close();
      }
      const sourceDataUrl = pixelBufferToDataUrl(buffer, { format: 'image/jpeg', quality: 0.9 });
      return { buffer, sourceDataUrl };
    } catch {
      // Fall back to DataURL + HTMLImageElement on browsers without orientation option.
    }
  }

  const rawUrl = await readFileAsDataUrl(file);
  const img = await loadHtmlImage(rawUrl);
  buffer = drawSourceToPixelBuffer(img, img.naturalWidth || img.width, img.naturalHeight || img.height, maxDim);
  const sourceDataUrl = pixelBufferToDataUrl(buffer, { format: 'image/jpeg', quality: 0.9 });
  return { buffer, sourceDataUrl };
}

export async function dataUrlToPixelBuffer(
  dataUrl: string,
  maxDim = MAX_SCAN_DIMENSION
): Promise<PixelBuffer> {
  const img = await loadHtmlImage(dataUrl);
  return drawSourceToPixelBuffer(img, img.naturalWidth || img.width, img.naturalHeight || img.height, maxDim);
}

export function captureVideoFrame(
  video: HTMLVideoElement,
  maxDim = MAX_SCAN_DIMENSION
): { buffer: PixelBuffer; sourceDataUrl: string } | null {
  if (!video || !video.videoWidth || !video.videoHeight) return null;
  const buffer = drawSourceToPixelBuffer(video, video.videoWidth, video.videoHeight, maxDim);
  const sourceDataUrl = pixelBufferToDataUrl(buffer, { format: 'image/jpeg', quality: 0.9 });
  return { buffer, sourceDataUrl };
}

export function getQualitySettings(quality: ScanQualityPreset): {
  jpegQuality: number;
  maxDim: number;
} {
  return {
    jpegQuality: SCAN_QUALITY_JPEG[quality],
    maxDim: SCAN_QUALITY_MAX_DIM[quality],
  };
}
