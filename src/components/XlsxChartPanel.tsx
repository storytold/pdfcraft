import { useState } from 'react';
import { BarChart3, Plus, Trash2, X } from 'lucide-react';
import {
  nextXlsxId,
  normalizeRange,
  rangeToRef,
  type XlsxChartDef,
  type XlsxChartType,
  type XlsxRange,
  type XlsxSheet,
  type XlsxWorkbook,
} from '../xlsx/xlsxModel';
import { extractChartSeriesData } from '../xlsx/xlsxPdfExport';

interface XlsxChartPanelProps {
  workbook: XlsxWorkbook;
  activeSheet: XlsxSheet;
  selection: XlsxRange;
  onAddChart: (chart: XlsxChartDef) => void;
  onDeleteChart: (chartId: string) => void;
  onClose: () => void;
}

const CHART_PALETTE = ['#2563EB', '#0F766E', '#D97706', '#7C3AED', '#DC2626', '#0891B2'];

function SvgChartView({ workbook, chart }: { workbook: XlsxWorkbook; chart: XlsxChartDef }) {
  const { labels, series } = extractChartSeriesData(workbook, chart);
  const maxVal = Math.max(1, ...series.flatMap((s) => s.values.map((v) => Math.max(0, v))));
  const W = 300;
  const H = 172;
  const padL = 40;
  const padR = 12;
  const padT = 16;
  const padB = 30;
  const plotW = W - padL - padR;
  const plotH = H - padT - padB;

  if (series.length === 0 || labels.length === 0) {
    return (
      <div className="flex h-36 items-center justify-center rounded-lg border border-dashed border-[var(--pc-divider)] text-[12px] text-[var(--pc-text-secondary)]">
        No numeric data in range
      </div>
    );
  }

  if (chart.type === 'pie') {
    const vals = series[0]!.values.map((v) => Math.max(0, v));
    const total = vals.reduce((a, b) => a + b, 0) || 1;
    const cx = 82;
    const cy = 84;
    const r = 62;
    let angle = -Math.PI / 2;

    const slices = vals.map((v, i) => {
      const frac = v / total;
      const start = angle;
      const end = start + frac * Math.PI * 2;
      angle = end;
      const x1 = cx + r * Math.cos(start);
      const y1 = cy + r * Math.sin(start);
      const x2 = cx + r * Math.cos(end);
      const y2 = cy + r * Math.sin(end);
      const large = frac > 0.5 ? 1 : 0;
      const d =
        frac >= 0.9999
          ? `M ${cx} ${cy - r} A ${r} ${r} 0 1 1 ${cx - 0.01} ${cy - r} Z`
          : `M ${cx} ${cy} L ${x1} ${y1} A ${r} ${r} 0 ${large} 1 ${x2} ${y2} Z`;
      return { d, color: CHART_PALETTE[i % CHART_PALETTE.length]!, label: labels[i] ?? `${i + 1}`, pct: (frac * 100).toFixed(1) };
    });

    return (
      <div className="flex items-center gap-2">
        <svg viewBox={`0 0 164 168`} className="h-36 w-36 shrink-0" role="img" aria-label={chart.title}>
          {slices.map((sl, i) => (
            <path key={i} d={sl.d} fill={sl.color} stroke="#ffffff" strokeWidth={1.2} />
          ))}
        </svg>
        <ul className="min-w-0 flex-1 space-y-1 text-[11px] text-[var(--pc-text-secondary)]">
          {slices.slice(0, 6).map((sl, i) => (
            <li key={i} className="flex items-center gap-1.5">
              <span className="h-2.5 w-2.5 shrink-0 rounded-sm" style={{ backgroundColor: sl.color }} />
              <span className="truncate">{sl.label}</span>
              <span className="ml-auto shrink-0 font-medium text-[var(--pc-text)]">{sl.pct}%</span>
            </li>
          ))}
        </ul>
      </div>
    );
  }

  return (
    <div>
      <svg viewBox={`0 0 ${W} ${H}`} className="w-full" role="img" aria-label={chart.title}>
        {/* Y ticks */}
        {[0, 0.5, 1].map((t) => {
          const y = padT + plotH * (1 - t);
          return (
            <g key={t}>
              <line x1={padL} y1={y} x2={padL + plotW} y2={y} stroke="currentColor" className="text-slate-200 dark:text-slate-700" strokeWidth={0.8} />
              <text x={padL - 4} y={y + 3} textAnchor="end" fontSize={8.5} className="fill-slate-400">
                {Math.round(maxVal * t).toLocaleString('en-US')}
              </text>
            </g>
          );
        })}

        {chart.type === 'column' &&
          labels.map((lbl, idx) => {
            const gW = plotW / Math.max(1, labels.length);
            const bW = Math.min(22, (gW * 0.72) / Math.max(1, series.length));
            const gx = padL + idx * gW + (gW - bW * series.length) / 2;
            return (
              <g key={idx}>
                {series.map((s, si) => {
                  const val = Math.max(0, s.values[idx] ?? 0);
                  const h = (val / maxVal) * plotH;
                  return (
                    <rect
                      key={si}
                      x={gx + si * bW}
                      y={padT + plotH - h}
                      width={Math.max(2, bW - 1)}
                      height={h}
                      rx={1.5}
                      fill={s.colorHex.startsWith('#') ? s.colorHex : `#${s.colorHex}`}
                    />
                  );
                })}
                <text x={padL + idx * gW + gW / 2} y={H - 12} textAnchor="middle" fontSize={8} className="fill-slate-500">
                  {lbl.length > 9 ? `${lbl.slice(0, 8)}…` : lbl}
                </text>
              </g>
            );
          })}

        {chart.type === 'bar' &&
          labels.map((lbl, idx) => {
            const rH = plotH / Math.max(1, labels.length);
            const bH = Math.min(14, (rH * 0.72) / Math.max(1, series.length));
            const gy = padT + idx * rH + (rH - bH * series.length) / 2;
            return (
              <g key={idx}>
                {series.map((s, si) => {
                  const val = Math.max(0, s.values[idx] ?? 0);
                  const w = (val / maxVal) * plotW;
                  return (
                    <rect
                      key={si}
                      x={padL}
                      y={gy + si * bH}
                      width={Math.max(2, w)}
                      height={Math.max(2, bH - 1)}
                      rx={1.5}
                      fill={s.colorHex.startsWith('#') ? s.colorHex : `#${s.colorHex}`}
                    />
                  );
                })}
                <text x={padL - 4} y={gy + bH * 0.75} textAnchor="end" fontSize={7.8} className="fill-slate-500">
                  {lbl.length > 8 ? `${lbl.slice(0, 7)}…` : lbl}
                </text>
              </g>
            );
          })}

        {chart.type === 'line' && (
          <>
            {series.map((s, si) => {
              const step = labels.length > 1 ? plotW / (labels.length - 1) : plotW;
              const pts = s.values
                .slice(0, labels.length)
                .map((v, i) => `${padL + i * step},${padT + plotH - (Math.max(0, v) / maxVal) * plotH}`)
                .join(' ');
              const col = s.colorHex.startsWith('#') ? s.colorHex : `#${s.colorHex}`;
              return (
                <g key={si}>
                  <polyline points={pts} fill="none" stroke={col} strokeWidth={2} strokeLinejoin="round" />
                  {s.values.slice(0, labels.length).map((v, i) => (
                    <circle
                      key={i}
                      cx={padL + i * step}
                      cy={padT + plotH - (Math.max(0, v) / maxVal) * plotH}
                      r={2.5}
                      fill={col}
                    />
                  ))}
                </g>
              );
            })}
            {labels.map((lbl, idx) => {
              const step = labels.length > 1 ? plotW / (labels.length - 1) : plotW;
              if (labels.length > 8 && idx % 2 === 1) return null;
              return (
                <text key={idx} x={padL + idx * step} y={H - 12} textAnchor="middle" fontSize={8} className="fill-slate-500">
                  {lbl.slice(0, 6)}
                </text>
              );
            })}
          </>
        )}
      </svg>
      {series.length > 1 && (
        <div className="mt-1 flex flex-wrap gap-2 text-[11px] text-[var(--pc-text-secondary)]">
          {series.map((s, i) => (
            <span key={i} className="flex items-center gap-1">
              <span className="h-2 w-2 rounded-sm" style={{ backgroundColor: s.colorHex.startsWith('#') ? s.colorHex : `#${s.colorHex}` }} />
              {s.name}
            </span>
          ))}
        </div>
      )}
    </div>
  );
}

