/**
 * PC-028 Real Performance & Memory Benchmark Harness (Web/TS Engine)
 *
 * Measures REAL timings, memory usage, and output sizes in this sandbox.
 * Native Android/Rust metrics (ARM64/x86_64 `.so`, llama.cpp tok/s, battery mAh)
 * are explicitly reported as NOT RUNNABLE here — never fabricated.
 */
import * as pdfjsLib from 'pdfjs-dist/legacy/build/pdf.mjs';
import { PDFDocument, StandardFonts, rgb } from 'pdf-lib';
import { performance } from 'node:perf_hooks';
import { createStarterDocx, makeTable } from '../src/docx/docxModel.ts';
import { exportDocxToPdf, parseDocxBytes, serializeDocxBytes } from '../src/docx/docxCodec.ts';
import { createStarterWorkbook } from '../src/xlsx/xlsxModel.ts';
import { parseXlsxBytes, serializeXlsxBytes } from '../src/xlsx/xlsxCodec.ts';
import { exportXlsxToPdf } from '../src/xlsx/xlsxPdfExport.ts';
import { createStarterPresentation } from '../src/pptx/pptxModel.ts';
import { parsePptxBytes, serializePptxBytes } from '../src/pptx/pptxCodec.ts';
import { exportPptxToPdf } from '../src/pptx/pptxPdfExport.ts';
import { chunkDocumentSections, retrieveHybridChunks } from '../src/ai/localRag.ts';
import { buildIsolatedPromptEnvelope } from '../src/ai/promptGuard.ts';
import { encryptPdfWithPassword } from '../src/security/pdfCryptoCore.ts';

function mb(bytes: number): string {
  return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
}

async function buildLargePdf(pages: number): Promise<Uint8Array> {
  const doc = await PDFDocument.create();
  const font = await doc.embedFont(StandardFonts.Helvetica);
  for (let i = 0; i < pages; i++) {
    const p = doc.addPage([612, 792]);
    for (let l = 0; l < 32; l++) {
      p.drawText(`Page ${i + 1} Line ${l + 1} — PdfCraft PC-028 QA Benchmark fixture content payload.`, {
        x: 48,
        y: 740 - l * 18,
        size: 10,
        font,
        color: rgb(0.12, 0.14, 0.18),
      });
    }
  }
  return doc.save();
}

