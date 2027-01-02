/**
 * Shared Background Conversion Queue (PC-016).
 *
 * Manages asynchronous conversions (e.g. DOCX→PDF, XLSX→PDF, XLSX→CSV, PPTX→PDF)
 * with cooperative cancellation, monotonic progress reporting, error recovery /
 * retry, and strict original-format preservation (never mutates source documents).
 */

import { createCancellationSource, reportProgress } from './runtime.ts';
import {
  DocumentError,
  type CancellationToken,
  type ConversionResult,
  type DocumentFormat,
  type ProgressCallback,
} from './types.ts';

export type ConversionJobStatus =
  | 'queued'
  | 'running'
  | 'completed'
  | 'failed'
  | 'cancelled';

export interface ConversionJobSnapshot {
  readonly id: string;
  readonly sourceDocId: string;
  readonly sourceName: string;
  readonly sourceFormat: DocumentFormat;
  readonly targetFormat: DocumentFormat;
  readonly status: ConversionJobStatus;
  readonly progress: number; // 0..1
  readonly stage: string;
  readonly warnings: readonly string[];
  readonly error?: string;
  readonly outputDocId?: string;
  readonly outputName?: string;
  readonly outputBytes?: Uint8Array;
  readonly createdAtMs: number;
  readonly finishedAtMs?: number;
}

export type ConversionExecutor = (context: {
  token: CancellationToken;
  onProgress: ProgressCallback;
}) => Promise<{
  result: ConversionResult;
  outputDocId?: string;
  outputName?: string;
}>;

interface InternalJob {
  snapshot: ConversionJobSnapshot;
  executor: ConversionExecutor;
  cancelSource: ReturnType<typeof createCancellationSource> | null;
}

const MAX_RETAINED_FINISHED = 12;

export class ConversionQueue {
  private readonly jobs = new Map<string, InternalJob>();
  private readonly pendingOrder: string[] = [];
  private readonly listeners = new Set<(jobs: readonly ConversionJobSnapshot[]) => void>();
  private readonly maxConcurrent: number;
  private runningCount = 0;
  private seq = 1;

  constructor(maxConcurrent = 1) {
    this.maxConcurrent = Math.max(1, Math.min(4, maxConcurrent));
  }

  public subscribe(listener: (jobs: readonly ConversionJobSnapshot[]) => void): () => void {
    this.listeners.add(listener);
    listener(this.list());
    return () => {
      this.listeners.delete(listener);
    };
  }

  public list(): readonly ConversionJobSnapshot[] {
    return Array.from(this.jobs.values())
      .map((j) => j.snapshot)
      .sort((a, b) => b.createdAtMs - a.createdAtMs);
  }

  public get(jobId: string): ConversionJobSnapshot | null {
    return this.jobs.get(jobId)?.snapshot ?? null;
  }

  public activeCount(): number {
    let n = 0;
    for (const j of this.jobs.values()) {
      if (j.snapshot.status === 'queued' || j.snapshot.status === 'running') n++;
    }
    return n;
  }

  public enqueue(params: {
    sourceDocId: string;
    sourceName: string;
    sourceFormat: DocumentFormat;
    targetFormat: DocumentFormat;
    executor: ConversionExecutor;
  }): string {
    const id = `conv-${this.seq++}`;
    const snapshot: ConversionJobSnapshot = {
      id,
      sourceDocId: params.sourceDocId,
      sourceName: params.sourceName,
      sourceFormat: params.sourceFormat,
      targetFormat: params.targetFormat,
      status: 'queued',
      progress: 0,
      stage: 'Queued',
      warnings: [],
      createdAtMs: Date.now(),
    };
    this.jobs.set(id, { snapshot, executor: params.executor, cancelSource: null });
    this.pendingOrder.push(id);
    this.pruneFinished();
    this.emit();
    this.pump();
    return id;
  }

  public cancel(jobId: string, reason = 'Cancelled by user.'): boolean {
    const job = this.jobs.get(jobId);
    if (!job) return false;
    if (job.snapshot.status === 'queued') {
      const idx = this.pendingOrder.indexOf(jobId);
      if (idx >= 0) this.pendingOrder.splice(idx, 1);
      job.snapshot = {
        ...job.snapshot,
        status: 'cancelled',
        stage: 'Cancelled',
        error: reason,
        finishedAtMs: Date.now(),
      };
      this.emit();
      return true;
    }
    if (job.snapshot.status === 'running') {
      job.cancelSource?.cancel(reason);
      return true;
    }
    return false;
  }

