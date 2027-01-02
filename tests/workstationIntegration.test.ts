import { describe, expect, it } from 'bun:test';
import { readFileSync, existsSync } from 'node:fs';
import { join } from 'node:path';
import {
  ALL_DOCUMENT_FORMATS,
  SUPPORTED_OPEN_ACCEPT,
  buildUnifiedSavePlan,
  getCapabilitiesForFormat,
  getMimeTypeForFormat,
  getWorkspaceForFormat,
  inferFormatFromFileName,
  resolveWorkspaceRoute,
} from '../src/document/index.ts';
import { DEFAULT_SEARCH_PRIVACY, inferFormatFromName } from '../src/library/localLibrary.ts';
import { DEFAULT_AI_MODEL_STATE } from '../src/ai/aiModelStorageBridge.ts';
import { createDefaultSyncPersistedState } from '../src/sync/syncTypes.ts';

const ROOT = join(import.meta.dir, '..');

describe('PC-030 Workstation Integration', () => {
  it('routes every one of the 19 supported document formats to a valid workspace', () => {
    expect(ALL_DOCUMENT_FORMATS.length).toBe(19);
    for (const fmt of ALL_DOCUMENT_FORMATS) {
      const route = getWorkspaceForFormat(fmt);
      expect(route.workspace).not.toBe('unsupported');
      expect(getMimeTypeForFormat(fmt)).not.toBe('application/octet-stream');
      expect(getCapabilitiesForFormat(fmt).format).toBe(fmt);
    }
  });

  it('routes txt, csv, markdown, and html safely to extended-preview instead of pdf-viewer', () => {
    const enc = new TextEncoder();
    for (const [name, sample, expected] of [
      ['notes.txt', 'hello world', 'txt'],
      ['sheet.csv', 'a,b\n1,2', 'csv'],
      ['readme.md', '# Heading', 'markdown'],
      ['page.html', '<html><script>alert(1)</script></html>', 'html'],
    ] as const) {
      const route = resolveWorkspaceRoute(enc.encode(sample), name);
      expect(route.format).toBe(expected);
      expect(route.workspace).toBe('extended-preview');
      expect(route.preservesNativeStructure).toBe(true);
    }
  });

  it('exposes every supported file extension in SUPPORTED_OPEN_ACCEPT', () => {
    const expectedExts = [
      '.pdf', '.docx', '.xlsx', '.pptx',
      '.rtf', '.odt', '.ods', '.odp', '.epub',
      '.xml', '.json', '.tsv', '.csv',
      '.md', '.markdown', '.txt', '.html', '.htm',
      '.png', '.jpg', '.jpeg', '.webp',
    ];
    for (const ext of expectedExts) {
      expect(SUPPORTED_OPEN_ACCEPT.includes(ext)).toBe(true);
    }
  });

  it('keeps inferFormatFromName aligned with inferFormatFromFileName aliases', () => {
    const samples = [
      'a.pdf', 'b.docx', 'c.xlsx', 'd.pptx',
      'e.md', 'f.markdown', 'g.jpeg', 'h.jpg',
      'i.htm', 'j.html', 'k.tab', 'l.tsv',
      'm.log', 'n.txt', 'o.csv', 'p.xml', 'q.json',
      'r.rtf', 's.odt', 't.ods', 'u.odp', 'v.epub',
    ];
    for (const name of samples) {
      expect(inferFormatFromName(name)).toBe(inferFormatFromFileName(name));
    }
  });

  it('enforces safe non-destructive save defaults and blocks cross-format overwrite', () => {
    const plan = buildUnifiedSavePlan({ sourceFormat: 'docx' });
    expect(plan.mode).toBe('copy');
    expect(plan.preservesOriginalExtension).toBe(true);
    expect(() =>
      buildUnifiedSavePlan({ sourceFormat: 'docx', targetFormat: 'pdf', mode: 'overwrite' })
    ).toThrow();
  });

  it('keeps all network-capable subsystems strictly opt-in and local-only by default', () => {
    expect(DEFAULT_AI_MODEL_STATE.networkDiscoveryEnabled).toBe(false);
    expect(DEFAULT_SEARCH_PRIVACY.indexContent).toBe(false);
    const syncState = createDefaultSyncPersistedState();
    expect(syncState.config.enabled).toBe(false);
    expect(syncState.config.uploadAuthorized).toBe(false);
    expect(syncState.config.providerId).toBe('local-folder');
    expect(syncState.config.rememberCredentials).toBe(false);
  });

  it('removes duplicate legacy components and wires ErrorBoundary + shared Escape handlers', () => {
    expect(existsSync(join(ROOT, 'src/components/BottomNav.tsx'))).toBe(false);
    expect(existsSync(join(ROOT, 'src/components/FilesView.tsx'))).toBe(false);
    expect(existsSync(join(ROOT, 'src/components/SearchView.tsx'))).toBe(false);

    const mainTsx = readFileSync(join(ROOT, 'src/main.tsx'), 'utf8');
    expect(mainTsx.includes('AppErrorBoundary')).toBe(true);

    const appTsx = readFileSync(join(ROOT, 'src/App.tsx'), 'utf8');
    expect(appTsx.includes('SUPPORTED_OPEN_ACCEPT')).toBe(true);
    expect(appTsx.includes('storeDocumentByRoute')).toBe(true);
    expect(appTsx.includes('SettingsModal')).toBe(false);
    expect(appTsx.includes('onOpenModelHub={() => setModelHubOpen(true)}')).toBe(true);
    expect(appTsx.includes('else if (modelHubOpen)')).toBe(true);
    expect(appTsx.includes('else if (syncManagerOpen)')).toBe(true);
    expect(appTsx.includes('else if (backupOpen)')).toBe(true);
    expect(appTsx.includes('else if (proToolkit.open)')).toBe(true);
    expect(appTsx.includes('else if (ocrState.open)')).toBe(true);

    const aiHubTsx = readFileSync(join(ROOT, 'src/components/AiModelHubModal.tsx'), 'utf8');
    expect(aiHubTsx.includes("e.key !== 'Escape'")).toBe(true);
  });
});
