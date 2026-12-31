/**
 * PC-007 PDF Engine Benchmark Harness
 *
 * Measures REAL performance and memory behavior of the runnable web PDF engine
 * in Node.js/Bun using deterministic synthetic PDF fixtures.
 *
 * Modes:
 *   bun run tests/pdfEngineBenchmark.ts --mode=baseline
 *   bun run tests/pdfEngineBenchmark.ts --mode=upgraded
 *
 * NOTE: This benchmarks the runnable TypeScript/pdfjs-dist/pdf-lib engine present
 * in this sandbox. Upstream Rust engine benchmarks (`cargo bench`) are NOT RUNNABLE
 * here because `crates/*` and `rustc`/`cargo` are absent.
 */
import * as pdfjsLib from 'pdfjs-dist/legacy/build/pdf.mjs';
import { PDFDocument, StandardFonts, rgb } from 'pdf-lib';
import { performance } from 'node:perf_hooks';

const mode = process.argv.find((a) => a.startsWith('--mode='))?.split('=')[1] ?? 'baseline';

async function buildTextFixturePdf(pageCount: number, linesPerPage: number): Promise<Uint8Array> {
  const doc = await PDFDocument.create();
  const font = await doc.embedFont(StandardFonts.Helvetica);
  for (let p = 0; p < pageCount; p++) {
    const page = doc.addPage([612, 792]);
    let y = 740;
    for (let l = 0; l < linesPerPage; l++) {
      const marker = l === 5 && p % 10 === 0 ? 'MILESTONE_ALPHA_NEEDLE' : 'payload';
      page.drawText(`Page ${p + 1} line ${l + 1} — PdfCraft benchmark ${marker} record ${p * 100 + l}`, {
        x: 48,
        y,
        size: 10,
        font,
        color: rgb(0.1, 0.1, 0.1),
      });
      y -= 14;
      if (y < 48) break;
    }
  }
  return doc.save();
}

function mb(bytes: number): string {
  return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
}

function baselineBytesToBase64(bytes: Uint8Array): string {
  let binary = '';
  for (let i = 0; i < bytes.length; i++) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary);
}

async function runBaseline(largePdf: Uint8Array, pageCount: number, sampleImage: Uint8Array) {
  console.log(`\n=== PC-007 Benchmark Mode: BASELINE (${pageCount}-page PDF, ${largePdf.byteLength} bytes) ===`);

  // 1. Repeated per-page text extraction (mirrors old WebPdfEngineBridge.extractPageText re-opening ALL pages per call)
  const samplePages = 8;
  const t0 = performance.now();
  let totalChars = 0;
  for (let idx = 0; idx < samplePages; idx++) {
    const doc = await pdfjsLib.getDocument({ data: largePdf.slice(), verbosity: 0 }).promise;
    try {
      for (let i = 1; i <= doc.numPages; i++) {
        const page = await doc.getPage(i);
        const tc = await page.getTextContent();
        if (i - 1 === idx) {
          totalChars += tc.items.map((it) => ('str' in it ? it.str : '')).join(' ').length;
        }
        page.cleanup();
      }
    } finally {
      await doc.destroy();
    }
  }
  const t1 = performance.now();
  console.log(`1. Bridge extractPageText x${samplePages} (uncached full re-parse): ${(t1 - t0).toFixed(1)} ms (chars=${totalChars})`);

  // 2. Repeated full-document search (re-parses entire PDF per query)
  const queries = ['MILESTONE_ALPHA_NEEDLE', 'Page 25', 'record 405'];
  const t2 = performance.now();
  let hits = 0;
  for (const q of queries) {
    const doc = await pdfjsLib.getDocument({ data: largePdf.slice(), verbosity: 0 }).promise;
    try {
      const ql = q.toLowerCase();
      for (let i = 1; i <= doc.numPages; i++) {
        const page = await doc.getPage(i);
        const tc = await page.getTextContent();
        const text = tc.items.map((it) => ('str' in it ? it.str : '')).join(' ').toLowerCase();
        if (text.includes(ql)) hits++;
        page.cleanup();
      }
    } finally {
      await doc.destroy();
    }
  }
  const t3 = performance.now();
  console.log(`2. Repeated search x${queries.length} queries (uncached): ${(t3 - t2).toFixed(1)} ms (hits=${hits})`);

  // 3. Unbounded undo stack memory footprint (30 edits cloning full PDF)
  const undoStack: Uint8Array[] = [];
  for (let i = 0; i < 30; i++) {
    undoStack.push(largePdf.slice());
  }
  const undoBytes = undoStack.reduce((sum, b) => sum + b.byteLength, 0);
  console.log(`3. Undo stack (30 edits, unbounded): ${undoStack.length} snapshots, ${mb(undoBytes)} retained`);

  // 4. Byte-by-byte base64 encoding for 1 MiB image payload
  const t4 = performance.now();
  let b64Len = 0;
  for (let i = 0; i < 5; i++) {
    b64Len = baselineBytesToBase64(sampleImage).length;
  }
  const t5 = performance.now();
  console.log(`4. Base64 encode 1 MiB x5 (byte-by-byte): ${(t5 - t4).toFixed(1)} ms (len=${b64Len})`);

  // 5. Combine 3x 60-page PDFs (page count & duration)
  const t6 = performance.now();
  const combined = await PDFDocument.create();
  for (let k = 0; k < 3; k++) {
    const src = await PDFDocument.load(largePdf, { ignoreEncryption: true });
    const copied = await combined.copyPages(src, src.getPageIndices());
    copied.forEach((p) => combined.addPage(p));
  }
  const outCombined = await combined.save();
  const t7 = performance.now();
  console.log(`5. Combine 3x${pageCount}p (${combined.getPageCount()}p out, ${outCombined.byteLength} bytes): ${(t7 - t6).toFixed(1)} ms`);
}

