/**
 * PC-012 Reproducible Benchmark Harness for isolated Office engine prototypes.
 * Run with: `bun run prototypes/office-engines/benchmark.ts`
 *
 * NOTE: Measures the pure-TypeScript/Bun OPC+XML PoC prototypes + `pdf-lib` PDF export.
 * It does NOT measure native Android/Rust (`cargo bench`, ARM64 cold start, or APK size),
 * which must be executed on a Rust/Android CI host.
 */

import { performance } from 'node:perf_hooks';
import {
  buildDocxBytes,
  createSyntheticDocxFixture,
  extractDocxText,
  parseDocxBytes,
  renderDocxPreviewPdf,
  saveDocxSafeRoundTrip,
} from './docxPrototype';
import {
  buildPptxBytes,
  createSyntheticPptxFixture,
  parsePptxBytes,
  renderPptxPreviewPdf,
  reorderSlides,
  savePptxSafeRoundTrip,
} from './pptxPrototype';
import {
  buildXlsxBytes,
  createSyntheticXlsxFixture,
  evaluateSheetFormulas,
  parseXlsxBytes,
  renderXlsxPreviewPdf,
  saveXlsxSafeRoundTrip,
} from './xlsxPrototype';

interface StatResult {
  medianMs: number;
  p95Ms: number;
}

function stats(samples: number[]): StatResult {
  const sorted = [...samples].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  const median =
    sorted.length % 2 === 0 ? (sorted[mid - 1]! + sorted[mid]!) / 2 : sorted[mid]!;
  const p95Idx = Math.min(sorted.length - 1, Math.ceil(sorted.length * 0.95) - 1);
  return {
    medianMs: Number(median.toFixed(2)),
    p95Ms: Number(sorted[p95Idx]!.toFixed(2)),
  };
}

async function measureSyncOrAsync(
  runs: number,
  fn: () => void | Promise<void>,
): Promise<StatResult> {
  // Warmup
  await fn();
  const samples: number[] = [];
  for (let i = 0; i < runs; i++) {
    const t0 = performance.now();
    await fn();
    samples.push(performance.now() - t0);
  }
  return stats(samples);
}

interface BenchmarkRow {
  format: 'DOCX' | 'XLSX' | 'PPTX';
  tier: 'Small' | 'Medium' | 'Large';
  fixtureShape: string;
  ooxmlBytes: number;
  pdfBytes: number;
  parse: StatResult;
  editSave: StatResult;
  pdfExport: StatResult;
  heapDeltaKb: number;
}

async function runDocxBench(
  tier: BenchmarkRow['tier'],
  paragraphs: number,
  tableRows: number,
  runs: number,
): Promise<BenchmarkRow> {
  const fixture = createSyntheticDocxFixture(paragraphs, tableRows);
  const raw = buildDocxBytes(fixture);

  const memBefore = process.memoryUsage().heapUsed;
  const parsed = parseDocxBytes(raw);
  const memAfter = process.memoryUsage().heapUsed;

  const parse = await measureSyncOrAsync(runs, () => {
    const doc = parseDocxBytes(raw);
    extractDocxText(doc);
  });

  const editSave = await measureSyncOrAsync(runs, () => {
    const doc = parseDocxBytes(raw);
    doc.blocks.push({
      kind: 'paragraph',
      style: 'Normal',
      runs: [{ text: 'Appended evaluation edit line.' }],
    });
    saveDocxSafeRoundTrip(raw, doc);
  });

  let pdfLen = 0;
  const pdfExport = await measureSyncOrAsync(runs, async () => {
    const pdf = await renderDocxPreviewPdf(parsed);
    pdfLen = pdf.length;
  });

  return {
    format: 'DOCX',
    tier,
    fixtureShape: `${paragraphs}p / ${tableRows} rows`,
    ooxmlBytes: raw.length,
    pdfBytes: pdfLen,
    parse,
    editSave,
    pdfExport,
    heapDeltaKb: Math.max(0, Math.round((memAfter - memBefore) / 1024)),
  };
}

