// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState } from '@mados/ui';
import { RefreshCw, TriangleAlert } from 'lucide-react';
import { Component, useEffect, type ReactNode } from 'react';
import { useApp } from '../app-context.tsx';

const RELOADED = 'madops.reloaded-for-update';
const AGAIN_MS = 60_000;
let reloadedHere = false;

export function isLoadFailure(error: unknown): boolean {
  if (typeof DOMException !== 'undefined' && error instanceof DOMException && error.name === 'SecurityError') return true;
  const text = error instanceof Error ? `${error.name} ${error.message}` : String(error);
  return /dynamically imported module|importing a module script failed|error loading dynamically imported|chunkloaderror|unable to preload css/i.test(text);
}

export function reloadOnce(): boolean {
  if (reloadedHere) return false;
  try {
    const last = Number(window.sessionStorage.getItem(RELOADED) ?? 0);
    if (Date.now() - last < AGAIN_MS) return false;
    window.sessionStorage.setItem(RELOADED, String(Date.now()));
  } catch {
    return false;
  }
  reloadedHere = true;
  window.location.reload();
  return true;
}

// Vite signals a failure before the view can handle it or finish closing.
const failedImports = new WeakSet<Error>();

export function recoverImport(error: unknown): void {
  if (error instanceof Error && failedImports.has(error)) reloadOnce();
}

export function watchForUpdates(): void {
  window.addEventListener('vite:preloadError', (event) => {
    const error = (event as Event & { payload?: unknown }).payload;
    if (error instanceof Error && isLoadFailure(error)) failedImports.add(error);
  });
  window.addEventListener('unhandledrejection', (event) => recoverImport(event.reason));
}

export function BrokenPage({ error }: { error: unknown }) {
  const { t } = useApp();
  const updated = isLoadFailure(error);
  return (
    <div className="flex min-h-dvh items-center justify-center bg-bg p-6" data-testid="broken-page">
      <EmptyState
        size="page"
        icon={updated ? RefreshCw : TriangleAlert}
        title={t(updated ? 'shell.updated.title' : 'shell.broken.title')}
        action={
          <Button variant="primary" onClick={() => window.location.reload()} data-testid="broken-page-reload">
            {t('shell.reload')}
          </Button>
        }
      />
    </div>
  );
}

export class AppErrorBoundary extends Component<{ children: ReactNode }, { error: unknown }> {
  override state: { error: unknown } = { error: null };

  static getDerivedStateFromError(error: unknown): { error: unknown } {
    return { error };
  }

  override componentDidCatch(error: unknown): void {
    if (isLoadFailure(error)) reloadOnce();
  }

  override render(): ReactNode {
    if (this.state.error === null) return this.props.children;
    return <BrokenPage error={this.state.error} />;
  }
}

export function RouteError({ error }: { error: unknown }) {
  useEffect(() => {
    if (isLoadFailure(error)) reloadOnce();
  }, [error]);
  return <BrokenPage error={error} />;
}
