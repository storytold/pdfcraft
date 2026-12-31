import { describe, expect, it } from 'bun:test';
import { PDFDocument } from 'pdf-lib';
import type { DocAnnotations } from '../src/types.ts';
import {
  cloneAnnotations,
  countDocAnnotations,
  exportFormValuesJson,
  parseFormValuesJson,
  runFormCalculations,
  sanitizeAttachmentFilename,
  validateAttachmentUpload,
  validateAudioUpload,
  validateFormValues,
  type AcroFormFieldSpec,
} from '../src/forms/acroFormModel.ts';
import { evaluateSafeScript, SANDBOX_LIMITS } from '../src/forms/safeScriptSandbox.ts';
import {
  createPdfFromTextCore,
  exportPdfWithAnnotationsCore,
  PdfEngineError,
} from '../src/lib/pdfCore.ts';
import {
  createSampleAcroFormPdfCore,
  fillAndExportPdfFormCore,
  inspectPdfFormsCore,
} from '../src/lib/pdfFormCore.ts';

describe('PC-010 safeScriptSandbox isolation', () => {
  it('evaluates Acrobat-style arithmetic, helpers, getField, and event.value', () => {
    const fields = { quantity: '3', unitPrice: '19.99', discount: 5, active: true };
    const r1 = evaluateSafeScript('ROUND(PROD(quantity, unitPrice) - discount, 2)', { fields });
    expect(r1.ok).toBe(true);
    expect(r1.value).toBe(54.97);

    const r2 = evaluateSafeScript('event.value = getField("quantity").value * 10', { fields });
    expect(r2.ok).toBe(true);
    expect(r2.value).toBe(30);
    expect(r2.referencedFields).toContain('quantity');

    const r3 = evaluateSafeScript('IF(active && SUM(2, 3) >= 5, "OK", "NO")', { fields });
    expect(r3.ok).toBe(true);
    expect(r3.value).toBe('OK');

    const r4 = evaluateSafeScript('AVG(10, 20, 30)', { fields });
    expect(r4.ok).toBe(true);
    expect(r4.value).toBe(20);
  });

  it('blocks dangerous globals, host APIs, prototype chains, and eval', () => {
    const malicious = [
      'eval("1 + 1")',
      'Function("return 1")()',
      'window.location',
      'document.cookie',
      'globalThis.process',
      'fetch("https://evil.example")',
      'XMLHttpRequest()',
      'localStorage.getItem("secret")',
      'sessionStorage.clear()',
      'indexedDB.open("x")',
      'constructor.prototype',
      '__proto__',
      'prototype',
      'setTimeout(1, 2)',
      'import("fs")',
      'require("child_process")',
      'process.exit(0)',
      'this.submitForm()',
      'app.alert("hi")',
      'while(true) {}',
      'for(1;2;3) {}',
      'a[0]',
      '1; 2',
      '`${1}`',
      'getField("quantity").constructor',
      'event.target',
    ];
    for (const expr of malicious) {
      const res = evaluateSafeScript(expr, { fields: { quantity: 1 } });
      expect(res.ok).toBe(false);
      expect(Boolean(res.blockedReason || res.error)).toBe(true);
    }
  });

  it('enforces length, depth, division-by-zero, and step limits', () => {
    const tooLong = '1+'.repeat(SANDBOX_LIMITS.maxSourceLength) + '1';
    expect(evaluateSafeScript(tooLong, { fields: {} }).blockedReason).toBe('SCRIPT_TOO_LONG');

    const tooDeep = '('.repeat(30) + '1' + ')'.repeat(30);
    expect(evaluateSafeScript(tooDeep, { fields: {} }).blockedReason).toBe('DEPTH_LIMIT');

    const divZero = evaluateSafeScript('10 / 0', { fields: {} });
    expect(divZero.ok).toBe(false);
    expect(divZero.error?.toLowerCase()).toContain('division by zero');

    const stepHit = evaluateSafeScript('1+1+1+1+1+1+1+1+1+1', { fields: {}, maxSteps: 4 });
    expect(stepHit.ok).toBe(false);
    expect(stepHit.blockedReason).toBe('STEP_LIMIT');
  });
});

