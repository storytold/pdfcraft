import { Component, type ErrorInfo, type ReactNode } from 'react';
import { AlertTriangle, RotateCw } from 'lucide-react';

interface AppErrorBoundaryProps {
  children: ReactNode;
}

interface AppErrorBoundaryState {
  hasError: boolean;
  message: string;
}

/**
 * Top-level local-only error boundary (PC-030).
 * Catches unexpected UI render failures without sending crash telemetry externally,
 * preserving user documents inside local browser storage.
 */
export class AppErrorBoundary extends Component<AppErrorBoundaryProps, AppErrorBoundaryState> {
  public state: AppErrorBoundaryState = { hasError: false, message: '' };

  public static getDerivedStateFromError(error: Error): AppErrorBoundaryState {
    return {
      hasError: true,
      message: error?.message || 'An unexpected interface error occurred.',
    };
  }

  public componentDidCatch(_error: Error, _info: ErrorInfo): void {
    // Intentionally silent: never log document content or send external crash reports.
  }

  private handleReset = () => {
    this.setState({ hasError: false, message: '' });
  };

  private handleReload = () => {
    if (typeof window !== 'undefined') window.location.reload();
  };

  public render() {
    if (!this.state.hasError) {
      return this.props.children;
    }

    return (
      <div
        role="alert"
        className="flex min-h-full w-full items-center justify-center bg-[var(--pc-home)] p-6 text-[var(--pc-text)]"
      >
        <div className="w-full max-w-md rounded-3xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-6 shadow-xl">
          <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-[var(--pc-red-soft)] text-[var(--pc-red)]">
            <AlertTriangle size={24} />
          </div>
          <h1 className="mt-4 text-[18px] font-semibold text-[var(--pc-label)]">
            PdfCraft hit an unexpected error
          </h1>
          <p className="mt-2 text-[13.5px] leading-relaxed text-[var(--pc-text-secondary)]">
            Your saved documents remain untouched in local device storage. No crash data was sent
            externally.
          </p>
          {this.state.message && (
            <p className="mt-3 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-3 py-2 font-mono text-[12px] text-[var(--pc-text-secondary)] break-words">
              {this.state.message}
            </p>
          )}
          <div className="mt-5 flex flex-wrap justify-end gap-2">
            <button
              type="button"
              onClick={this.handleReset}
              className="min-h-[42px] rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] px-4 text-[13.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-pressed)]"
            >
              Try again
            </button>
            <button
              type="button"
              onClick={this.handleReload}
              className="flex min-h-[42px] items-center gap-1.5 rounded-full bg-[var(--pc-accent)] px-4 text-[13.5px] font-semibold text-white hover:opacity-90"
            >
              <RotateCw size={15} />
              <span>Reload app</span>
            </button>
          </div>
        </div>
      </div>
    );
  }
}
