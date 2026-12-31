import {
  PDFCheckBox,
  PDFDocument,
  PDFDropdown,
  PDFName,
  PDFOptionList,
  PDFRadioGroup,
  PDFTextField,
  StandardFonts,
  rgb,
} from 'pdf-lib';
import type { FormValueMap } from '../types.ts';
import {
  type AcroFormFieldSpec,
  type AcroFormInspection,
  UNSUPPORTED_PDF_ANNOTATION_FORM_FEATURES,
} from '../forms/acroFormModel.ts';
import {
  type CancellationLike,
  checkCancelled,
  normalizePdfError,
  validatePdfBytes,
} from './pdfCore.ts';

/**
 * Runtime-agnostic AcroForm inspector built on pdf-lib.
 * Detects standard AcroForm fields, flags XFA forms honestly, and extracts current values.
 */
export async function inspectPdfFormsCore(
  bytes: Uint8Array,
  token?: CancellationLike
): Promise<{ inspection: AcroFormInspection; values: FormValueMap }> {
  validatePdfBytes(bytes);
  checkCancelled(token);
  try {
    const pdf = await PDFDocument.load(bytes, { ignoreEncryption: true });
    const warnings: string[] = [];
    const unsupportedFeatures: string[] = [...UNSUPPORTED_PDF_ANNOTATION_FORM_FEATURES];

    // Detect XFA presence without throwing on malformed catalogs
    let hasXfa = false;
    try {
      const acroDict = pdf.catalog.lookupMaybe(PDFName.of('AcroForm'), Object as never) as {
        has?: (k: PDFName) => boolean;
      } | undefined;
      if (acroDict && typeof acroDict.has === 'function' && acroDict.has(PDFName.of('XFA'))) {
        hasXfa = true;
        warnings.push('This PDF contains an XFA form dictionary. XFA dynamic layouts are not supported; only standard AcroForm fields can be filled.');
      }
    } catch {
      // Malformed AcroForm dict handled gracefully
    }

    let rawFields: ReturnType<ReturnType<PDFDocument['getForm']>['getFields']> = [];
    try {
      rawFields = pdf.getForm().getFields();
    } catch (err) {
      warnings.push(
        `Form dictionary could not be fully parsed: ${err instanceof Error ? err.message : 'unknown error'}.`
      );
      return {
        inspection: {
          hasForm: false,
          hasXfa,
          fields: [],
          warnings,
          unsupportedFeatures,
        },
        values: {},
      };
    }

    const fields: AcroFormFieldSpec[] = [];
    const values: FormValueMap = {};

    for (const f of rawFields) {
      checkCancelled(token);
      let name = '';
      try {
        name = f.getName();
      } catch {
        continue;
      }
      if (!name) continue;

      let readOnly = false;
      try {
        readOnly = f.isReadOnly();
      } catch {
        readOnly = false;
      }

      if (f instanceof PDFTextField) {
        let current = '';
        let multiline = false;
        let maxLength: number | undefined;
        try {
          current = f.getText() ?? '';
          multiline = f.isMultiline();
          maxLength = f.getMaxLength();
        } catch {
          // Malformed text field entry
        }
        fields.push({
          name,
          kind: 'text',
          readOnly,
          multiline,
          defaultValue: current,
          validation: maxLength ? { maxLength } : undefined,
        });
        values[name] = current;
      } else if (f instanceof PDFCheckBox) {
        let checked = false;
        try {
          checked = f.isChecked();
        } catch {
          checked = false;
        }
        fields.push({
          name,
          kind: 'checkbox',
          readOnly,
          defaultValue: checked,
        });
        values[name] = checked;
      } else if (f instanceof PDFRadioGroup) {
        let options: string[] = [];
        let selected = '';
        try {
          options = f.getOptions();
          selected = f.getSelected() ?? '';
        } catch {
          // Ignore malformed radio option entries
        }
        fields.push({
          name,
          kind: 'radio',
          options,
          readOnly,
          defaultValue: selected,
        });
        values[name] = selected;
      } else if (f instanceof PDFDropdown) {
        let options: string[] = [];
        let selected: string[] = [];
        try {
          options = f.getOptions();
          selected = f.getSelected();
        } catch {
          // Ignore malformed dropdown entries
        }
        fields.push({
          name,
          kind: 'dropdown',
          options,
          readOnly,
          defaultValue: selected[0] ?? '',
        });
        values[name] = selected[0] ?? '';
      } else if (f instanceof PDFOptionList) {
        let options: string[] = [];
        let selected: string[] = [];
        try {
          options = f.getOptions();
          selected = f.getSelected();
        } catch {
          // Ignore malformed option list entries
        }
        fields.push({
          name,
          kind: 'optionList',
          options,
          readOnly,
          defaultValue: selected,
        });
        values[name] = selected;
      } else {
        const rawType = f.constructor?.name ?? 'UnknownField';
        fields.push({
          name,
          kind: 'unsupported',
          readOnly: true,
          rawType,
        });
        warnings.push(`Field "${name}" (${rawType}) is read-only or unsupported for direct editing.`);
      }
    }

    return {
      inspection: {
        hasForm: fields.length > 0,
        hasXfa,
        fields,
        warnings,
        unsupportedFeatures,
      },
      values,
    };
  } catch (err) {
    throw normalizePdfError(err, 'inspect PDF form fields');
  }
}

/**
 * Applies validated form values to a copy of the source PDF and returns new PDF bytes.
 * Never mutates the input `bytes` array.
 */