describe('PC-010 annotation persistence and PDF export', () => {
  it('persists, clones, counts, and exports all annotation kinds to a valid reopenable PDF', async () => {
    const basePdf = await createPdfFromTextCore('Annotation Test', 'Hello PdfCraft PC-010');
    const noteBytes = new TextEncoder().encode('attached payload');
    const b64 = Buffer.from(noteBytes).toString('base64');

    const annotations: DocAnnotations = {
      inks: [
        {
          id: 'ink-1',
          page: 0,
          points: [
            { x: 0.1, y: 0.2 },
            { x: 0.3, y: 0.25 },
            { x: 0.4, y: 0.2 },
          ],
          color: '#147AF3',
          width: 3,
          opacity: 0.9,
        },
      ],
      markups: [
        { id: 'mk-1', page: 0, kind: 'highlight', x: 0.1, y: 0.1, w: 0.3, h: 0.03, color: '#FFE066', opacity: 0.4 },
        { id: 'mk-2', page: 0, kind: 'underline', x: 0.1, y: 0.14, w: 0.25, h: 0.025, color: '#147AF3', opacity: 0.9 },
        { id: 'mk-3', page: 0, kind: 'strike', x: 0.1, y: 0.18, w: 0.25, h: 0.025, color: '#D7373F', opacity: 0.9 },
        { id: 'mk-4', page: 0, kind: 'squiggly', x: 0.1, y: 0.22, w: 0.25, h: 0.025, color: '#18864B', opacity: 0.95 },
      ],
      comments: [
        {
          id: 'c-1',
          page: 0,
          x: 0.5,
          y: 0.3,
          text: 'Sticky note test',
          author: 'QA',
          createdAt: Date.now(),
          color: '#F2A93B',
          replies: [],
        },
      ],
      texts: [
        { id: 't-1', page: 0, x: 0.2, y: 0.4, text: 'Free text block', color: '#111111', fontSize: 13 },
      ],
      fillSigns: [
        { id: 'fs-1', page: 0, kind: 'check', x: 0.15, y: 0.5, value: 'check', color: '#18864B' },
      ],
      shapes: [
        { id: 'sh-1', page: 0, kind: 'rect', x0: 0.1, y0: 0.55, x1: 0.3, y1: 0.65, color: '#147AF3', strokeWidth: 2, opacity: 0.9 },
        { id: 'sh-2', page: 0, kind: 'ellipse', x0: 0.35, y0: 0.55, x1: 0.55, y1: 0.65, color: '#18864B', strokeWidth: 2, opacity: 0.9 },
        { id: 'sh-3', page: 0, kind: 'line', x0: 0.6, y0: 0.55, x1: 0.85, y1: 0.6, color: '#111111', strokeWidth: 2, opacity: 0.95 },
        { id: 'sh-4', page: 0, kind: 'arrow', x0: 0.6, y0: 0.65, x1: 0.88, y1: 0.72, color: '#D7373F', strokeWidth: 2.5, opacity: 0.95 },
      ],
      attachments: [
        {
          id: 'att-1',
          page: 0,
          x: 0.8,
          y: 0.2,
          name: 'notes.txt',
          mime: 'text/plain',
          size: noteBytes.byteLength,
          dataBase64: b64,
          createdAt: Date.now(),
        },
      ],
      audioNotes: [
        {
          id: 'au-1',
          page: 0,
          x: 0.85,
          y: 0.3,
          label: 'Voice memo',
          mime: 'audio/webm',
          durationSec: 4,
          dataBase64: '',
          createdAt: Date.now(),
        },
      ],
      formValues: { fullName: 'Ada Lovelace' },
    };

    expect(countDocAnnotations(annotations)).toBe(14);

    // Clone produces independent copy (undo/redo safety)
    const snap = cloneAnnotations(annotations);
    snap.shapes!.pop();
    expect(annotations.shapes!.length).toBe(4);
    expect(snap.shapes!.length).toBe(3);

    // Export & reopen integrity check
    const exported = await exportPdfWithAnnotationsCore(basePdf, annotations);
    expect(exported.byteLength).toBeGreaterThan(basePdf.byteLength);
    const reopened = await PDFDocument.load(exported);
    expect(reopened.getPageCount()).toBe(1);
  });

  it('sanitizes attachment filenames and validates attachment/audio size bounds', () => {
    expect(sanitizeAttachmentFilename('../../dir/bad:file?.txt')).toBe('dir_bad_file_.txt');
    expect(validateAttachmentUpload('ok.txt', 120).ok).toBe(true);
    expect(validateAttachmentUpload('empty.txt', 0).ok).toBe(false);
    expect(validateAttachmentUpload('huge.bin', 10 * 1024 * 1024).ok).toBe(false);
    expect(validateAudioUpload('audio/webm', 1024).ok).toBe(true);
    expect(validateAudioUpload('video/x-msvideo', 1024).ok).toBe(false);
  });
});

