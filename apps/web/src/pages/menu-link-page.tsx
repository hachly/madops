// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Icon, Notice } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { ExternalLink, Link2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useBoot } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';

const LOAD_MS = 15_000;

function sandboxOf(url: string): string {
  const base = 'allow-forms allow-popups allow-popups-to-escape-sandbox allow-downloads';
  try {
    return new URL(url).origin === window.location.origin ? base : `${base} allow-scripts allow-same-origin`;
  } catch {
    return base;
  }
}

export function MenuLinkPage() {
  const { t } = useApp();
  const { key } = useParams({ from: '/s/$subAccountId/link/$key' });
  const boot = useBoot();
  const menu = boot.data?.menu?.ok ? boot.data.menu.data : undefined;
  const item = menu?.items.find((i) => i.key === key && i.link !== undefined);
  const url = item?.link?.url;
  const [loaded, setLoaded] = useState(false);
  const [late, setLate] = useState(false);

  useEffect(() => {
    setLoaded(false);
    setLate(false);
    if (url === undefined) return;
    const timer = window.setTimeout(() => setLate(true), LOAD_MS);
    return () => window.clearTimeout(timer);
  }, [url]);

  if (menu === undefined) return null;
  if (!item || url === undefined)
    return <EmptyState size="page" icon={Link2} title={t('shell.link.notFound')} data-testid="menu-link-missing" />;

  const openNewTab = (
    <Button asChild size="sm">
      <a href={url} target="_blank" rel="noopener noreferrer" data-testid="menu-link-new-tab">
        <Icon icon={ExternalLink} size="sm" />
        {t('shell.link.openNewTab')}
      </a>
    </Button>
  );

  return (
    <div className="flex h-full min-h-0 flex-col" data-testid="menu-link-page" data-menu-custom={item.key}>
      <div className="flex shrink-0 flex-wrap items-center justify-end gap-3 border-b border-border px-4 py-2">
        {openNewTab}
      </div>
      {late && !loaded ? (
        <div className="p-4">
          <Notice tone="warning" title={t('shell.link.blockedTitle')} action={openNewTab} data-testid="menu-link-fallback" />
        </div>
      ) : null}
      <iframe
        key={url}
        src={url}
        title={item.label}
        sandbox={sandboxOf(url)}
        referrerPolicy="strict-origin-when-cross-origin"
        onLoad={() => setLoaded(true)}
        className="min-h-0 w-full flex-1 border-0 bg-surface"
        data-testid="menu-link-frame"
      />
    </div>
  );
}