export async function fillAndExportPdfFormCore(
  bytes: Uint8Array,
  values: FormValueMap,
  options?: { flatten?: boolean },
  token?: CancellationLike
): Promise<{ bytes: Uint8Array; appliedCount: number; skippedFields: string[] }> {
  validatePdfBytes(bytes);
  checkCancelled(token);
  try {
    const pdf = await PDFDocument.load(bytes.slice(), { ignoreEncryption: true });
    const form = pdf.getForm();
    const fields = form.getFields();
    let appliedCount = 0;
    const skippedFields: string[] = [];

    for (const f of fields) {
      checkCancelled(token);
      const name = f.getName();
      if (!Object.prototype.hasOwnProperty.call(values, name)) continue;
      const val = values[name];
      try {
        if (f instanceof PDFTextField) {
          f.setText(typeof val === 'string' ? val : Array.isArray(val) ? val.join(', ') : val ? 'Yes' : '');
          appliedCount++;
        } else if (f instanceof PDFCheckBox) {
          if (val === true || val === 'true' || val === 'Yes') f.check();
          else f.uncheck();
          appliedCount++;
        } else if (f instanceof PDFRadioGroup) {
          if (typeof val === 'string' && val.trim() && f.getOptions().includes(val)) {
            f.select(val);
            appliedCount++;
          } else if (typeof val === 'string' && !val.trim()) {
            f.clear();
            appliedCount++;
          }
        } else if (f instanceof PDFDropdown) {
          if (typeof val === 'string' && val.trim() && f.getOptions().includes(val)) {
            f.select(val);
            appliedCount++;
          } else if (typeof val === 'string' && !val.trim()) {
            f.clear();
            appliedCount++;
          }
        } else if (f instanceof PDFOptionList) {
          if (Array.isArray(val)) {
            const valid = val.filter((item) => f.getOptions().includes(item));
            if (valid.length > 0) f.select(valid);
            else f.clear();
            appliedCount++;
          } else if (typeof val === 'string' && val.trim() && f.getOptions().includes(val)) {
            f.select([val]);
            appliedCount++;
          }
        } else {
          skippedFields.push(name);
        }
      } catch {
        skippedFields.push(name);
      }
    }

    if (options?.flatten) {
      try {
        const font = await pdf.embedFont(StandardFonts.Helvetica);
        form.updateFieldAppearances(font);
      } catch {
        // Proceed with flatten even if appearance refresh fails on exotic fields
      }
      form.flatten();
    }

    const saved = await pdf.save();
    return { bytes: saved, appliedCount, skippedFields };
  } catch (err) {
    throw normalizePdfError(err, 'fill and export PDF form');
  }
}

/**
 * Generates a realistic fillable AcroForm PDF (text fields, checkbox, radio group, dropdown)
 * for offline testing, demos, and verification.
 */
export async function createSampleAcroFormPdfCore(): Promise<Uint8Array> {
  const pdf = await PDFDocument.create();
  const font = await pdf.embedFont(StandardFonts.Helvetica);
  const bold = await pdf.embedFont(StandardFonts.HelveticaBold);
  const page = pdf.addPage([612, 792]);
  const form = pdf.getForm();

  page.drawText('PdfCraft Sample Fillable Order Form', {
    x: 48,
    y: 740,
    size: 18,
    font: bold,
    color: rgb(0.1, 0.14, 0.2),
  });
  page.drawText('Fill fields directly in PdfCraft Forms panel with validation & safe calculations.', {
    x: 48,
    y: 718,
    size: 10.5,
    font,
    color: rgb(0.35, 0.4, 0.48),
  });

  const label = (text: string, y: number) => {
    page.drawText(text, { x: 48, y, size: 11, font: bold, color: rgb(0.15, 0.18, 0.22) });
  };

  label('Full Name', 666);
  const fullName = form.createTextField('fullName');
  fullName.setText('');
  fullName.addToPage(page, { x: 180, y: 658, width: 260, height: 24 });

  label('Email Address', 626);
  const email = form.createTextField('email');
  email.setText('');
  email.addToPage(page, { x: 180, y: 618, width: 260, height: 24 });

  label('Quantity', 586);
  const quantity = form.createTextField('quantity');
  quantity.setText('2');
  quantity.addToPage(page, { x: 180, y: 578, width: 100, height: 24 });

  label('Unit Price ($)', 546);
  const unitPrice = form.createTextField('unitPrice');
  unitPrice.setText('25');
  unitPrice.addToPage(page, { x: 180, y: 538, width: 100, height: 24 });

  label('Total ($)', 506);
  const total = form.createTextField('total');
  total.setText('50');
  total.addToPage(page, { x: 180, y: 498, width: 100, height: 24 });

  label('Department', 466);
  const department = form.createDropdown('department');
  department.addOptions(['Engineering', 'Design', 'Operations', 'Finance']);
  department.select('Engineering');
  department.addToPage(page, { x: 180, y: 458, width: 200, height: 24 });

  label('Priority', 424);
  const priority = form.createRadioGroup('priority');
  priority.addOptionToPage('Standard', page, { x: 180, y: 420, width: 14, height: 14 });
  page.drawText('Standard', { x: 200, y: 422, size: 10.5, font });
  priority.addOptionToPage('Urgent', page, { x: 270, y: 420, width: 14, height: 14 });
  page.drawText('Urgent', { x: 290, y: 422, size: 10.5, font });
  priority.select('Standard');

  label('Approve Order', 382);
  const approve = form.createCheckBox('approve');
  approve.addToPage(page, { x: 180, y: 378, width: 16, height: 16 });
  page.drawText('I confirm this order is accurate.', { x: 204, y: 381, size: 10.5, font });

  label('Notes', 340);
  const notes = form.createTextField('notes');
  notes.enableMultiline();
  notes.addToPage(page, { x: 180, y: 268, width: 320, height: 80 });

  form.updateFieldAppearances(font);
  return pdf.save();
}
