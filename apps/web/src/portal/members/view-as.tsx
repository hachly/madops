// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Card, EmptyState, Icon, Mono, Notice, PageHeader, Skeleton } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { ChevronLeft, Eye } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useOptionalApi } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf } from '../../money/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { ProgressBar } from '../common.tsx';

interface Home {
  portal: { id: string; name: string; url: string | null };
  member: { contactId: string; name: string | null };
  parts: string[];
  courses: { id: string; name: string; description: string; lessons: number; completed: number }[];
  communities: { id: string; name: string }[];
  pages: { id: string; name: string }[];
  events: { id: string; name: string; startsAt: string | null }[];
  offers: { id: string; name: string }[];
  readOnly: boolean;
}

const OPENING = new Map<string, Promise<{ data: Home }>>();

export function ViewAsScreen() {
  const { subAccountId, contactId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !contactId) return <ModulePage module="memberships" />;
  return <ViewAs key={contactId} subAccountId={subAccountId} contactId={contactId} />;
}

function ViewAs({ subAccountId, contactId }: { subAccountId: string; contactId: string }) {
  const { t, format } = useApp();
  const api = useApi();
  const [home, setHome] = useState<Home | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  useEffect(() => {
    let live = true;
    let opening = OPENING.get(contactId);
    if (!opening) {
      opening = api.change('memberships.portal.view-as', { contactId });
      OPENING.set(contactId, opening);
      const done = opening;
      const forget = () => setTimeout(() => OPENING.get(contactId) === done && OPENING.delete(contactId), 2_000);
      done.then(forget, forget);
    }
    opening.then(
      ({ data }) => live && setHome(data),
      (caught: unknown) => live && setError(errorOf(caught)),
    );
    return () => {
      live = false;
    };
  }, [api, contactId]);
  const shows = (part: string) => home?.parts.includes(part) ?? false;
  return (
    <div className="flex min-h-full flex-col" data-testid="view-as-page">
      <div className="px-4 pt-3 md:px-6">
        <Link
          to="/s/$subAccountId/memberships/members/$contactId"
          params={{ subAccountId, contactId }}
          className="-ms-1 inline-flex items-center gap-1 rounded-sm px-1 text-body text-text-muted hover:text-text"
          data-testid="view-as-back"
        >
          <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
          {home?.member.name ?? t('portal.member')}
        </Link>
      </div>
      <PageHeader title={home?.portal.name ?? t('portal.status.title')} />
      <div className="flex flex-col gap-4 px-4 py-4 md:px-6 md:py-5">
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        {!home && !error ? <Skeleton className="h-40 w-full" /> : null}
        {home ? (
          <>
            <Notice tone="warning" title={t('portal.viewAs.banner')} data-testid="view-as-banner" />
            {home.parts.length === 0 ? <EmptyState icon={Eye} title={t('portal.viewAs.nothing')} /> : null}
            {shows('courses') ? (
              <Card title={t('portal.portalPart.courses')} data-testid="view-as-courses">
                {home.courses.length === 0 ? <p className="p-3 text-body text-text-muted">{t('portal.viewAs.noneOpen')}</p> : null}
                <ul className="flex flex-col">
                  {home.courses.map((c) => (
                    <li key={c.id} className="flex flex-col gap-1 border-b border-border px-3 py-2 last:border-b-0">
                      <div className="flex items-center gap-2">
                        <span className="min-w-0 flex-1 truncate text-body-medium text-text">{c.name}</span>
                        <Mono>{t('portal.member.lessonsDone', { done: c.completed, of: c.lessons })}</Mono>
                      </div>
                      <ProgressBar done={c.completed} of={c.lessons} label={c.name} />
                    </li>
                  ))}
                </ul>
              </Card>
            ) : null}
            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
              {(['communities', 'pages'] as const)
                .filter(shows)
                .map((part) => (
                  <Card key={part} title={t(`portal.portalPart.${part}` as MessageKey)} data-testid={`view-as-${part}`}>
                    {home[part].length === 0 ? <p className="p-3 text-body text-text-muted">{t('portal.viewAs.noneOpen')}</p> : null}
                    <ul className="flex flex-col">
                      {home[part].map((x) => (
                        <li key={x.id} className="border-b border-border px-3 py-2 text-body text-text last:border-b-0">
                          {x.name}
                        </li>
                      ))}
                    </ul>
                  </Card>
                ))}
              {shows('events') ? (
                <Card title={t('portal.portalPart.events')} data-testid="view-as-events">
                  {home.events.length === 0 ? <p className="p-3 text-body text-text-muted">{t('portal.viewAs.noneOpen')}</p> : null}
                  <ul className="flex flex-col">
                    {home.events.map((e) => (
                      <li key={e.id} className="flex items-center gap-2 border-b border-border px-3 py-2 last:border-b-0">
                        <span className="min-w-0 flex-1 truncate text-body text-text">{e.name}</span>
                        {e.startsAt ? <span className="text-small text-text-muted">{format.dateTime(new Date(e.startsAt))}</span> : null}
                      </li>
                    ))}
                  </ul>
                </Card>
              ) : null}
              <Card title={t('portal.viewAs.offers')} data-testid="view-as-offers">
                {home.offers.length === 0 ? <p className="p-3 text-body text-text-muted">{t('portal.viewAs.noneHeld')}</p> : null}
                <ul className="flex flex-wrap gap-1 p-3">
                  {home.offers.map((o) => (
                    <li key={o.id}>
                      <Badge tone="accent">{o.name}</Badge>
                    </li>
                  ))}
                </ul>
              </Card>
            </div>
          </>
        ) : null}
      </div>
    </div>
  );
}