export function XlsxChartPanel({
  workbook,
  activeSheet,
  selection,
  onAddChart,
  onDeleteChart,
  onClose,
}: XlsxChartPanelProps) {
  const [title, setTitle] = useState('New Chart');
  const [chartType, setChartType] = useState<XlsxChartType>('column');
  const nr = normalizeRange(selection);
  const canCreate = nr.endCol > nr.startCol || nr.endRow > nr.startRow;

  const handleCreate = () => {
    const valCol = nr.endCol > nr.startCol ? nr.endCol : nr.startCol;
    const catCol = nr.startCol;
    const startDataRow = nr.endRow > nr.startRow ? nr.startRow : nr.startRow;
    const chart: XlsxChartDef = {
      id: nextXlsxId('ch'),
      title: title.trim() || 'Chart',
      type: chartType,
      sheetName: activeSheet.name,
      categoriesRange: { startRow: startDataRow, startCol: catCol, endRow: nr.endRow, endCol: catCol },
      series: [
        {
          name: 'Values',
          valuesRange: { startRow: startDataRow, startCol: valCol, endRow: nr.endRow, endCol: valCol },
          colorHex: '2563EB',
        },
      ],
    };
    onAddChart(chart);
  };

  return (
    <aside className="no-print w-full shrink-0 overflow-y-auto border-l border-[var(--pc-divider)] bg-[var(--pc-surface)] p-4 sm:w-80">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2">
          <BarChart3 size={17} className="text-[var(--pc-accent)]" />
          <h2 className="text-[14px] font-semibold text-[var(--pc-label)]">Charts</h2>
        </div>
        <button
          type="button"
          aria-label="Close charts panel"
          onClick={onClose}
          className="rounded-full p-1 hover:bg-[var(--pc-surface-raised)]"
        >
          <X size={16} />
        </button>
      </div>

      <div className="mt-3 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3 text-[12px]">
        <div className="font-semibold text-[var(--pc-label)]">Create from selection ({rangeToRef(nr)})</div>
        <input
          type="text"
          value={title}
          onChange={(e) => setTitle(e.target.value)}
          placeholder="Chart title"
          className="mt-2 h-8 w-full rounded-lg border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 text-[12.5px]"
        />
        <div className="mt-2 grid grid-cols-4 gap-1">
          {(['column', 'bar', 'line', 'pie'] as XlsxChartType[]).map((t) => (
            <button
              key={t}
              type="button"
              onClick={() => setChartType(t)}
              className={`h-7 rounded-md border capitalize ${
                chartType === t
                  ? 'border-[var(--pc-accent)] bg-[var(--pc-accent-soft)] font-semibold text-[var(--pc-accent)]'
                  : 'border-[var(--pc-divider)] bg-[var(--pc-surface)] text-[var(--pc-text-secondary)]'
              }`}
            >
              {t}
            </button>
          ))}
        </div>
        <button
          type="button"
          disabled={!canCreate}
          onClick={handleCreate}
          className="mt-2.5 flex h-8 w-full items-center justify-center gap-1 rounded-full bg-[var(--pc-button)] text-[12px] font-semibold text-white disabled:opacity-40"
        >
          <Plus size={14} />
          Add chart
        </button>
      </div>

      <div className="mt-4 space-y-3">
        {activeSheet.charts.length === 0 ? (
          <p className="text-[12.5px] text-[var(--pc-text-secondary)]">
            No charts on “{activeSheet.name}”. Select labels and numbers, then click Add chart.
          </p>
        ) : (
          activeSheet.charts.map((ch) => (
            <div key={ch.id} className="rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3">
              <div className="mb-2 flex items-center justify-between gap-2">
                <span className="truncate text-[13px] font-semibold text-[var(--pc-label)]">{ch.title}</span>
                <button
                  type="button"
                  aria-label={`Delete chart ${ch.title}`}
                  onClick={() => onDeleteChart(ch.id)}
                  className="rounded p-1 text-red-500 hover:bg-red-50 dark:hover:bg-red-950/40"
                >
                  <Trash2 size={13} />
                </button>
              </div>
              <SvgChartView workbook={workbook} chart={ch} />
            </div>
          ))
        )}
      </div>
    </aside>
  );
}
