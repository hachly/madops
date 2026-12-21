// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Icon, Notice } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { ChevronLeft } from 'lucide-react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { MemberTitle, PortalLink } from './parts.tsx';

export function MemberPageFrame({ url, name, testId }: { url: string; name: string; testId: string }) {
  return <iframe src={url} title={name} sandbox="allow-scripts allow-same-origin allow-forms allow-popups" className="h-dvh max-h-180 w-full rounded-md border border-border bg-surface" data-testid={testId} />;
}

export function MemberPageScreen() {
  const { t } = useApp();
  const { pageId = '' } = useParams({ strict: false });
  const page = useToolQuery('memberships.pages.open', { id: pageId });
  return (
    <div className="flex flex-col gap-4" data-testid="member-page">
      <PortalLink to="" className="-ms-1 inline-flex items-center gap-1 self-start rounded-sm px-1 text-body text-text-muted hover:text-text">
        <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
        {t('member.home')}
      </PortalLink>
      {page.data ? (
        <>
          <MemberTitle title={page.data.name} />
          <MemberPageFrame url={page.data.url} name={page.data.name} testId="member-page-frame" />
        </>
      ) : page.error ? (
        page.error.code === 'not_found' ? (
          <Notice tone="info" title={t('portal.m.page.locked')} data-testid="member-page-locked" />
        ) : (
          <Notice tone="danger" title={page.error.message} />
        )
      ) : (
        <div className="aspect-video w-full rounded-md bg-surface-subtle" aria-busy="true" />
      )}
    </div>
  );
}