describe('PC-010 AcroForm inspection, filling, validation, calculations, and export', () => {
  it('inspects, fills, exports without mutating source, and flattens sample AcroForm PDFs', async () => {
    const sample = await createSampleAcroFormPdfCore();
    const originalCopy = sample.slice();

    const inspected = await inspectPdfFormsCore(sample);
    expect(inspected.inspection.hasForm).toBe(true);
    expect(inspected.inspection.hasXfa).toBe(false);
    const names = inspected.inspection.fields.map((f) => f.name);
    expect(names).toContain('fullName');
    expect(names).toContain('department');
    expect(names).toContain('priority');
    expect(names).toContain('approve');

    const filled = await fillAndExportPdfFormCore(sample, {
      fullName: 'Grace Hopper',
      email: 'grace@example.org',
      quantity: '4',
      unitPrice: '30',
      total: '120',
      department: 'Finance',
      priority: 'Urgent',
      approve: true,
      notes: 'Deliver promptly',
    });
    expect(filled.appliedCount).toBe(9);
    expect(filled.skippedFields.length).toBe(0);

    // Source bytes untouched
    expect(Array.from(sample)).toEqual(Array.from(originalCopy));

    // Reopen filled PDF and verify values persisted
    const reopened = await inspectPdfFormsCore(filled.bytes);
    expect(reopened.values.fullName).toBe('Grace Hopper');
    expect(reopened.values.department).toBe('Finance');
    expect(reopened.values.priority).toBe('Urgent');
    expect(reopened.values.approve).toBe(true);

    // Flattened export removes interactive fields cleanly
    const flattened = await fillAndExportPdfFormCore(filled.bytes, { fullName: 'Grace Hopper' }, { flatten: true });
    const flatPdf = await PDFDocument.load(flattened.bytes);
    expect(flatPdf.getForm().getFields().length).toBe(0);
  });

  it('validates form rules and evaluates dependency-ordered calculations with cycle detection', () => {
    const specs: AcroFormFieldSpec[] = [
      { name: 'qty', kind: 'text', required: true, validation: { min: 1, max: 100 } },
      { name: 'price', kind: 'text', required: true, validation: { min: 0 } },
      { name: 'subtotal', kind: 'text', calculateScript: 'ROUND(PROD(qty, price), 2)' },
      { name: 'grandTotal', kind: 'text', calculateScript: 'ROUND(subtotal * 1.1, 2)' },
      { name: 'email', kind: 'text', validation: { pattern: '^[^\\s@]+@[^\\s@]+\\.[^\\s@]+$' } },
    ];

    const issues = validateFormValues(specs, { qty: '0', price: '10', email: 'not-an-email' });
    expect(issues.some((i) => i.field === 'qty')).toBe(true);
    expect(issues.some((i) => i.field === 'email')).toBe(true);

    const calc = runFormCalculations(specs, { qty: '5', price: '20', email: 'a@b.co' });
    expect(calc.cycles.length).toBe(0);
    expect(calc.values.subtotal).toBe('100');
    expect(calc.values.grandTotal).toBe('110');

    // Circular calculation detection
    const cyclic: AcroFormFieldSpec[] = [
      { name: 'a', kind: 'text', calculateScript: 'b + 1' },
      { name: 'b', kind: 'text', calculateScript: 'a + 1' },
    ];
    const cyclicRes = runFormCalculations(cyclic, { a: '1', b: '2' });
    expect(cyclicRes.cycles.length).toBeGreaterThan(0);
    expect(cyclicRes.errors.some((e) => e.message.toLowerCase().includes('circular'))).toBe(true);
  });

  it('exports/imports form JSON safely and rejects prototype-pollution keys', () => {
    const raw = exportFormValuesJson('order.pdf', { fullName: 'Alan Turing', approve: true });
    const parsed = parseFormValuesJson(raw);
    expect(parsed.ok).toBe(true);
    if (parsed.ok) {
      expect(parsed.values.fullName).toBe('Alan Turing');
      expect(parsed.values.approve).toBe(true);
    }

    const evilJson = '{"values":{"safe":"ok","__proto__":"bad","constructor":"bad","prototype":"bad"}}';
    const evilParsed = parseFormValuesJson(evilJson);
    expect(evilParsed.ok).toBe(true);
    if (evilParsed.ok) {
      expect(evilParsed.values.safe).toBe('ok');
      expect(Object.prototype.hasOwnProperty.call(evilParsed.values, '__proto__')).toBe(false);
      expect(Object.prototype.hasOwnProperty.call(evilParsed.values, 'constructor')).toBe(false);
    }
  });

  it('handles malformed PDF inputs gracefully with typed PdfEngineError', async () => {
    const garbage = new Uint8Array([0x00, 0x01, 0x02, 0x03, 0x04]);
    await expect(inspectPdfFormsCore(garbage)).rejects.toBeInstanceOf(PdfEngineError);
    await expect(fillAndExportPdfFormCore(garbage, { a: '1' })).rejects.toBeInstanceOf(PdfEngineError);

    const truncated = new TextEncoder().encode('%PDF-1.7\n1 0 obj << /Type /Catalog');
    await expect(inspectPdfFormsCore(truncated)).rejects.toBeInstanceOf(PdfEngineError);
  });
});
