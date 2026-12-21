// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, Icon, PageHeader } from '@mados/ui';
import { Link, notFound, useParams } from '@tanstack/react-router';
import { Copy, ExternalLink, LogIn, Settings } from 'lucide-react';
import type { ComponentType } from 'react';
import { useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { useToast } from '../shell/toasts.tsx';
import { moduleText } from '../menu.ts';
import { isPart, type Part } from './common.tsx';
import { CertificatesPart } from './certificates/certificates-part.tsx';
import { CommunitiesPart } from './communities/communities-part.tsx';
import { PointsPart } from './communities/points-part.tsx';
import { PagesPart } from './content/pages-part.tsx';
import { VideosPart } from './content/videos-part.tsx';
import { ReportsPart } from './communities/reports-part.tsx';
import { CoursesPart } from './courses/courses-part.tsx';
import { ReviewsPart } from './courses/reviews-part.tsx';
import { EventsPart } from './events/events-part.tsx';
import { MembersPart } from './members/members-part.tsx';
import { OffersPart } from './offers/offers-part.tsx';

const BODIES: Record<Part, ComponentType<{ subAccountId: string }>> = {
  courses: CoursesPart,
  offers: OffersPart,
  members: MembersPart,
  communities: CommunitiesPart,
  events: EventsPart,
  certificates: CertificatesPart,
  pages: PagesPart,
  videos: VideosPart,
  reviews: ReviewsPart,
  reports: ReportsPart,
  points: PointsPart,
};


export function MembershipsScreen() {
  const { subAccountId, part } = useParams({ strict: false });
  if (part !== undefined && !isPart(part)) {
    // eslint-disable-next-line @typescript-eslint/only-throw-error -- TanStack Router signals not found by throwing
    throw notFound();
  }
  return <Memberships key={subAccountId} subAccountId={subAccountId ?? ''} part={part} />;
}

function Memberships({ subAccountId, part }: { subAccountId: string; part: Part | undefined }) {
  const { t } = useApp();
  const api = useOptionalApi();
  const Body = BODIES[part ?? 'courses'];
  return (
    <div className="flex min-h-full flex-col" data-testid="module-memberships">
      <PageHeader title={t(moduleText('memberships').name)} actions={api ? <PortalStatus subAccountId={subAccountId} /> : undefined} />
      <div className="min-w-0 flex-1 px-4 py-4 md:px-6 md:py-5" data-testid={`portal-part-${part ?? 'courses'}`}>
        {!api ? <EmptyState icon={LogIn} title={t('settings.signInTitle')} /> : <Body subAccountId={subAccountId} />}
      </div>
    </div>
  );
}

function PortalStatus({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const toast = useToast();
  const portal = useToolQuery('memberships.portal.get', {});
  const p = portal.data;
  const copy = (text: string) =>
    void navigator.clipboard.writeText(text).then(
      () => toast({ message: t('portal.status.copied') }),
      () => toast({ message: t('portal.status.copyFailed'), tone: 'danger' }),
    );
  return (
    <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1" data-testid="portal-status" aria-label={t('portal.status.title')} role="group">
      {p && !p.published ? (
        <Badge tone="neutral" className="whitespace-nowrap">
          {t('portal.status.notLive')}
        </Badge>
      ) : null}
      {p?.published && p.url ? (
        <div className="flex min-w-0 items-center gap-1">
          <a href={p.url} target="_blank" rel="noreferrer" className="inline-flex min-w-0 items-center gap-1 text-small text-text-accent hover:underline" data-testid="portal-address">
            <span className="truncate">{p.url.replace(/^https?:\/\//, '')}</span>
            <Icon icon={ExternalLink} size="sm" className="shrink-0" />
          </a>
          <Button size="icon-sm" variant="ghost" aria-label={t('portal.status.copy')} onClick={() => copy(p.url ?? '')} data-testid="portal-address-copy">
            <Icon icon={Copy} size="sm" />
          </Button>
        </div>
      ) : null}
      <Link
        to="/s/$subAccountId/settings/$section"
        params={{ subAccountId, section: 'client-portal' }}
        className="inline-flex items-center gap-1 text-small text-text-secondary hover:text-text"
        data-testid="portal-settings-link"
      >
        <Icon icon={Settings} size="sm" />
        {t('portal.status.setup')}
      </Link>
    </div>
  );
}