async function main() {
  const results: Record<string, unknown> = {
    runtime: `Bun ${typeof Bun !== 'undefined' ? Bun.version : 'unknown'} / Node ${process.version}`,
    platform: `${process.platform}/${process.arch}`,
    nativeMetricsNote: 'Native Android ARM64/x86_64 startup, llama.cpp tok/s, and battery mAh are NOT RUNNABLE in this container.',
  };

  let peakRss = process.memoryUsage().rss;
  let peakHeap = process.memoryUsage().heapUsed;
  const trackMem = () => {
    const m = process.memoryUsage();
    if (m.rss > peakRss) peakRss = m.rss;
    if (m.heapUsed > peakHeap) peakHeap = m.heapUsed;
  };

  // 1. Complex 50-page PDF create, open & text extract latency
  const tPdfBuild0 = performance.now();
  const pdf50 = await buildLargePdf(50);
  const tPdfBuild1 = performance.now();
  trackMem();

  const tPdfOpen0 = performance.now();
  const pdfDoc = await pdfjsLib.getDocument({ data: pdf50.slice(), verbosity: 0 }).promise;
  const tPdfOpen1 = performance.now();

  const pageLatencies: number[] = [];
  for (let i = 1; i <= 10; i++) {
    const tp0 = performance.now();
    const page = await pdfDoc.getPage(i);
    await page.getTextContent();
    page.cleanup();
    pageLatencies.push(performance.now() - tp0);
  }
  await pdfDoc.destroy();
  trackMem();
  const avgPageExtractMs = pageLatencies.reduce((a, b) => a + b, 0) / pageLatencies.length;

  // 2. DOCX serialize, open & convert to PDF
  const docx = createStarterDocx('report', 'Bench Report');
  for (let i = 0; i < 4; i++) {
    docx.blocks.push(
      makeTable([
        ['Quarter', 'Revenue', 'Margin'],
        [`Q${i + 1}`, `${(i + 1) * 120}k`, '24%'],
        ['Target', `${(i + 1) * 115}k`, '22%'],
      ])
    );
  }
  const docxBytes = await serializeDocxBytes(docx);
  const tDocxOpen0 = performance.now();
  const parsedDocx = await parseDocxBytes(docxBytes);
  const tDocxOpen1 = performance.now();
  const tDocxConv0 = performance.now();
  const docxPdf = await exportDocxToPdf(parsedDocx);
  const tDocxConv1 = performance.now();
  trackMem();

  // 3. XLSX serialize, open & convert to PDF
  const wb = createStarterWorkbook('budget', 'Bench Workbook');
  const xlsxBytes = await serializeXlsxBytes(wb);
  const tXlsxOpen0 = performance.now();
  const parsedXlsx = await parseXlsxBytes(xlsxBytes);
  const tXlsxOpen1 = performance.now();
  const tXlsxConv0 = performance.now();
  const xlsxPdf = await exportXlsxToPdf(parsedXlsx);
  const tXlsxConv1 = performance.now();
  trackMem();

  // 4. PPTX serialize, open & convert to PDF
  const pres = createStarterPresentation('pitch', 'Bench Deck');
  const pptxBytes = await serializePptxBytes(pres);
  const tPptxOpen0 = performance.now();
  const parsedPptx = await parsePptxBytes(pptxBytes);
  const tPptxOpen1 = performance.now();
  const tPptxConv0 = performance.now();
  const pptxPdf = await exportPptxToPdf(parsedPptx, { includeNotes: true });
  const tPptxConv1 = performance.now();
  trackMem();

  // 5. Encrypted PDF (.pcvault) PBKDF2-200k + AES-256-GCM latency
  const tEnc0 = performance.now();
  const { vaultBytes } = await encryptPdfWithPassword(pdf50, 'BenchStrong!2027', {
    originalName: 'bench50.pdf',
  });
  const tEnc1 = performance.now();
  trackMem();

  // 6. Local RAG chunking, retrieval & prompt-guard framing latency
  const sampleText = Array.from({ length: 120 }, (_, i) => `Section ${i + 1}: Offline AI privacy verification and budget milestone ${i * 10}.`).join('\n');
  const tRag0 = performance.now();
  const chunks = chunkDocumentSections([
    {
      documentKey: 'bench-doc',
      documentName: 'bench.pdf',
      format: 'pdf',
      location: 'Page 1',
      text: sampleText,
    },
  ]);
  const hits = retrieveHybridChunks({
    query: 'budget milestone privacy',
    chunks,
    allowedDocumentKey: 'bench-doc',
    topK: 6,
  });
  buildIsolatedPromptEnvelope({
    systemInstruction: 'Answer strictly from context.',
    userQuery: 'Summarize milestones.',
    chunks: hits.map((s, idx) => ({
      refId: `S${idx + 1}`,
      location: s.chunk.location,
      text: s.chunk.text,
    })),
  });
  const tRag1 = performance.now();
  trackMem();

  results.pdf50 = {
    sizeBytes: pdf50.byteLength,
    buildMs: Number((tPdfBuild1 - tPdfBuild0).toFixed(2)),
    openMs: Number((tPdfOpen1 - tPdfOpen0).toFixed(2)),
    avgPageTextExtractMs: Number(avgPageExtractMs.toFixed(2)),
    encryptVaultMs: Number((tEnc1 - tEnc0).toFixed(2)),
    vaultSizeBytes: vaultBytes.byteLength,
  };
  results.docx = {
    sizeBytes: docxBytes.byteLength,
    openMs: Number((tDocxOpen1 - tDocxOpen0).toFixed(2)),
    toPdfMs: Number((tDocxConv1 - tDocxConv0).toFixed(2)),
    pdfSizeBytes: docxPdf.byteLength,
  };
  results.xlsx = {
    sizeBytes: xlsxBytes.byteLength,
    openMs: Number((tXlsxOpen1 - tXlsxOpen0).toFixed(2)),
    toPdfMs: Number((tXlsxConv1 - tXlsxConv0).toFixed(2)),
    pdfSizeBytes: xlsxPdf.byteLength,
  };
  results.pptx = {
    sizeBytes: pptxBytes.byteLength,
    openMs: Number((tPptxOpen1 - tPptxOpen0).toFixed(2)),
    toPdfMs: Number((tPptxConv1 - tPptxConv0).toFixed(2)),
    pdfSizeBytes: pptxPdf.bytes.byteLength,
  };
  results.offlineAiRagAndGuard = {
    chunksIndexed: chunks.length,
    selectedChunks: hits.length,
    chunkRetrieveFrameMs: Number((tRag1 - tRag0).toFixed(2)),
    nativeLlmTokensPerSec: 'NOT RUNNABLE (no native llama.cpp/GGUF runtime in this container)',
  };
  results.memory = {
    peakRssMiB: mb(peakRss),
    peakHeapMiB: mb(peakHeap),
  };

  console.log(JSON.stringify(results, null, 2));
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
