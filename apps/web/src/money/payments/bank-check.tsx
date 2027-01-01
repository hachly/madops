// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { CARD_FIELDS_CHECKED } from '@mados/shared';
import type { RefObject } from 'react';
import { useApp } from '../../app-context.tsx';

export interface CheckOver {
  ok: boolean;
  message: string | null;
}

export function bankCheckOver(frame: RefObject<HTMLIFrameElement | null>): Promise<CheckOver> {
  return new Promise((resolve) => {
    const listen = (event: MessageEvent) => {
      const target = frame.current?.contentWindow;
      if (!target || event.source !== target) return;
      const data = event.data as { type?: unknown; ok?: unknown; message?: unknown } | null;
      if (data?.type !== CARD_FIELDS_CHECKED) return;
      window.removeEventListener('message', listen);
      resolve({ ok: data.ok === true, message: typeof data.message === 'string' ? data.message : null });
    };
    window.addEventListener('message', listen);
  });
}

export function BankCheckFrame({ url, title, frame }: { url: string; title: string; frame: RefObject<HTMLIFrameElement | null> }) {
  return <iframe ref={frame} title={title} src={url} className="h-160 max-h-dvh w-full rounded-sm border border-border" data-testid="bank-check" />;
}

export function CardFieldsFrame({ url, title, frame, hidden }: { url: string; title: string; frame: RefObject<HTMLIFrameElement | null>; hidden?: boolean }) {
  const { prefs } = useApp();
  const src = /^https?:\/\//i.test(url) ? new URL(url) : null;
  src?.searchParams.set('locale', prefs.locale);
  return <iframe ref={frame} allow="payment" title={title} src={src?.href ?? url} hidden={hidden} className="h-40 w-full rounded-sm border border-border" />;
}