  public retry(jobId: string): string | null {
    const job = this.jobs.get(jobId);
    if (!job || (job.snapshot.status !== 'failed' && job.snapshot.status !== 'cancelled')) {
      return null;
    }
    return this.enqueue({
      sourceDocId: job.snapshot.sourceDocId,
      sourceName: job.snapshot.sourceName,
      sourceFormat: job.snapshot.sourceFormat,
      targetFormat: job.snapshot.targetFormat,
      executor: job.executor,
    });
  }

  public dismiss(jobId: string): boolean {
    const job = this.jobs.get(jobId);
    if (!job) return false;
    if (job.snapshot.status === 'running' || job.snapshot.status === 'queued') {
      return false;
    }
    this.jobs.delete(jobId);
    this.emit();
    return true;
  }

  public clearFinished(): void {
    for (const [id, job] of [...this.jobs.entries()]) {
      if (job.snapshot.status !== 'queued' && job.snapshot.status !== 'running') {
        this.jobs.delete(id);
      }
    }
    this.emit();
  }

  public async waitForIdle(): Promise<void> {
    while (this.activeCount() > 0) {
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
  }

  private pump(): void {
    while (this.runningCount < this.maxConcurrent && this.pendingOrder.length > 0) {
      const nextId = this.pendingOrder.shift()!;
      const job = this.jobs.get(nextId);
      if (!job || job.snapshot.status !== 'queued') continue;
      void this.runJob(job);
    }
  }

  private async runJob(job: InternalJob): Promise<void> {
    this.runningCount++;
    const cancelSource = createCancellationSource();
    job.cancelSource = cancelSource;
    job.snapshot = {
      ...job.snapshot,
      status: 'running',
      progress: 0.05,
      stage: `Preparing ${job.snapshot.sourceFormat.toUpperCase()}`,
      error: undefined,
    };
    this.emit();

    const onProgress: ProgressCallback = (report) => {
      if (cancelSource.token.isCancelled) return;
      const clamped = Number.isFinite(report.fraction) ? Math.max(job.snapshot.progress, Math.min(0.99, report.fraction)) : job.snapshot.progress;
      job.snapshot = {
        ...job.snapshot,
        progress: clamped,
        stage: report.stage,
      };
      this.emit();
    };

    try {
      // Yield one macrotask so callers can observe queued/running & cancel before heavy work completes.
      await new Promise((resolve) => setTimeout(resolve, 0));
      cancelSource.token.throwIfCancelled();

      const { result, outputDocId, outputName } = await job.executor({
        token: cancelSource.token,
        onProgress,
      });

      cancelSource.token.throwIfCancelled();
      reportProgress(onProgress, 0.99, 'Finalizing output');
      job.snapshot = {
        ...job.snapshot,
        status: 'completed',
        progress: 1,
        stage: `Saved as ${result.targetFormat.toUpperCase()}`,
        warnings: [...result.warnings],
        outputDocId,
        outputName: outputName ?? result.suggestedFileName,
        outputBytes: result.bytes,
        finishedAtMs: Date.now(),
      };
    } catch (err) {
      const isCancelled =
        cancelSource.token.isCancelled ||
        (err instanceof DocumentError && err.code === 'CANCELLED');
      job.snapshot = {
        ...job.snapshot,
        status: isCancelled ? 'cancelled' : 'failed',
        stage: isCancelled ? 'Cancelled' : 'Conversion failed',
        error: err instanceof Error ? err.message : String(err),
        finishedAtMs: Date.now(),
      };
    } finally {
      job.cancelSource = null;
      this.runningCount--;
      this.pruneFinished();
      this.emit();
      this.pump();
    }
  }

  private pruneFinished(): void {
    const finished = Array.from(this.jobs.values())
      .filter((j) => j.snapshot.status !== 'queued' && j.snapshot.status !== 'running')
      .sort((a, b) => (b.snapshot.finishedAtMs ?? 0) - (a.snapshot.finishedAtMs ?? 0));
    for (let i = MAX_RETAINED_FINISHED; i < finished.length; i++) {
      this.jobs.delete(finished[i]!.snapshot.id);
    }
  }

  private emit(): void {
    const snap = this.list();
    for (const listener of [...this.listeners]) {
      try {
        listener(snap);
      } catch {
        // Isolate subscriber errors
      }
    }
  }
}

export const sharedConversionQueue = new ConversionQueue(1);
