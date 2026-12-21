// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Card, Icon } from '@mados/ui';
import { BookOpen, CalendarDays, ChevronRight, House, PanelsTopLeft, UsersRound } from 'lucide-react';
import { useApp } from '../../app-context.tsx';
import { ProgressBar } from '../common.tsx';
import { MemberPageFrame } from './page.tsx';
import { MemberRead, MemberTitle, PortalLink, useHome } from './parts.tsx';

export function MemberHomeScreen() {
  const { t, format } = useApp();
  const home = useHome();
  return (
    <div data-testid="member-home">
      <MemberRead query={home} empty={() => false} icon={House} emptyTitle="">
        {(h) => (
          <>
            <MemberTitle title={t('member.home')} />
            {h.homePage ? (
              <div className="pb-4">
                <MemberPageFrame url={h.homePage.url} name={h.homePage.name} testId="member-home-page" />
              </div>
            ) : null}
            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
              {h.parts.includes('courses') ? (
                <Card title={t('portal.portalPart.courses')} className="md:col-span-2" data-testid="member-home-courses">
                  {h.courses.length === 0 ? <p className="p-4 text-body text-text-muted">{t('portal.m.noCourses')}</p> : null}
                  <ul className="flex flex-col">
                    {h.courses.map((c) => (
                      <li key={c.id} className="border-b border-border last:border-b-0">
                        <PortalLink to={c.nextLessonId ? `courses/${c.id}/lessons/${c.nextLessonId}` : `courses/${c.id}`} className="flex items-center gap-3 p-4 hover:bg-hover" testId="member-home-course">
                          <Icon icon={BookOpen} className="shrink-0 text-text-muted" />
                          <span className="flex min-w-0 flex-1 flex-col gap-1.5">
                            <span className="truncate text-body-medium text-text">{c.name}</span>
                            <ProgressBar done={c.completed} of={c.lessons} label={c.name} />
                            <span className="text-small text-text-muted">{c.completed >= c.lessons && c.lessons > 0 ? t('portal.m.done') : t('portal.m.progress', { done: c.completed, of: c.lessons })}</span>
                          </span>
                          <Icon icon={ChevronRight} size="sm" className="shrink-0 text-text-muted rtl:-scale-x-100" />
                        </PortalLink>
                      </li>
                    ))}
                  </ul>
                </Card>
              ) : null}
              {h.parts.includes('events') ? (
                <Card title={t('portal.portalPart.events')} data-testid="member-home-events">
                  {h.events.length === 0 ? <p className="p-4 text-body text-text-muted">{t('portal.m.noEvents')}</p> : null}
                  <ul className="flex flex-col">
                    {h.events.map((e) => (
                      <li key={e.id} className="flex items-center gap-3 border-b border-border p-4 last:border-b-0">
                        <Icon icon={CalendarDays} className="shrink-0 text-text-muted" />
                        <span className="min-w-0 flex-1 truncate text-body text-text">{e.name}</span>
                        {e.startsAt ? <span className="text-small text-text-muted">{format.dateTime(new Date(e.startsAt))}</span> : null}
                      </li>
                    ))}
                  </ul>
                </Card>
              ) : null}
              {h.parts.includes('communities') ? (
                <Card title={t('portal.portalPart.communities')} data-testid="member-home-communities">
                  {h.communities.length === 0 ? <p className="p-4 text-body text-text-muted">{t('portal.m.noGroups')}</p> : null}
                  <ul className="flex flex-col">
                    {h.communities.map((c) => (
                      <li key={c.id} className="border-b border-border last:border-b-0">
                        <PortalLink to={`communities/${c.id}`} className="flex items-center gap-3 p-4 hover:bg-hover">
                          <Icon icon={UsersRound} className="shrink-0 text-text-muted" />
                          <span className="min-w-0 flex-1 truncate text-body text-text">{c.name}</span>
                          <Icon icon={ChevronRight} size="sm" className="text-text-muted rtl:-scale-x-100" />
                        </PortalLink>
                      </li>
                    ))}
                  </ul>
                </Card>
              ) : null}
              {h.parts.includes('pages') && h.pages.length ? (
                <Card title={t('portal.portalPart.pages')} data-testid="member-home-pages">
                  <ul className="flex flex-col">
                    {h.pages.map((p) => (
                      <li key={p.id} className="border-b border-border last:border-b-0">
                        <PortalLink to={`pages/${p.id}`} className="flex items-center gap-3 p-4 hover:bg-hover">
                          <Icon icon={PanelsTopLeft} className="shrink-0 text-text-muted" />
                          <span className="min-w-0 flex-1 truncate text-body text-text">{p.name}</span>
                        </PortalLink>
                      </li>
                    ))}
                  </ul>
                </Card>
              ) : null}
              {h.offers.length ? (
                <Card title={t('portal.m.yourOffers')} data-testid="member-home-offers">
                  <ul className="flex flex-wrap gap-2 p-4">
                    {h.offers.map((o) => (
                      <li key={o.id}>
                        <Badge tone="accent">{o.name}</Badge>
                      </li>
                    ))}
                  </ul>
                </Card>
              ) : null}
            </div>
          </>
        )}
      </MemberRead>
    </div>
  );
}
