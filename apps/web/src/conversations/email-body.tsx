// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Skeleton } from '@mados/ui';
import { ChevronDown, ChevronUp, Image } from 'lucide-react';
import type { CSSProperties } from 'react';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';

function policy(remoteImages: boolean): string {
  const images = remoteImages ? "img-src data: cid: https: http:" : 'img-src data: cid:';
  return `default-src 'none'; style-src 'unsafe-inline'; font-src data:; ${images}; media-src 'none'; form-action 'none'`;
}

export function emailDocument(html: string, remoteImages: boolean, dark = false): string {
  const own = /bgcolor|background|color\s*:/i.test(html);
  const look = dark && !own ? 'color-scheme:dark;background:Canvas;color:CanvasText' : 'color-scheme:light;background:white;color:black';
  return `<meta http-equiv="Content-Security-Policy" content="${policy(remoteImages)}"><base target="_blank"><style>:root{${look}}body{margin:0;font:13px/1.5 system-ui,sans-serif;overflow-wrap:anywhere}</style>${html}`;
}

function hasRemoteImages(html: string): boolean {
  return /<img[^>]+src\s*=\s*["']?\s*https?:|url\(\s*["']?\s*https?:|background\s*=\s*["']?\s*https?:/i.test(html);
}

function frameHeight(text: string): string {
  const across = Math.min(90, Math.floor(window.innerWidth / 9));
  const lines = text.split('\n').reduce((sum, line) => sum + Math.max(1, Math.ceil(line.length / across)), 0);
  return `${String(Math.min(480, Math.max(96, lines * 22 + 32)))}px`;
}

export function EmailBody({ messageId, text, folded = false }: { messageId: string; text: string; folded?: boolean }) {
  const { t } = useApp();
  const [chosen, setChosen] = useState<boolean | null>(null);
  const open = chosen ?? !folded;
  const setOpen = setChosen;
  const message = useToolQuery('conversations.messages.get', open ? { id: messageId } : null);
  const [images, setImages] = useState(false);
  if (!open) {
    return (
      <div className="flex flex-col items-start gap-1">
        <p className="line-clamp-2 whitespace-pre-wrap text-message text-text-secondary" data-testid="email-preview">
          {text.trim() || t('conversations.email.noText')}
        </p>
        <Button size="sm" variant="ghost" className="-ms-2 pointer-coarse:h-control" onClick={() => setOpen(true)} data-testid="email-open">
          <Icon icon={ChevronDown} size="sm" />
          {t('conversations.email.show')}
        </Button>
      </div>
    );
  }
  if (message.data === undefined && message.error === null) return <Skeleton className="h-4 w-48" />;
  const html = message.data?.html ?? null;
  if (html === null)
    return (
      <div className="flex flex-col items-start gap-1">
        <p className="whitespace-pre-wrap text-message">{text}</p>
        {folded ? (
          <Button size="sm" variant="ghost" className="-ms-2" onClick={() => setOpen(false)} data-testid="email-fold">
            <Icon icon={ChevronUp} size="sm" />
            {t('conversations.email.hide')}
          </Button>
        ) : null}
      </div>
    );
  return (
    <div className="flex flex-col gap-2">
      {folded ? (
        <Button size="sm" variant="ghost" className="-ms-2 w-fit" onClick={() => setOpen(false)} data-testid="email-fold">
          <Icon icon={ChevronUp} size="sm" />
          {t('conversations.email.hide')}
        </Button>
      ) : null}
      {!images && hasRemoteImages(html) ? (
        <div className="flex flex-wrap items-center gap-2 text-caption">
          <Button size="sm" variant="secondary" onClick={() => setImages(true)} data-testid="email-load-images">
            <Icon icon={Image} size="sm" />
            {t('conversations.email.loadImages')}
          </Button>
        </div>
      ) : null}
      <iframe
        sandbox="allow-popups allow-popups-to-escape-sandbox"
        referrerPolicy="no-referrer"
        title={t('conversations.email.bodyTitle')}
        srcDoc={emailDocument(html, images, document.documentElement.classList.contains('dark'))}
        className="h-(--frame-h) w-full max-w-full resize-y bg-transparent"
        style={{ '--frame-h': frameHeight(message.data?.body ?? text) } as CSSProperties}
        data-testid="email-body"
        data-remote-images={images ? 'on' : 'off'}
      />
    </div>
  );
}
