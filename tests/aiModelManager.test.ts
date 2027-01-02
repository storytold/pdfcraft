import { describe, expect, it } from 'bun:test';
import {
  canActivateModel,
  estimateModelRuntimeRamMb,
  evaluateDeviceProfile,
  validateModelCompatibility,
} from '../src/ai/aiModelTypes.ts';
import {
  buildSyntheticGgufBytes,
  computeModelSha256Hex,
  parseAndValidateGguf,
} from '../src/ai/ggufValidator.ts';
import {
  CURATED_AI_MODEL_CATALOG,
  evaluateAndFilterCatalog,
  validateModelDownloadUrl,
} from '../src/ai/modelCatalog.ts';
import {
  AIModelDownloadManager,
  activateModel,
  computeStorageSummary,
  deactivateModel,
  removeModel,
  restorePreviousVersion,
  runModelHealthCheck,
  validateAndInstallModelBytes,
} from '../src/ai/modelPipeline.ts';
import { DEFAULT_AI_MODEL_STATE } from '../src/ai/aiModelStorageBridge.ts';

const balancedDevice = evaluateDeviceProfile({
  totalRamGb: 6,
  availableRamGb: 3.6,
  cpuCores: 8,
  abi: 'arm64-v8a',
  availableStorageMb: 8192,
});

const lowDevice = evaluateDeviceProfile({
  totalRamGb: 4,
  availableRamGb: 1.8,
  cpuCores: 4,
  abi: 'arm64-v8a',
  availableStorageMb: 4096,
});

describe('PC-022 GGUF validator & security hardening', () => {
  it('parses valid synthetic GGUF v3 metadata accurately', () => {
    const bytes = buildSyntheticGgufBytes({
      architecture: 'qwen3',
      name: 'Qwen3-1.7B-Test',
      fileTypeCode: 15, // Q4_K_M
      contextLength: 4096,
      embeddingLength: 2048,
      blockCount: 28,
    });
    const res = parseAndValidateGguf(bytes, { fileName: 'Qwen3-1.7B-Q4_K_M.gguf' });
    expect(res.ok).toBe(true);
    expect(res.metadata?.version).toBe(3);
    expect(res.metadata?.architecture).toBe('qwen3');
    expect(res.metadata?.name).toBe('Qwen3-1.7B-Test');
    expect(res.metadata?.quantization).toBe('Q4_K_M');
    expect(res.metadata?.contextLength).toBe(4096);
    expect(res.metadata?.embeddingLength).toBe(2048);
    expect(res.metadata?.blockCount).toBe(28);
  });

  it('blocks executable, archive, pickle, script, and PDF payloads', () => {
    const badSamples: Array<[string, Uint8Array]> = [
      ['ELF', new Uint8Array([0x7f, 0x45, 0x4c, 0x46, 0, 0, 0, 0])],
      ['MZ', new Uint8Array([0x4d, 0x5a, 0x90, 0x00])],
      ['DEX', new Uint8Array([0x64, 0x65, 0x78, 0x0a, 0x30, 0x33, 0x35, 0x00])],
      ['ZIP/PT', new Uint8Array([0x50, 0x4b, 0x03, 0x04, 0, 0, 0, 0])],
      ['Pickle', new Uint8Array([0x80, 0x04, 0x95, 0x00])],
      ['Script', new Uint8Array([0x23, 0x21, 0x2f, 0x62, 0x69, 0x6e])],
      ['PDF', new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d, 0x31])],
    ];
    for (const [label, sample] of badSamples) {
      const res = parseAndValidateGguf(sample, { fileName: `${label}.gguf` });
      expect(res.ok).toBe(false);
    }
  });

  it('blocks path traversal filenames and unsafe model extensions', () => {
    const valid = buildSyntheticGgufBytes({ architecture: 'llama' });
    expect(parseAndValidateGguf(valid, { fileName: '../evil.gguf' }).ok).toBe(false);
    expect(parseAndValidateGguf(valid, { fileName: 'dir/model.gguf' }).ok).toBe(false);
    expect(parseAndValidateGguf(valid, { fileName: 'model\u0000.gguf' }).ok).toBe(false);
    expect(parseAndValidateGguf(valid, { fileName: 'model.pt' }).ok).toBe(false);
    expect(parseAndValidateGguf(valid, { fileName: 'weights.pkl' }).ok).toBe(false);
    expect(parseAndValidateGguf(valid, { fileName: 'native.so' }).ok).toBe(false);
    expect(parseAndValidateGguf(valid, { fileName: 'model.safetensors' }).ok).toBe(false);
  });

  it('rejects truncated headers and overflowing tensor offsets', () => {
    expect(parseAndValidateGguf(new Uint8Array(12)).ok).toBe(false);
    const badOffset = buildSyntheticGgufBytes({
      architecture: 'qwen3',
      tensorOffsetOverride: 9_999_999,
      payloadBytes: 16,
    });
    const res = parseAndValidateGguf(badOffset, { totalFileSize: badOffset.byteLength });
    expect(res.ok).toBe(false);
    expect(res.error).toContain('tensor offset');
  });

  it('marks unsupported architecture as requires-dependencies and blocks activation', async () => {
    const bytes = buildSyntheticGgufBytes({ architecture: 'future-x99', name: 'Unknown Arch' });
    const install = await validateAndInstallModelBytes({
      bytes,
      fileName: 'future-x99.gguf',
      origin: 'manual-import',
      device: balancedDevice,
      existingModels: [],
    });
    expect(install.ok).toBe(true);
    if (!install.ok) return;
    expect(install.record.compatibility.state).toBe('requires-dependencies');
    expect(install.record.compatibility.canActivate).toBe(false);
    expect(canActivateModel(install.record)).toBe(false);

    const act = activateModel(install.nextModels, install.record.id);
    expect(act.ok).toBe(false);
  });
});

