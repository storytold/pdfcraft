import React, { useEffect, useMemo, useState } from 'react';
import {
  AlertTriangle,
  Calculator,
  CheckCircle2,
  Download,
  FilePlus2,
  Play,
  ShieldCheck,
  Upload,
  X,
} from 'lucide-react';
import type { FormValueMap } from '../types';
import {
  type AcroFormFieldSpec,
  type AcroFormInspection,
  UNSUPPORTED_PDF_ANNOTATION_FORM_FEATURES,
  exportFormValuesJson,
  parseFormValuesJson,
  runFormCalculations,
  validateFormValues,
} from '../forms/acroFormModel';
import { evaluateSafeScript } from '../forms/safeScriptSandbox';
import { createSampleAcroFormPdfCore, fillAndExportPdfFormCore, inspectPdfFormsCore } from '../lib/pdfFormCore';
import { downloadBytes } from '../lib/pdfEngine';

interface FormsPanelProps {
  docName: string;
  rawBytes: Uint8Array | null;
  savedFormValues: FormValueMap;
  onChangeFormValues: (values: FormValueMap) => void;
  onImportSampleForm?: (bytes: Uint8Array, name: string) => void;
  onShowToast: (msg: string) => void;
  onClose: () => void;
}

export function FormsPanel({
  docName,
  rawBytes,
  savedFormValues,
  onChangeFormValues,
  onImportSampleForm,
  onShowToast,
  onClose,
}: FormsPanelProps) {
  const [loading, setLoading] = useState(true);
  const [inspection, setInspection] = useState<AcroFormInspection | null>(null);
  const [values, setValues] = useState<FormValueMap>(savedFormValues);
  const [flattenOnExport, setFlattenOnExport] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [calcExpr, setCalcExpr] = useState('PROD(quantity, unitPrice)');
  const [sandboxOutput, setSandboxOutput] = useState<{
    ok: boolean;
    message: string;
    blocked?: boolean;
  } | null>(null);
  const [activeTab, setActiveTab] = useState<'fields' | 'sandbox' | 'limits'>('fields');

  useEffect(() => {
    let active = true;
    (async () => {
      if (!rawBytes) {
        setLoading(false);
        return;
      }
      setLoading(true);
      try {
        const result = await inspectPdfFormsCore(rawBytes);
        if (!active) return;
        setInspection(result.inspection);
        // Prefer previously saved user values over PDF defaults
        const merged: FormValueMap = { ...result.values, ...savedFormValues };
        setValues(merged);
      } catch (err) {
        if (!active) return;
        setInspection({
          hasForm: false,
          hasXfa: false,
          fields: [],
          warnings: [err instanceof Error ? err.message : 'Unable to inspect form fields.'],
          unsupportedFeatures: [...UNSUPPORTED_PDF_ANNOTATION_FORM_FEATURES],
        });
      } finally {
        if (active) setLoading(false);
      }
    })();
    return () => {
      active = false;
    };
  }, [rawBytes]); // eslint-disable-line react-hooks/exhaustive-deps

  // Attach helpful demo calculation rule when the sample form fields exist
  const enrichedFields = useMemo<AcroFormFieldSpec[]>(() => {
    const base = inspection?.fields ?? [];
    const hasSampleSet =
      base.some((f) => f.name === 'quantity') &&
      base.some((f) => f.name === 'unitPrice') &&
      base.some((f) => f.name === 'total');
    return base.map((f) => {
      if (hasSampleSet && f.name === 'total') {
        return { ...f, calculateScript: 'ROUND(PROD(quantity, unitPrice), 2)' };
      }
      if (hasSampleSet && f.name === 'email') {
        return {
          ...f,
          validation: {
            pattern: '^[^\\s@]+@[^\\s@]+\\.[^\\s@]+$',
            patternMessage: 'Enter a valid email address.',
          },
        };
      }
      if (hasSampleSet && f.name === 'quantity') {
        return {
          ...f,
          validation: { min: 1, max: 10000 },
        };
      }
      return f;
    });
  }, [inspection]);

  const validationIssues = useMemo(
    () => validateFormValues(enrichedFields, values),
    [enrichedFields, values]
  );

  const issueByField = useMemo(() => {
    const map = new Map<string, string>();
    for (const issue of validationIssues) {
      if (!map.has(issue.field)) map.set(issue.field, issue.message);
    }
    return map;
  }, [validationIssues]);

  const updateFieldValue = (name: string, val: FormValueMap[string]) => {
    const updated: FormValueMap = { ...values, [name]: val };
    const calcResult = runFormCalculations(enrichedFields, updated);
    setValues(calcResult.values);
    onChangeFormValues(calcResult.values);
  };

  const handleRunSandbox = () => {
    const res = evaluateSafeScript(calcExpr, { fields: values, eventValue: null });
    if (res.ok) {
      setSandboxOutput({
        ok: true,
        message: `Result: ${res.value === null ? 'null' : String(res.value)} (${res.stepsUsed} step${res.stepsUsed === 1 ? '' : 's'})`,
      });
    } else {
      setSandboxOutput({
        ok: false,
        blocked: Boolean(res.blockedReason),
        message: res.blockedReason
          ? `Blocked (${res.blockedReason}): ${res.error}`
          : res.error || 'Expression error.',
      });
    }
  };

  const handleExportPdf = async () => {
    if (!rawBytes) return;
    setExporting(true);
    try {
      const { bytes: outBytes, appliedCount, skippedFields } = await fillAndExportPdfFormCore(
        rawBytes,
        values,
        { flatten: flattenOnExport }
      );
      const base = docName.replace(/\.pdf$/i, '');
      const suffix = flattenOnExport ? '-filled-flat.pdf' : '-filled.pdf';
      downloadBytes(outBytes, `${base}${suffix}`);
      const skipNote = skippedFields.length > 0 ? ` (${skippedFields.length} skipped)` : '';
      onShowToast(`Exported copy with ${appliedCount} form value${appliedCount === 1 ? '' : 's'}${skipNote}. Source unchanged.`);
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'Failed to export filled PDF.');
    } finally {
      setExporting(false);
    }
  };

  const handleExportJson = () => {
    const json = exportFormValuesJson(docName, values);
    const bytes = new TextEncoder().encode(json);
    const base = docName.replace(/\.pdf$/i, '');
    downloadBytes(bytes, `${base}-form-data.json`, 'application/json');
    onShowToast('Form values exported as JSON.');
  };

  const handleImportJson = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    file.text().then((text) => {
      const parsed = parseFormValuesJson(text);
      if (!parsed.ok) {
        onShowToast(parsed.error);
        return;
      }
      const calcResult = runFormCalculations(enrichedFields, { ...values, ...parsed.values });
      setValues(calcResult.values);
      onChangeFormValues(calcResult.values);
      onShowToast(`Imported ${Object.keys(parsed.values).length} form field value(s).`);
    });
  };

  const handleCreateSample = async () => {
    try {
      const sample = await createSampleAcroFormPdfCore();
      if (onImportSampleForm) {
        onImportSampleForm(sample, 'Sample-Order-Form.pdf');
      } else {
        downloadBytes(sample, 'Sample-Order-Form.pdf');
        onShowToast('Downloaded Sample-Order-Form.pdf');
      }
    } catch (err) {
      onShowToast(err instanceof Error ? err.message : 'Could not create sample form.');
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex justify-end bg-[var(--pc-scrim)]"
      onClick={onClose}
    >
      <aside
        role="dialog"
        aria-label="PDF Forms & Sandbox"
        className="flex h-full w-full max-w-md flex-col bg-[var(--pc-surface)] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex h-14 shrink-0 items-center justify-between border-b border-[var(--pc-divider)] px-4">
          <div className="min-w-0">
            <h2 className="truncate text-[16px] font-semibold text-[var(--pc-text)]">
              Forms & Calculations
            </h2>
            <p className="text-[11px] text-[var(--pc-text-secondary)]">
              {loading
                ? 'Inspecting AcroForm fields…'
                : `${enrichedFields.length} field${enrichedFields.length === 1 ? '' : 's'} detected`}
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close forms panel"
            className="flex h-9 w-9 items-center justify-center rounded-full text-[var(--pc-icon)] hover:bg-[var(--pc-pressed)]"
          >
            <X size={19} />
          </button>
        </div>

        {/* Tabs */}
        <div className="flex shrink-0 border-b border-[var(--pc-divider)] px-3 pt-1">
          {(
            [
              ['fields', 'Fields'],
              ['sandbox', 'Sandbox'],
              ['limits', 'Limits'],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              onClick={() => setActiveTab(id)}
              className={`mr-2 border-b-2 px-3 py-2 text-[13px] font-medium transition-colors ${
                activeTab === id
                  ? 'border-[var(--pc-accent)] text-[var(--pc-accent)]'
                  : 'border-transparent text-[var(--pc-text-secondary)] hover:text-[var(--pc-text)]'
              }`}
            >
              {label}
            </button>
          ))}
        </div>

        {/* Content */}
        <div className="flex-1 overflow-y-auto p-4">
          {activeTab === 'fields' && (
            <div className="space-y-4">
              {inspection?.hasXfa && (
                <div className="flex gap-2 rounded-[10px] border border-amber-500/40 bg-amber-500/10 p-3 text-[12px] text-[var(--pc-text)]">
                  <AlertTriangle size={16} className="mt-0.5 shrink-0 text-amber-600" />
                  <span>
                    XFA form dictionary detected. Dynamic XFA layouts are unsupported; standard AcroForm fields below remain editable where present.
                  </span>
                </div>
              )}

              {inspection?.warnings.map((w, i) => (
                <div
                  key={i}
                  className="rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-2.5 text-[12px] text-[var(--pc-text-secondary)]"
                >
                  {w}
                </div>
              ))}

              {loading ? (
                <div className="py-10 text-center text-[13px] text-[var(--pc-text-secondary)]">
                  Scanning PDF form fields…
                </div>
              ) : enrichedFields.length === 0 ? (
                <div className="space-y-3 rounded-[12px] border border-dashed border-[var(--pc-divider)] p-5 text-center">
                  <p className="text-[13px] font-medium text-[var(--pc-text)]">
                    No AcroForm fields in this PDF
                  </p>
                  <p className="text-[12px] text-[var(--pc-text-secondary)]">
                    You can still use the Fill & Sign tool on any page, or open a sample fillable form to test validation and sandboxed calculations.
                  </p>
                  <button
                    type="button"
                    onClick={handleCreateSample}
                    className="inline-flex items-center gap-1.5 rounded-full bg-[var(--pc-button)] px-4 py-2 text-[13px] font-medium text-white hover:opacity-95"
                  >
                    <FilePlus2 size={15} />
                    <span>Open Sample Fillable Form</span>
                  </button>
                </div>
              ) : (
                <>
                  {validationIssues.length > 0 && (
                    <div className="rounded-[8px] border border-red-500/30 bg-red-500/10 p-2.5 text-[12px] text-[var(--pc-red)]">
                      {validationIssues.length} validation issue{validationIssues.length === 1 ? '' : 's'} found.
                    </div>
                  )}

                  {enrichedFields.map((field) => {
                    const issue = issueByField.get(field.name);
                    const val = values[field.name];
                    return (
                      <div key={field.name} className="space-y-1">
                        <label className="flex items-center justify-between text-[12.5px] font-medium text-[var(--pc-text)]">
                          <span>
                            {field.name}
                            {field.required && <span className="ml-0.5 text-[var(--pc-red)]">*</span>}
                          </span>
                          {field.calculateScript && (
                            <span className="inline-flex items-center gap-1 rounded bg-[var(--pc-accent-soft)] px-1.5 py-0.5 text-[10px] font-semibold text-[var(--pc-accent)]">
                              <Calculator size={10} />
                              Auto
                            </span>
                          )}
                        </label>

                        {field.kind === 'text' && field.multiline ? (
                          <textarea
                            rows={3}
                            disabled={field.readOnly}
                            value={typeof val === 'string' ? val : ''}
                            onChange={(e) => updateFieldValue(field.name, e.target.value)}
                            className="w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 text-[13px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:outline-none disabled:opacity-60"
                          />
                        ) : field.kind === 'text' ? (
                          <input
                            type="text"
                            disabled={field.readOnly}
                            value={typeof val === 'string' ? val : ''}
                            onChange={(e) => updateFieldValue(field.name, e.target.value)}
                            className="h-9 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:outline-none disabled:opacity-60"
                          />
                        ) : field.kind === 'checkbox' ? (
                          <label className="flex items-center gap-2 rounded-[8px] border border-[var(--pc-divider)] px-3 py-2 text-[13px] text-[var(--pc-text)]">
                            <input
                              type="checkbox"
                              disabled={field.readOnly}
                              checked={val === true}
                              onChange={(e) => updateFieldValue(field.name, e.target.checked)}
                              className="h-4 w-4 accent-[#0265dc]"
                            />
                            <span>{val === true ? 'Checked' : 'Unchecked'}</span>
                          </label>
                        ) : field.kind === 'dropdown' ? (
                          <select
                            disabled={field.readOnly}
                            value={typeof val === 'string' ? val : ''}
                            onChange={(e) => updateFieldValue(field.name, e.target.value)}
                            className="h-9 w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 text-[13px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:outline-none disabled:opacity-60"
                          >
                            <option value="">Select…</option>
                            {(field.options ?? []).map((opt) => (
                              <option key={opt} value={opt}>
                                {opt}
                              </option>
                            ))}
                          </select>
                        ) : field.kind === 'radio' ? (
                          <div className="flex flex-wrap gap-2">
                            {(field.options ?? []).map((opt) => (
                              <label
                                key={opt}
                                className="flex items-center gap-1.5 rounded-[8px] border border-[var(--pc-divider)] px-2.5 py-1.5 text-[12.5px] text-[var(--pc-text)]"
                              >
                                <input
                                  type="radio"
                                  name={`rf-${field.name}`}
                                  disabled={field.readOnly}
                                  checked={val === opt}
                                  onChange={() => updateFieldValue(field.name, opt)}
                                  className="accent-[#0265dc]"
                                />
                                <span>{opt}</span>
                              </label>
                            ))}
                          </div>
                        ) : field.kind === 'optionList' ? (
                          <div className="space-y-1 rounded-[8px] border border-[var(--pc-divider)] p-2">
                            {(field.options ?? []).map((opt) => {
                              const selectedList = Array.isArray(val) ? val : [];
                              const checked = selectedList.includes(opt);
                              return (
                                <label key={opt} className="flex items-center gap-2 text-[12.5px] text-[var(--pc-text)]">
                                  <input
                                    type="checkbox"
                                    checked={checked}
                                    onChange={(e) => {
                                      const next = e.target.checked
                                        ? [...selectedList, opt]
                                        : selectedList.filter((item) => item !== opt);
                                      updateFieldValue(field.name, next);
                                    }}
                                    className="accent-[#0265dc]"
                                  />
                                  <span>{opt}</span>
                                </label>
                              );
                            })}
                          </div>
                        ) : (
                          <div className="rounded-[8px] border border-dashed border-[var(--pc-divider)] px-3 py-2 text-[12px] text-[var(--pc-text-secondary)]">
                            Unsupported field type ({field.rawType || 'unknown'}) — read-only.
                          </div>
                        )}

                        {issue && <p className="text-[11px] text-[var(--pc-red)]">{issue}</p>}
                        {field.calculateScript && (
                          <p className="text-[10.5px] text-[var(--pc-text-tertiary)]">
                            Formula: <code>{field.calculateScript}</code>
                          </p>
                        )}
                      </div>
                    );
                  })}
                </>
              )}
            </div>
          )}

          {activeTab === 'sandbox' && (
            <div className="space-y-3">
              <div className="flex items-start gap-2 rounded-[10px] border border-emerald-500/30 bg-emerald-500/10 p-3 text-[12px] text-[var(--pc-text)]">
                <ShieldCheck size={16} className="mt-0.5 shrink-0 text-emerald-600" />
                <div>
                  <p className="font-semibold">Isolated Zero-Eval Sandbox</p>
                  <p className="mt-0.5 text-[var(--pc-text-secondary)]">
                    Evaluates arithmetic, comparisons, conditionals, and helpers (SUM, PROD, AVG, MIN, MAX, ROUND, IF, getField(&quot;name&quot;).value) with strict step/depth limits. Host globals, DOM, network, storage, eval, and prototypes are blocked.
                  </p>
                </div>
              </div>

              <label className="block space-y-1">
                <span className="text-[12px] font-medium text-[var(--pc-text)]">Expression</span>
                <textarea
                  rows={3}
                  value={calcExpr}
                  onChange={(e) => setCalcExpr(e.target.value)}
                  className="w-full rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-2.5 font-mono text-[12px] text-[var(--pc-text)] focus:border-[var(--pc-accent)] focus:outline-none"
                  placeholder='SUM(10, 20) or getField("quantity").value * 5'
                />
              </label>

              <div className="flex flex-wrap gap-1.5">
                {[
                  ['Calc total', 'ROUND(PROD(quantity, unitPrice), 2)'],
                  ['Sum sample', 'SUM(12, 30, 8)'],
                  ['Test block', 'fetch("https://example.com")'],
                  ['Test proto', 'constructor.prototype'],
                ].map(([lbl, expr]) => (
                  <button
                    key={lbl}
                    type="button"
                    onClick={() => setCalcExpr(expr)}
                    className="rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-2.5 py-1 text-[11px] font-medium text-[var(--pc-text-secondary)] hover:text-[var(--pc-text)]"
                  >
                    {lbl}
                  </button>
                ))}
              </div>

              <button
                type="button"
                onClick={handleRunSandbox}
                className="inline-flex w-full items-center justify-center gap-1.5 rounded-full bg-[var(--pc-button)] px-4 py-2 text-[13px] font-semibold text-white"
              >
                <Play size={14} />
                <span>Evaluate Safely</span>
              </button>

              {sandboxOutput && (
                <div
                  role="status"
                  className={`flex items-start gap-2 rounded-[10px] border p-3 text-[12px] ${
                    sandboxOutput.ok
                      ? 'border-emerald-500/40 bg-emerald-500/10 text-[var(--pc-text)]'
                      : 'border-red-500/40 bg-red-500/10 text-[var(--pc-red)]'
                  }`}
                >
                  {sandboxOutput.ok ? (
                    <CheckCircle2 size={15} className="mt-0.5 shrink-0 text-emerald-600" />
                  ) : (
                    <AlertTriangle size={15} className="mt-0.5 shrink-0" />
                  )}
                  <span className="break-words font-mono text-[11.5px]">{sandboxOutput.message}</span>
                </div>
              )}
            </div>
          )}

          {activeTab === 'limits' && (
            <div className="space-y-2.5">
              <p className="text-[12.5px] text-[var(--pc-text-secondary)]">
                PdfCraft intentionally documents unsupported or restricted PDF annotation and form features:
              </p>
              <ul className="space-y-2 text-[12px] text-[var(--pc-text)]">
                {UNSUPPORTED_PDF_ANNOTATION_FORM_FEATURES.map((item, i) => (
                  <li
                    key={i}
                    className="rounded-[8px] border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-2.5"
                  >
                    {item}
                  </li>
                ))}
              </ul>
            </div>
          )}
        </div>

        {/* Footer actions */}
        {activeTab === 'fields' && enrichedFields.length > 0 && (
          <div className="shrink-0 space-y-2 border-t border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3">
            <label className="flex items-center gap-2 text-[12px] text-[var(--pc-text-secondary)]">
              <input
                type="checkbox"
                checked={flattenOnExport}
                onChange={(e) => setFlattenOnExport(e.target.checked)}
                className="accent-[#0265dc]"
              />
              <span>Flatten form fields in exported copy</span>
            </label>
            <div className="flex gap-2">
              <button
                type="button"
                disabled={exporting || !rawBytes}
                onClick={handleExportPdf}
                className="flex flex-1 items-center justify-center gap-1.5 rounded-full bg-[var(--pc-button)] px-3 py-2 text-[13px] font-semibold text-white disabled:opacity-50"
              >
                <Download size={14} />
                <span>{exporting ? 'Exporting…' : 'Export Filled Copy'}</span>
              </button>
              <button
                type="button"
                onClick={handleExportJson}
                title="Export form values as JSON"
                className="flex h-9 items-center justify-center rounded-full border border-[var(--pc-divider)] px-3 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
              >
                JSON
              </button>
              <label
                title="Import form values JSON"
                className="flex h-9 cursor-pointer items-center justify-center rounded-full border border-[var(--pc-divider)] px-3 text-[12px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
              >
                <Upload size={14} />
                <input type="file" accept="application/json,.json" onChange={handleImportJson} className="hidden" />
              </label>
            </div>
            <p className="text-center text-[10.5px] text-[var(--pc-text-tertiary)]">
              Always saves a copy — your original source PDF is never overwritten.
            </p>
          </div>
        )}
      </aside>
    </div>
  );
}
