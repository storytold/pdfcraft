import type { DocAnnotations, FormFieldValue, FormValueMap } from '../types.ts';
import { evaluateSafeScript, extractScriptFieldRefs } from './safeScriptSandbox.ts';

export type AcroFieldKind = 'text' | 'checkbox' | 'radio' | 'dropdown' | 'optionList' | 'unsupported';

export interface AcroFormValidationRule {
  required?: boolean;
  minLength?: number;
  maxLength?: number;
  min?: number;
  max?: number;
  pattern?: string;
  patternMessage?: string;
  customScript?: string; // evaluated through safeScriptSandbox
}

export interface AcroFormFieldSpec {
  name: string;
  kind: AcroFieldKind;
  options?: string[];
  required?: boolean;
  readOnly?: boolean;
  multiline?: boolean;
  defaultValue?: FormFieldValue;
  calculateScript?: string;
  validation?: AcroFormValidationRule;
  rawType?: string;
}

export interface AcroFormInspection {
  hasForm: boolean;
  hasXfa: boolean;
  fields: AcroFormFieldSpec[];
  warnings: string[];
  unsupportedFeatures: string[];
}

export interface FieldValidationIssue {
  field: string;
  message: string;
}

export interface CalculationRunResult {
  values: FormValueMap;
  errors: FieldValidationIssue[];
  cycles: string[];
  evaluatedOrder: string[];
}

export const ATTACHMENT_LIMITS = {
  maxFileBytes: 5 * 1024 * 1024, // 5 MiB per embedded attachment (browser IndexedDB budget)
  maxAudioBytes: 8 * 1024 * 1024, // 8 MiB per audio note
  maxAnnotationsPerDoc: 1_000,
  allowedAudioMimes: new Set([
    'audio/webm',
    'audio/ogg',
    'audio/mpeg',
    'audio/mp4',
    'audio/wav',
    'audio/x-wav',
  ]),
} as const;

export const UNSUPPORTED_PDF_ANNOTATION_FORM_FEATURES: readonly string[] = [
  'Adobe XFA (XML Forms Architecture) dynamic/static forms are detected and flagged read-only; PdfCraft only fills standard AcroForm fields.',
  'Full Acrobat JavaScript DOM APIs (app.*, util.*, this.submitForm, network calls, timers, arbitrary loops) are intentionally blocked by the zero-eval sandbox.',
  '3D, RichMedia, and Flash/SWF embedded annotations are not rendered or executed.',
  'Digital signature appearance stamping is supported visually, but PKCS#7/PAdES cryptographic signing of AcroForm signature fields is not yet implemented.',
  'In-browser audio recording requires microphone permission and MediaRecorder codec support; imported audio files play back via HTML5 <audio> when the codec is supported by the browser.',
];

