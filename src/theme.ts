export const ToolHues = {
  combine: '#8F8CF5',
  compress: '#3CC8C2',
  protect: '#8F8CF5',
  organize: '#9FD848',
  crop: '#6E9BF2',
  ocr: '#5BCB6B',
  create: '#F2615C',
  text: '#F2A93B',
  scan: '#3CC8C2',
  read: '#6E9BF2',
  edit: '#EC5BA6',
  export: '#F2615C',
  sign: '#9B7CF2',
  comment: '#F2A93B',
  redact: '#F2615C',
} as const;

export function tileTint(hex: string, dark: boolean): string {
  const clean = hex.replace('#', '');
  const r = parseInt(clean.slice(0, 2), 16);
  const g = parseInt(clean.slice(2, 4), 16);
  const b = parseInt(clean.slice(4, 6), 16);
  if (dark) {
    const nr = Math.round(r * 0.22 + 0.07 * 255);
    const ng = Math.round(g * 0.22 + 0.07 * 255);
    const nb = Math.round(b * 0.22 + 0.09 * 255);
    return `rgb(${nr}, ${ng}, ${nb})`;
  }
  const nr = Math.round(r * 0.12 + 0.88 * 255);
  const ng = Math.round(g * 0.12 + 0.88 * 255);
  const nb = Math.round(b * 0.12 + 0.88 * 255);
  return `rgb(${nr}, ${ng}, ${nb})`;
}

export function formatBytes(bytes: number): string {
  if (bytes <= 0) return '';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function formatWhen(ts: number): string {
  const now = Date.now();
  if (now - ts < 60_000) return 'Just now';
  const d = new Date(ts);
  const today = new Date();
  if (
    d.getFullYear() === today.getFullYear() &&
    d.getMonth() === today.getMonth() &&
    d.getDate() === today.getDate()
  ) {
    return d.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
  }
  const yest = new Date(today);
  yest.setDate(today.getDate() - 1);
  if (
    d.getFullYear() === yest.getFullYear() &&
    d.getMonth() === yest.getMonth() &&
    d.getDate() === yest.getDate()
  ) {
    return 'Yesterday';
  }
  return d.toLocaleDateString([], { month: 'short', day: 'numeric', year: 'numeric' });
}
