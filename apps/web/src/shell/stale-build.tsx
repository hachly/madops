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

let pageShape = (): string => '/';

export function reportCrashes(page: () => string): void {
  pageShape = page;
}

function caught(error: unknown, panel: boolean): void {
  if (isLoadFailure(error)) reloadOnce();
  else tellOfCrash(error, panel);
}

export function tellOfCrash(error: unknown, panel: boolean): void {
  const { name, message, stack } = error instanceof Error ? error : new Error(String(error));
  void fetch('/api/page-crashes', {
    method: 'POST',
    credentials: 'omit',
    keepalive: true,
    body: JSON.stringify({
      name,
      message: message.slice(0, 1000),
      stack: Array.from((stack ?? '').matchAll(/\/assets\/([\w.-]+:\d+:\d+)/g), (frame) => frame[1]).slice(0, 8),
      page: pageShape(),
      version: document.querySelector<HTMLMetaElement>('meta[name="web-version"]')?.content ?? '',
      panel,
    }),
  }).catch(() => undefined);
}

export function BrokenPage({ error, onReloadPart }: { error: unknown; onReloadPart?: () => void }) {
  const { t } = useApp();
  const updated = isLoadFailure(error);
  const part = onReloadPart !== undefined && !updated;
  return (
    <div className={`flex items-center justify-center p-6 ${onReloadPart ? 'mx-auto w-full max-w-90 flex-1 bg-surface max-sm:min-w-full' : 'min-h-dvh bg-bg'}`} data-testid={onReloadPart ? 'broken-part' : 'broken-page'}>
      <EmptyState
        size={onReloadPart ? 'card' : 'page'}
        icon={updated ? RefreshCw : TriangleAlert}
        title={t(updated ? 'shell.updated.title' : part ? 'shell.broken.part' : 'shell.broken.title')}
        action={
          <Button variant="primary" onClick={() => (part ? onReloadPart() : window.location.reload())} data-testid="broken-page-reload">
            {t('shell.reload')}
          </Button>
        }
      />
    </div>
  );
}

export class AppErrorBoundary extends Component<{ children: ReactNode; part?: boolean }, { error: unknown }> {
  override state: { error: unknown } = { error: null };

  static getDerivedStateFromError(error: unknown): { error: unknown } {
    return { error };
  }

  override componentDidCatch(error: unknown): void {
    caught(error, this.props.part === true);
  }

  override render(): ReactNode {
    if (this.state.error === null) return this.props.children;
    return <BrokenPage error={this.state.error} {...(this.props.part ? { onReloadPart: () => this.setState({ error: null }) } : {})} />;
  }
}

export function RouteError({ error }: { error: unknown }) {
  useEffect(() => {
    caught(error, false);
  }, [error]);
  return <BrokenPage error={error} />;
}