describe('PC-022 Device suitability & catalog filtering', () => {
  it('scales estimated RAM with KV cache / context window, not just weight size', () => {
    const smallCtx = estimateModelRuntimeRamMb({
      fileSizeBytes: 1000 * 1024 * 1024,
      category: 'llm',
      contextLength: 1024,
      blockCount: 28,
      embeddingLength: 2048,
    });
    const largeCtx = estimateModelRuntimeRamMb({
      fileSizeBytes: 1000 * 1024 * 1024,
      category: 'llm',
      contextLength: 8192,
      blockCount: 28,
      embeddingLength: 2048,
    });
    expect(largeCtx).toBeGreaterThan(smallCtx + 150);
  });

  it('classifies low-resource vs balanced vs performance and warns on 32-bit ABI', () => {
    expect(lowDevice.recommendedProfile).toBe('low-resource');
    expect(balancedDevice.recommendedProfile).toBe('balanced');
    const perf = evaluateDeviceProfile({ totalRamGb: 12, availableRamGb: 7.5, cpuCores: 8, abi: 'arm64-v8a' });
    expect(perf.recommendedProfile).toBe('performance');

    const arm32 = evaluateDeviceProfile({ totalRamGb: 4, availableRamGb: 2.0, cpuCores: 4, abi: 'armeabi-v7a' });
    const compat = validateModelCompatibility({
      format: 'gguf',
      architecture: 'qwen3',
      fileSizeBytes: 400 * 1024 * 1024,
      category: 'llm',
      license: 'Apache-2.0',
      headerValid: true,
      device: arm32,
    });
    expect(compat.canActivate).toBe(false);
  });

  it('filters catalog accurately by query, category, and compatibility', () => {
    const embeds = evaluateAndFilterCatalog(CURATED_AI_MODEL_CATALOG, balancedDevice, {
      category: 'embedding',
    });
    expect(embeds.length).toBeGreaterThanOrEqual(2);
    expect(embeds.every((e) => e.entry.category === 'embedding')).toBe(true);

    const hindi = evaluateAndFilterCatalog(CURATED_AI_MODEL_CATALOG, balancedDevice, {
      query: 'gujarati',
    });
    expect(hindi.some((e) => e.entry.id === 'qwen3-1.7b-q4km')).toBe(true);

    const lowCompat = evaluateAndFilterCatalog(CURATED_AI_MODEL_CATALOG, lowDevice, {
      compatibleOnly: true,
    });
    expect(lowCompat.some((e) => e.entry.id === 'qwen3-4b-q4km')).toBe(false);
  });

  it('defaults networkDiscoveryEnabled strictly to false', () => {
    expect(DEFAULT_AI_MODEL_STATE.networkDiscoveryEnabled).toBe(false);
  });
});