async function runXlsxBench(
  tier: BenchmarkRow['tier'],
  dataRows: number,
  runs: number,
): Promise<BenchmarkRow> {
  const sheets = createSyntheticXlsxFixture(dataRows);
  const raw = buildXlsxBytes(sheets);

  const memBefore = process.memoryUsage().heapUsed;
  const parsed = parseXlsxBytes(raw);
  const memAfter = process.memoryUsage().heapUsed;

  const parse = await measureSyncOrAsync(runs, () => {
    parseXlsxBytes(raw);
  });

  const editSave = await measureSyncOrAsync(runs, () => {
    const wb = parseXlsxBytes(raw);
    const s = wb.sheets[0]!;
    s.cells.set('B2', { ref: 'B2', value: 42 });
    evaluateSheetFormulas(s);
    saveXlsxSafeRoundTrip(raw, wb);
  });

  let pdfLen = 0;
  const pdfExport = await measureSyncOrAsync(runs, async () => {
    const pdf = await renderXlsxPreviewPdf(parsed);
    pdfLen = pdf.length;
  });

  return {
    format: 'XLSX',
    tier,
    fixtureShape: `${dataRows} rows (~${dataRows * 2 + 4} formulas)`,
    ooxmlBytes: raw.length,
    pdfBytes: pdfLen,
    parse,
    editSave,
    pdfExport,
    heapDeltaKb: Math.max(0, Math.round((memAfter - memBefore) / 1024)),
  };
}

async function runPptxBench(
  tier: BenchmarkRow['tier'],
  slideCount: number,
  runs: number,
): Promise<BenchmarkRow> {
  const fixture = createSyntheticPptxFixture(slideCount);
  const raw = buildPptxBytes(fixture);

  const memBefore = process.memoryUsage().heapUsed;
  const parsed = parsePptxBytes(raw);
  const memAfter = process.memoryUsage().heapUsed;

  const parse = await measureSyncOrAsync(runs, () => {
    parsePptxBytes(raw);
  });

  const editSave = await measureSyncOrAsync(runs, () => {
    const deck = parsePptxBytes(raw);
    const reordered = reorderSlides(deck, 0, Math.max(0, deck.slides.length - 1));
    reordered.slides[0]!.title = 'Updated Slide Title';
    savePptxSafeRoundTrip(raw, reordered);
  });

  let pdfLen = 0;
  const pdfExport = await measureSyncOrAsync(runs, async () => {
    const pdf = await renderPptxPreviewPdf(parsed);
    pdfLen = pdf.length;
  });

  return {
    format: 'PPTX',
    tier,
    fixtureShape: `${slideCount} slides`,
    ooxmlBytes: raw.length,
    pdfBytes: pdfLen,
    parse,
    editSave,
    pdfExport,
    heapDeltaKb: Math.max(0, Math.round((memAfter - memBefore) / 1024)),
  };
}

async function main(): Promise<void> {
  const runs = 7;
  const rows: BenchmarkRow[] = [
    await runDocxBench('Small', 12, 5, runs),
    await runDocxBench('Medium', 80, 25, runs),
    await runDocxBench('Large', 240, 60, runs),
    await runXlsxBench('Small', 25, runs),
    await runXlsxBench('Medium', 200, runs),
    await runXlsxBench('Large', 1000, runs),
    await runPptxBench('Small', 5, runs),
    await runPptxBench('Medium', 20, runs),
    await runPptxBench('Large', 60, runs),
  ];

  const meta = {
    runtime: `Bun ${typeof Bun !== 'undefined' ? Bun.version : process.version}`,
    platform: `${process.platform}/${process.arch}`,
    runsPerCase: runs,
    timestamp: new Date().toISOString(),
  };

  if (process.argv.includes('--json')) {
    console.log(JSON.stringify({ meta, rows }, null, 2));
    return;
  }

  console.log(`PC-012 Office Engine Prototype Benchmark (${meta.runtime}, ${meta.platform}, ${runs} runs/case)`);
  console.log('Note: Measures pure-TS/Bun OPC+XML prototypes + pdf-lib preview export; NOT native Rust/Android.');
  console.log('');
  console.log('| Format | Tier | Fixture | OOXML (KB) | PDF (KB) | Parse med/p95 (ms) | Edit+Save med/p95 (ms) | PDF Export med/p95 (ms) | Heap Δ (KB) |');
  console.log('| :--- | :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: |');
  for (const r of rows) {
    console.log(
      `| ${r.format} | ${r.tier} | ${r.fixtureShape} | ${(r.ooxmlBytes / 1024).toFixed(1)} | ${(r.pdfBytes / 1024).toFixed(1)} | ${r.parse.medianMs} / ${r.parse.p95Ms} | ${r.editSave.medianMs} / ${r.editSave.p95Ms} | ${r.pdfExport.medianMs} / ${r.pdfExport.p95Ms} | ${r.heapDeltaKb} |`,
    );
  }
}

main().catch((err) => {
  console.error('Benchmark failed:', err);
  process.exit(1);
});
