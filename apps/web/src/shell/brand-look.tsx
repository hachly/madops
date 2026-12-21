// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Skeleton } from '@mados/ui';
import { type ReactNode, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useSession } from '../api/api-context.tsx';
import { useBoot } from '../api/boot.ts';
import { localDemo } from '../api/dev-sign-in.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import { ToolCallError } from '../api/tools.ts';
import { visitorClient } from '../api/visitor.ts';
import { useApp } from '../app-context.tsx';

type HostLook = ToolOutput<'brands.theme.get'>;

let frameAdopted = false;
const RETRY_MS = 1_000;
const TRIES = 4;
const FINAL: ReadonlySet<string> = new Set(['unauthenticated', 'not_found', 'forbidden', 'invalid_input']);

export function BrandLook({ children }: { children: ReactNode }) {
  const boot = useBoot();
  const part = boot.data?.theme;
  const theme = part?.ok ? part.data : undefined;
  const refused = part !== undefined && !part.ok;
  const failed = boot.error !== null && boot.data === undefined;
  const { adoptBrand } = useApp();
  const [ready, setReady] = useState(false);
  const [tries, setTries] = useState(1);
  useLayoutEffect(() => {
    if (!theme) return;
    frameAdopted = true;
    adoptBrand(theme);
    setReady(true);
  }, [theme, adoptBrand]);
  const { refresh } = boot;
  useEffect(() => {
    if (!refused && !failed) return;
    void readHostLook().then((host) => {
      if (host && !frameAdopted) adoptBrand(host);
    });
    if (!failed || tries >= TRIES) return;
    const timer = window.setTimeout(() => {
      setTries((n) => n + 1);
      void refresh();
    }, RETRY_MS * 2 ** (tries - 1));
    return () => window.clearTimeout(timer);
  }, [refused, failed, tries, refresh, adoptBrand]);
  if ((!ready || theme === undefined) && !refused && !failed) return null;
  return <>{children}</>;
}

let hostLook: Promise<HostLook | null> | null = null;

function readHostLook(): Promise<HostLook | null> {
  if (localDemo) return Promise.resolve(null);
  hostLook ??= (async () => {
    for (let attempt = 1; attempt <= TRIES; attempt++) {
      try {
        return await visitorClient(null).call('brands.theme.get', {});
      } catch (caught) {
        if (caught instanceof ToolCallError && FINAL.has(caught.code)) break;
        if (attempt < TRIES) await new Promise((r) => setTimeout(r, RETRY_MS * 2 ** (attempt - 1)));
      }
    }
    hostLook = null;
    return null;
  })();
  return hostLook;
}

export function HostBrandLook({ children }: { children: ReactNode }) {
  const { session } = useSession();
  const { adoptBrand, brand } = useApp();
  const signedOut = session === null;
  const [ready, setReady] = useState(false);
  const titled = useRef<string | null>(null);
  useEffect(() => {
    if (!ready || !brand.name) return;
    if (document.title.trim() === '' || document.title === titled.current) {
      document.title = brand.name;
      titled.current = brand.name;
    }
  });
  useEffect(() => {
    let live = true;
    void readHostLook().then((theme) => {
      if (!live) return;
      if (theme && (signedOut || !frameAdopted)) adoptBrand(theme);
      setReady(true);
    });
    return () => {
      live = false;
    };
  }, [signedOut, adoptBrand]);
  if (signedOut && !ready) return <LookPending />;
  return <>{children}</>;
}

function LookPending() {
  return (
    <div className="min-h-dvh bg-bg px-4 py-6 md:py-12" aria-busy="true" data-testid="host-look-pending">
      <div className="mx-auto flex max-w-5xl flex-col gap-3 rounded-lg border border-border bg-surface p-6">
        <Skeleton className="h-8 w-64" />
        <Skeleton className="h-64 w-full" />
      </div>
    </div>
  );
}

export interface HostLegalLinks {
  termsUrl: string | null;
  privacyUrl: string | null;
}

export function useHostLegalLinks(): HostLegalLinks | null {
  const [links, setLinks] = useState<HostLegalLinks | null>(null);
  useEffect(() => {
    let live = true;
    void readHostLook().then((theme) => {
      if (live) setLinks({ termsUrl: theme?.termsUrl ?? null, privacyUrl: theme?.privacyUrl ?? null });
    });
    return () => {
      live = false;
    };
  }, []);
  return links;
}