describe('PC-022 Shared pipeline, checksums & lifecycle', () => {
  it('verifies expected SHA-256 checksum and rejects mismatches', async () => {
    const bytes = buildSyntheticGgufBytes({ architecture: 'qwen3', fileTypeCode: 15 });
    const realSha = await computeModelSha256Hex(bytes);

    const bad = await validateAndInstallModelBytes({
      bytes,
      fileName: 'qwen3.gguf',
      origin: 'manual-import',
      device: balancedDevice,
      existingModels: [],
      expectedSha256: '0'.repeat(64),
    });
    expect(bad.ok).toBe(false);
    if (!bad.ok) expect(bad.error).toContain('SHA-256 mismatch');

    const ok = await validateAndInstallModelBytes({
      bytes,
      fileName: 'qwen3.gguf',
      origin: 'manual-import',
      device: balancedDevice,
      existingModels: [],
      expectedSha256: realSha,
    });
    expect(ok.ok).toBe(true);
    if (ok.ok) expect(ok.record.sha256VerifiedAgainstCatalog).toBe(true);
  });

  it('deduplicates identical SHA-256 imports and honors AbortSignal cancellation', async () => {
    const bytes = buildSyntheticGgufBytes({ architecture: 'llama', fileTypeCode: 15 });
    const first = await validateAndInstallModelBytes({
      bytes,
      fileName: 'smol.gguf',
      origin: 'manual-import',
      device: balancedDevice,
      existingModels: [],
    });
    expect(first.ok).toBe(true);
    if (!first.ok) return;

    const dup = await validateAndInstallModelBytes({
      bytes,
      fileName: 'smol-copy.gguf',
      origin: 'manual-import',
      device: balancedDevice,
      existingModels: first.nextModels,
    });
    expect(dup.ok).toBe(true);
    if (dup.ok) expect(dup.duplicateOfId).toBe(first.record.id);

    const ctrl = new AbortController();
    ctrl.abort();
    const cancelled = await validateAndInstallModelBytes({
      bytes,
      fileName: 'smol-cancel.gguf',
      origin: 'manual-import',
      device: balancedDevice,
      existingModels: [],
      signal: ctrl.signal,
    });
    expect(cancelled.ok).toBe(false);
    if (!cancelled.ok) expect(cancelled.cancelled).toBe(true);
  });

  it('supports activate, switch, replace, restore previous, health check, storage summary, and delete', async () => {
    const bytesA = buildSyntheticGgufBytes({ architecture: 'qwen3', name: 'Model A', fileTypeCode: 15, payloadBytes: 128 });
    const bytesB = buildSyntheticGgufBytes({ architecture: 'llama', name: 'Model B', fileTypeCode: 15, payloadBytes: 256 });
    const bytesC = buildSyntheticGgufBytes({ architecture: 'qwen3', name: 'Model A v2', fileTypeCode: 7, payloadBytes: 192 });

    const rA = await validateAndInstallModelBytes({
      bytes: bytesA,
      fileName: 'model-a.gguf',
      origin: 'manual-import',
      device: balancedDevice,
      existingModels: [],
      now: 1000,
    });
    expect(rA.ok).toBe(true);
    if (!rA.ok) return;

    const rB = await validateAndInstallModelBytes({
      bytes: bytesB,
      fileName: 'model-b.gguf',
      origin: 'manual-import',
      device: balancedDevice,
      existingModels: rA.nextModels,
      now: 2000,
    });
    expect(rB.ok).toBe(true);
    if (!rB.ok) return;

    // Activate A then switch to B
    const actA = activateModel(rB.nextModels, rA.record.id);
    expect(actA.ok).toBe(true);
    if (!actA.ok) return;
    expect(actA.models.find((m) => m.id === rA.record.id)?.isActive).toBe(true);

    const actB = activateModel(actA.models, rB.record.id);
    expect(actB.ok).toBe(true);
    if (!actB.ok) return;
    expect(actB.models.find((m) => m.id === rA.record.id)?.isActive).toBe(false);
    expect(actB.models.find((m) => m.id === rB.record.id)?.isActive).toBe(true);

    // Health check passes on intact bytes and fails on tampered bytes
    const hcOk = await runModelHealthCheck(rA.record, bytesA, balancedDevice);
    expect(hcOk.ok).toBe(true);

    const tampered = new Uint8Array(bytesA);
    tampered[tampered.length - 1] ^= 0xff;
    const hcBad = await runModelHealthCheck(rA.record, tampered, balancedDevice);
    expect(hcBad.ok).toBe(false);
    expect(hcBad.checks.sha256Matches).toBe(false);

    // Replace A with v2 and restore previous version snapshot
    const replaced = await validateAndInstallModelBytes({
      bytes: bytesC,
      fileName: 'model-a-v2.gguf',
      origin: 'manual-import',
      device: balancedDevice,
      existingModels: actB.models,
      replaceModelId: rA.record.id,
      now: 3000,
    });
    expect(replaced.ok).toBe(true);
    if (!replaced.ok) return;
    expect(replaced.record.previousVersion?.sha256).toBe(rA.record.sha256);

    const restored = restorePreviousVersion(replaced.nextModels, rA.record.id);
    expect(restored.ok).toBe(true);
    if (!restored.ok) return;
    expect(restored.models.find((m) => m.id === rA.record.id)?.sha256).toBe(rA.record.sha256);

    // Storage summary + deactivate + remove
    const summary = computeStorageSummary(restored.models, 1024, balancedDevice.availableStorageMb);
    expect(summary.installedCount).toBe(2);
    expect(summary.stagingBytes).toBe(1024);

    const deact = deactivateModel(restored.models, rB.record.id);
    expect(deact.ok).toBe(true);
    if (!deact.ok) return;

    const removed = removeModel(deact.models, rA.record.id);
    expect(removed.ok).toBe(true);
    if (!removed.ok) return;
    expect(removed.models.length).toBe(1);
  });
});