export function sanitizeAttachmentFilename(name: string): string {
  const withoutTraversal = (name || 'attachment.bin')
    .replace(/^(?:[./\\]*\.\.[/\\]+)+/, '')
    .replace(/^[./\\]+/, '');
  const base = withoutTraversal
    .replace(/[/\\:*?"<>|\x00-\x1F]/g, '_')
    .trim();
  return (base || 'attachment.bin').slice(0, 120);
}

export function validateAttachmentUpload(name: string, size: number): { ok: true; safeName: string } | { ok: false; error: string } {
  if (!Number.isFinite(size) || size <= 0) {
    return { ok: false, error: 'Attachment file is empty.' };
  }
  if (size > ATTACHMENT_LIMITS.maxFileBytes) {
    return {
      ok: false,
      error: `Attachment exceeds the ${Math.round(ATTACHMENT_LIMITS.maxFileBytes / (1024 * 1024))} MiB local limit.`,
    };
  }
  return { ok: true, safeName: sanitizeAttachmentFilename(name) };
}

export function validateAudioUpload(mime: string, size: number): { ok: true } | { ok: false; error: string } {
  if (!Number.isFinite(size) || size <= 0) {
    return { ok: false, error: 'Audio clip is empty.' };
  }
  if (size > ATTACHMENT_LIMITS.maxAudioBytes) {
    return {
      ok: false,
      error: `Audio clip exceeds the ${Math.round(ATTACHMENT_LIMITS.maxAudioBytes / (1024 * 1024))} MiB local limit.`,
    };
  }
  const normalized = (mime || '').split(';')[0].trim().toLowerCase();
  if (normalized && !ATTACHMENT_LIMITS.allowedAudioMimes.has(normalized)) {
    return { ok: false, error: `Audio format "${normalized}" is not supported.` };
  }
  return { ok: true };
}

function asStringValue(v: FormFieldValue | undefined): string {
  if (v === undefined) return '';
  if (typeof v === 'string') return v;
  if (typeof v === 'boolean') return v ? 'Yes' : '';
  if (Array.isArray(v)) return v.join(', ');
  return String(v);
}

/**
 * Validates all form fields against declarative rules and sandboxed validation expressions.
 */
export function validateFormValues(
  fields: readonly AcroFormFieldSpec[],
  values: FormValueMap
): FieldValidationIssue[] {
  const issues: FieldValidationIssue[] = [];
  for (const field of fields) {
    if (field.kind === 'unsupported') continue;
    const rawVal = values[field.name];
    const strVal = asStringValue(rawVal).trim();
    const rule = field.validation;
    const isRequired = Boolean(field.required || rule?.required);

    if (isRequired) {
      const missing =
        field.kind === 'checkbox'
          ? rawVal !== true
          : field.kind === 'optionList'
            ? !Array.isArray(rawVal) || rawVal.length === 0
            : strVal.length === 0;
      if (missing) {
        issues.push({ field: field.name, message: 'This field is required.' });
        continue;
      }
    }

    if (!rule || strVal.length === 0) continue;

    if (rule.minLength !== undefined && strVal.length < rule.minLength) {
      issues.push({ field: field.name, message: `Must be at least ${rule.minLength} characters.` });
      continue;
    }
    if (rule.maxLength !== undefined && strVal.length > rule.maxLength) {
      issues.push({ field: field.name, message: `Must be at most ${rule.maxLength} characters.` });
      continue;
    }
    if (rule.min !== undefined || rule.max !== undefined) {
      const num = Number(strVal.replace(/[$,\s]/g, ''));
      if (!Number.isFinite(num)) {
        issues.push({ field: field.name, message: 'Must be a valid number.' });
        continue;
      }
      if (rule.min !== undefined && num < rule.min) {
        issues.push({ field: field.name, message: `Must be at least ${rule.min}.` });
        continue;
      }
      if (rule.max !== undefined && num > rule.max) {
        issues.push({ field: field.name, message: `Must be at most ${rule.max}.` });
        continue;
      }
    }
    if (rule.pattern) {
      try {
        const re = new RegExp(rule.pattern);
        if (!re.test(strVal)) {
          issues.push({ field: field.name, message: rule.patternMessage || 'Value format is invalid.' });
          continue;
        }
      } catch {
        issues.push({ field: field.name, message: 'Invalid validation pattern configured.' });
        continue;
      }
    }
    if (rule.customScript) {
      const res = evaluateSafeScript(rule.customScript, {
        fields: values,
        eventValue: rawVal === undefined ? null : Array.isArray(rawVal) ? rawVal.join(', ') : rawVal,
      });
      if (!res.ok) {
        issues.push({
          field: field.name,
          message: res.error || 'Custom validation script blocked.',
        });
      } else if (res.value === false) {
        issues.push({
          field: field.name,
          message: rule.patternMessage || 'Custom validation check failed.',
        });
      }
    }
  }
  return issues;
}

/**
 * Topologically evaluates calculated fields through `safeScriptSandbox` with cycle detection.
 */
export function runFormCalculations(
  fields: readonly AcroFormFieldSpec[],
  currentValues: FormValueMap
): CalculationRunResult {
  const nextValues: FormValueMap = { ...currentValues };
  const calcFields = fields.filter((f) => f.calculateScript && f.calculateScript.trim().length > 0);
  const calcMap = new Map(calcFields.map((f) => [f.name, f]));
  const errors: FieldValidationIssue[] = [];
  const cycles: string[] = [];
  const evaluatedOrder: string[] = [];

  const visiting = new Set<string>();
  const visited = new Set<string>();

  const visit = (fieldName: string) => {
    if (visited.has(fieldName)) return;
    if (visiting.has(fieldName)) {
      if (!cycles.includes(fieldName)) cycles.push(fieldName);
      errors.push({ field: fieldName, message: 'Circular calculation dependency detected.' });
      return;
    }
    const spec = calcMap.get(fieldName);
    if (!spec || !spec.calculateScript) return;
    visiting.add(fieldName);
    const deps = extractScriptFieldRefs(spec.calculateScript);
    for (const dep of deps) {
      if (calcMap.has(dep)) visit(dep);
    }
    visiting.delete(fieldName);
    visited.add(fieldName);

    if (cycles.includes(fieldName)) return;

    const res = evaluateSafeScript(spec.calculateScript, {
      fields: nextValues,
      eventValue: nextValues[fieldName] === undefined ? null : String(nextValues[fieldName]),
    });
    if (!res.ok) {
      errors.push({ field: fieldName, message: res.error || 'Calculation failed.' });
    } else if (res.value !== null && res.value !== undefined) {
      const formatted =
        typeof res.value === 'number'
          ? String(Math.round(res.value * 10_000) / 10_000)
          : String(res.value);
      nextValues[fieldName] = spec.kind === 'checkbox' ? Boolean(res.value) : formatted;
      evaluatedOrder.push(fieldName);
    }
  };

  for (const field of calcFields) {
    visit(field.name);
  }

  return { values: nextValues, errors, cycles, evaluatedOrder };
}

/**
 * Serializes form values into a portable JSON payload for offline export/re-import.
 */
export function exportFormValuesJson(docName: string, values: FormValueMap): string {
  return JSON.stringify(
    {
      format: 'pdfcraft-form-data-v1',
      document: docName,
      exportedAt: new Date().toISOString(),
      values,
    },
    null,
    2
  );
}

/**
 * Parses and sanitizes an imported form-data JSON payload.
 */
export function parseFormValuesJson(raw: string): { ok: true; values: FormValueMap } | { ok: false; error: string } {
  try {
    const parsed = JSON.parse(raw) as unknown;
    const obj =
      parsed && typeof parsed === 'object' && 'values' in parsed
        ? (parsed as { values: unknown }).values
        : parsed;
    if (!obj || typeof obj !== 'object' || Array.isArray(obj)) {
      return { ok: false, error: 'Invalid form data JSON structure.' };
    }
    const clean: FormValueMap = {};
    for (const [k, v] of Object.entries(obj as Record<string, unknown>)) {
      if (k === '__proto__' || k === 'constructor' || k === 'prototype') continue;
      if (typeof v === 'string' || typeof v === 'boolean') {
        clean[k] = v;
      } else if (typeof v === 'number' && Number.isFinite(v)) {
        clean[k] = String(v);
      } else if (Array.isArray(v) && v.every((item) => typeof item === 'string')) {
        clean[k] = v.slice(0, 100);
      }
    }
    return { ok: true, values: clean };
  } catch {
    return { ok: false, error: 'Could not parse form data JSON file.' };
  }
}

/**
 * Counts every annotation element inside a `DocAnnotations` container.
 */
export function countDocAnnotations(a: DocAnnotations): number {
  return (
    a.inks.length +
    a.markups.length +
    a.comments.length +
    a.texts.length +
    a.fillSigns.length +
    (a.shapes?.length ?? 0) +
    (a.attachments?.length ?? 0) +
    (a.audioNotes?.length ?? 0)
  );
}

/**
 * Deep-clones a `DocAnnotations` snapshot for bounded Undo/Redo stacks.
 */
export function cloneAnnotations(a: DocAnnotations): DocAnnotations {
  return {
    inks: a.inks.map((i) => ({ ...i, points: i.points.map((p) => ({ ...p })) })),
    markups: a.markups.map((m) => ({ ...m })),
    comments: a.comments.map((c) => ({ ...c, replies: c.replies.map((r) => ({ ...r })) })),
    texts: a.texts.map((t) => ({ ...t })),
    fillSigns: a.fillSigns.map((f) => ({ ...f })),
    shapes: (a.shapes ?? []).map((s) => ({ ...s })),
    attachments: (a.attachments ?? []).map((at) => ({ ...at })),
    audioNotes: (a.audioNotes ?? []).map((au) => ({ ...au })),
    formValues: a.formValues ? { ...a.formValues } : {},
  };
}