async function runUpgraded(largePdf: Uint8Array, pageCount: number, sampleImage: Uint8Array) {
  const { bytesToBase64Chunked } = await import('../src/lib/pdfCore.ts');
  const { WebPdfEngineBridge } = await import('../src/document/bridges/webPdfBridge.ts');
  const { PdfDocumentAdapter } = await import('../src/document/adapters/pdfAdapter.ts');
  const { InMemoryDocumentSource } = await import('../src/document/runtime.ts');

  console.log(`\n=== PC-007 Benchmark Mode: UPGRADED (${pageCount}-page PDF, ${largePdf.byteLength} bytes) ===`);

  const bridge = new WebPdfEngineBridge({
    loader: (data, password) =>
      pdfjsLib.getDocument({ data, password, verbosity: 0 }).promise,
  });
  const info = await bridge.open(largePdf);

  // 1. Cached per-session text extraction
  const samplePages = 8;
  const t0 = performance.now();
  let totalChars = 0;
  for (let idx = 0; idx < samplePages; idx++) {
    totalChars += (await bridge.extractPageText(info.handleId, idx)).length;
  }
  const t1 = performance.now();
  console.log(`1. Bridge extractPageText x${samplePages} (session-cached): ${(t1 - t0).toFixed(1)} ms (chars=${totalChars})`);

  // 2. Cached repeated search
  const queries = ['MILESTONE_ALPHA_NEEDLE', 'Page 25', 'record 405'];
  const t2 = performance.now();
  let hits = 0;
  for (const q of queries) {
    const res = await bridge.search(info.handleId, q);
    if (res.length > 0) hits += new Set(res.map((r) => r.unitIndex)).size;
  }
  const t3 = performance.now();
  console.log(`2. Repeated search x${queries.length} queries (cached): ${(t3 - t2).toFixed(1)} ms (hits=${hits})`);

  await bridge.close(info.handleId);

  // 3. Bounded undo stack memory footprint (30 edits via PdfDocumentSession with byte cap)
  const fakeBridge = {
    engineName: 'bench-fake',
    async open() {
      return {
        handleId: 1,
        pageCount,
        title: 'Bench',
        encrypted: false,
        allowsPrinting: true,
        allowsCopying: true,
        allowsAnnotations: true,
      };
    },
    async extractPageText() {
      return '';
    },
    async search() {
      return [];
    },
    async applyEdit() {
      return { bytes: largePdf, pageCount, description: 'noop edit' };
    },
    async save() {
      return largePdf;
    },
    releaseMemory() {},
    async close() {},
  };
  const adapter = new PdfDocumentAdapter(fakeBridge);
  const src = new InMemoryDocumentSource({
    id: 'bench-1',
    displayName: 'bench.pdf',
    bytes: largePdf,
    mimeTypeHint: 'application/pdf',
  });
  const session = await adapter.open(src);
  for (let i = 0; i < 30; i++) {
    await session.editor!.apply({ type: 'rotate_page', pageIndex: 0, degrees: 90 });
  }
  const retained = (session as unknown as { getRetainedUndoBytes?: () => number }).getRetainedUndoBytes?.() ?? -1;
  const depth = (session as unknown as { getUndoDepth?: () => number }).getUndoDepth?.() ?? -1;
  console.log(`3. Undo stack (30 edits, bounded): ${depth} snapshots, ${mb(retained)} retained`);
  await session.close();

  // 4. Chunked base64 encoding for 1 MiB image payload
  const t4 = performance.now();
  let b64Len = 0;
  for (let i = 0; i < 5; i++) {
    b64Len = bytesToBase64Chunked(sampleImage).length;
  }
  const t5 = performance.now();
  console.log(`4. Base64 encode 1 MiB x5 (chunked): ${(t5 - t4).toFixed(1)} ms (len=${b64Len})`);

  // 5. Combine 3x 60-page PDFs via hardened combinePdfs (with input check)
  const { combinePdfsCore } = await import('../src/lib/pdfCore.ts');
  const t6 = performance.now();
  const outCombined = await combinePdfsCore([largePdf, largePdf, largePdf]);
  const t7 = performance.now();
  console.log(`5. Combine 3x${pageCount}p (${outCombined.byteLength} bytes): ${(t7 - t6).toFixed(1)} ms`);
}

const pageCount = 60;
const largePdf = await buildTextFixturePdf(pageCount, 36);
const sampleImage = new Uint8Array(1024 * 1024);
for (let i = 0; i < sampleImage.length; i++) sampleImage[i] = i & 0xff;

if (mode === 'upgraded') {
  await runUpgraded(largePdf, pageCount, sampleImage);
} else {
  await runBaseline(largePdf, pageCount, sampleImage);
}