describe('PC-022 Opt-in download manager & URL allowlist', () => {
  const sampleEntry = {
    ...CURATED_AI_MODEL_CATALOG[0],
    id: 'test-tiny-qwen3',
    name: 'Test Tiny Qwen3',
    fileName: 'test-tiny-qwen3.gguf',
    fileSizeBytes: 512,
    downloadUrl: 'https://huggingface.co/Qwen/Test/resolve/main/test-tiny-qwen3.gguf',
  };

  it('validates HTTPS-only allowlisted hosts and blocks SSRF/local URLs', () => {
    expect(validateModelDownloadUrl(sampleEntry.downloadUrl).ok).toBe(true);
    expect(validateModelDownloadUrl('http://huggingface.co/x.gguf').ok).toBe(false);
    expect(validateModelDownloadUrl('https://localhost/x.gguf').ok).toBe(false);
    expect(validateModelDownloadUrl('https://127.0.0.1/x.gguf').ok).toBe(false);
    expect(validateModelDownloadUrl('https://192.168.1.5/x.gguf').ok).toBe(false);
    expect(validateModelDownloadUrl('https://169.254.169.254/latest/meta-data').ok).toBe(false);
    expect(validateModelDownloadUrl('https://evil.example.com/model.gguf').ok).toBe(false);
  });

  it('refuses downloads when offline-only mode is active or storage is insufficient', () => {
    const mgr = new AIModelDownloadManager();
    const offline = mgr.enqueueDownload({
      entry: sampleEntry,
      networkEnabled: false,
      device: balancedDevice,
      existingTasks: [],
      installedModels: [],
    });
    expect(offline.ok).toBe(false);

    const lowStorage = evaluateDeviceProfile({ availableStorageMb: 10 });
    const hugeEntry = { ...sampleEntry, fileSizeBytes: 500 * 1024 * 1024 };
    const noSpace = mgr.enqueueDownload({
      entry: hugeEntry,
      networkEnabled: true,
      device: lowStorage,
      existingTasks: [],
      installedModels: [],
    });
    expect(noSpace.ok).toBe(false);
  });

  it('prevents duplicate queue entries and supports Range pause/resume into shared installer', async () => {
    const fullBytes = buildSyntheticGgufBytes({ architecture: 'qwen3', fileTypeCode: 15, payloadBytes: 256 });
    const splitAt = Math.floor(fullBytes.byteLength / 2);
    const seenRangeHeaders: Array<string | null> = [];
    let callNum = 0;

    const mockFetch: typeof fetch = async (_url, init) => {
      callNum += 1;
      const hdrs = init?.headers as Record<string, string> | undefined;
      seenRangeHeaders.push(hdrs?.Range ?? null);

      if (callNum === 1) {
        // Simulate receiving partial chunk then network disconnect on next read
        let sentFirst = false;
        const stream = new ReadableStream<Uint8Array>({
          pull(controller) {
            if (!sentFirst) {
              sentFirst = true;
              controller.enqueue(fullBytes.subarray(0, splitAt));
            } else {
              controller.error(new TypeError('network interrupted'));
            }
          },
        });
        return new Response(stream, {
          status: 200,
          headers: { 'content-length': String(fullBytes.byteLength), 'accept-ranges': 'bytes' },
        });
      }

      // Second call resumes from splitAt with HTTP 206
      const remaining = fullBytes.subarray(splitAt);
      return new Response(remaining, {
        status: 206,
        headers: { 'content-length': String(remaining.byteLength), 'accept-ranges': 'bytes' },
      });
    };

    const mgr = new AIModelDownloadManager({ fetchImpl: mockFetch });
    const entry = {
      ...sampleEntry,
      fileSizeBytes: fullBytes.byteLength,
      expectedSha256: await computeModelSha256Hex(fullBytes),
    };

    const enq = mgr.enqueueDownload({
      entry,
      networkEnabled: true,
      device: balancedDevice,
      existingTasks: [],
      installedModels: [],
    });
    expect(enq.ok).toBe(true);
    if (!enq.ok) return;

    // Duplicate prevention
    const dup = mgr.enqueueDownload({
      entry,
      networkEnabled: true,
      device: balancedDevice,
      existingTasks: [enq.task],
      installedModels: [],
    });
    expect(dup.ok).toBe(false);

    // Attempt 1 fails mid-stream — MUST NOT be installed
    const attempt1 = await mgr.startOrResumeDownload({
      task: enq.task,
      entry,
      networkEnabled: true,
      device: balancedDevice,
      existingModels: [],
    });
    expect(attempt1.task.status).toBe('failed');
    expect(attempt1.installResult).toBeUndefined();
    expect(mgr.getStagingBytes()).toBe(splitAt);

    // Retry resumes with HTTP Range header and installs via shared pipeline
    const retried = mgr.retryDownload(attempt1.task);
    const attempt2 = await mgr.startOrResumeDownload({
      task: retried,
      entry,
      networkEnabled: true,
      device: balancedDevice,
      existingModels: [],
    });
    expect(seenRangeHeaders[1]).toBe(`bytes=${splitAt}-`);
    expect(attempt2.task.status).toBe('installed');
    expect(attempt2.installResult?.ok).toBe(true);
    expect(mgr.getStagingBytes()).toBe(0);
    if (attempt2.installResult?.ok) {
      expect(attempt2.installResult.record.origin).toBe('in-app-download');
      expect(attempt2.installResult.record.sha256VerifiedAgainstCatalog).toBe(true);
    }
  });

  it('rejects corrupted download bytes and clears staging without installing', async () => {
    const corrupt = new Uint8Array([0x7f, 0x45, 0x4c, 0x46, 0x02, 0x01, 0x01, 0x00]); // ELF payload
    const mockFetch: typeof fetch = async () =>
      new Response(corrupt, { status: 200, headers: { 'content-length': String(corrupt.byteLength) } });

    const mgr = new AIModelDownloadManager({ fetchImpl: mockFetch });
    const entry = { ...sampleEntry, fileSizeBytes: corrupt.byteLength };
    const enq = mgr.enqueueDownload({
      entry,
      networkEnabled: true,
      device: balancedDevice,
      existingTasks: [],
      installedModels: [],
    });
    expect(enq.ok).toBe(true);
    if (!enq.ok) return;

    const outcome = await mgr.startOrResumeDownload({
      task: enq.task,
      entry,
      networkEnabled: true,
      device: balancedDevice,
      existingModels: [],
    });
    expect(outcome.task.status).toBe('failed');
    expect(outcome.installResult?.ok).toBe(false);
    expect(mgr.getStagingBytes()).toBe(0);
  });

  it('cancel clears staging bytes cleanly', () => {
    const mgr = new AIModelDownloadManager();
    const enq = mgr.enqueueDownload({
      entry: sampleEntry,
      networkEnabled: true,
      device: balancedDevice,
      existingTasks: [],
      installedModels: [],
    });
    expect(enq.ok).toBe(true);
    if (!enq.ok) return;
    const cancelled = mgr.cancelDownload(enq.task);
    expect(cancelled.status).toBe('cancelled');
    expect(mgr.getStagingBytes()).toBe(0);
  });
});
