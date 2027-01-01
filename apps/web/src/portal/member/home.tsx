// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Card, EmptyState, Icon, Notice, Skeleton } from '@mados/ui';
import { BookOpen, CalendarClock, CalendarDays, ChevronRight, FileText, House, PanelsTopLeft, UsersRound } from 'lucide-react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { Cover, ProgressBar } from '../common.tsx';
import { MemberInvoices } from './account.tsx';
import { MemberPageFrame } from './page.tsx';
import { MemberRead, MemberTitle, PausedOffers, PortalLink, useHome, type MemberHome } from './parts.tsx';

const FILES_SHOWN = 3;
const LINK = 'inline-flex h-control items-center rounded-md px-3 text-body-medium';
const PRIMARY = `${LINK} bg-accent text-accent-text`;
const SECONDARY = `${LINK} border border-border text-text hover:bg-hover`;

export function MemberHomeScreen() {
  const { t, format } = useApp();
  const home = useHome();
  const has = (part: string) => home.data?.parts.includes(part) ?? false;
  const booked = useToolQuery('memberships.portal.bookings.list', has('bookings') ? {} : null);
  const billing = useToolQuery('memberships.portal.invoices.list', has('invoices') ? {} : null);
  const shared = useToolQuery('memberships.portal.files.list', has('files') ? {} : null);
  const next = booked.data?.bookings.find((b) => b.status !== 'cancelled');
  const toPay = billing.data?.invoices.filter((i) => i.payUrl !== null && i.amountDue.amountMicros > 0) ?? [];
  const unpaid = billing.data?.subscriptions.filter((s) => s.status === 'past-due') ?? [];
  const files = shared.data?.files.slice(0, FILES_SHOWN) ?? [];
  const reading = (has('bookings') && booked.loading) || (has('invoices') && billing.loading) || (has('files') && shared.loading);
  const nothing = (h: MemberHome) => !h.homePage && !h.booking && !next && ![toPay, unpaid, files, h.courses, h.events, h.communities, h.pages, h.offers, h.paused].some((list) => list.length > 0);
  return (
    <div data-testid="member-home">
      <MemberRead query={home} empty={() => false} icon={House} emptyTitle="">
        {(h) => (
          <>
            <MemberTitle title={t('member.home')} />
            <PausedOffers />
            {h.booking && !booked.data && booked.loading ? <Skeleton className="mb-4 h-20 w-full" /> : null}
            {booked.data && (h.booking || next) ? (
              <Card className="mb-4" data-testid="member-home-booking">
                <div className="flex flex-wrap items-center gap-3 p-4">
                  <Icon icon={CalendarClock} className="shrink-0 text-text-muted" />
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="text-body-medium text-text">{next ? format.when(new Date(next.startsAt)) : t('portal.m.book.none')}</span>
                    {next ? <span className="truncate text-small text-text-muted">{[booked.data.calendars.find((c) => c.id === next.calendarId)?.name ?? t('portal.m.book.next'), next.status === 'held' ? t('portal.m.book.notPaid') : null].filter(Boolean).join(' · ')}</span> : null}
                  </span>
                  {next ? (
                    <PortalLink to="bookings" className={h.booking ? SECONDARY : PRIMARY} testId="member-home-booked">
                      {t('portal.m.view')}
                    </PortalLink>
                  ) : null}
                  {h.booking ? (
                    <PortalLink to="bookings" className={PRIMARY} testId="member-home-book">
                      {t('portal.m.book.book')}
                    </PortalLink>
                  ) : null}
                </div>
              </Card>
            ) : null}
            {unpaid.map((s) => (
              <div key={s.id} className="pb-4">
                <Notice tone="danger" title={t('portal.m.book.unpaid', { name: s.name })} action={<PortalLink to="billing" className="text-body-medium text-accent">{t('portal.m.billing')}</PortalLink>} data-testid="member-home-unpaid" />
              </div>
            ))}
            {toPay.length ? (
              <div className="mb-4">
                <MemberInvoices title={t('portal.m.toPay')} invoices={toPay} />
              </div>
            ) : null}
            {nothing(h) && !reading ? <EmptyState icon={House} title={t('portal.m.homeEmpty')} /> : null}
            {h.homePage ? (
              <div className="pb-4">
                <MemberPageFrame url={h.homePage.url} name={h.homePage.name} testId="member-home-page" />
              </div>
            ) : null}
            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
              {h.courses.length ? (
                <Card title={t('portal.portalPart.courses')} className="md:col-span-2" data-testid="member-home-courses">
                  <ul className="flex flex-col">
                    {h.courses.map((c) => (
                      <li key={c.id} className="border-b border-border last:border-b-0">
                        <PortalLink to={c.nextLessonId ? `courses/${c.id}/lessons/${c.nextLessonId}` : `courses/${c.id}`} className="flex items-center gap-3 p-4 hover:bg-hover" testId="member-home-course">
                          <Cover url={c.coverUrl} icon={BookOpen} className="w-20" />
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
              {h.events.length ? (
                <Card title={t('portal.portalPart.events')} data-testid="member-home-events">
                  <ul className="flex flex-col">
                    {h.events.map((e) => (
                      <li key={e.id} className="flex items-center gap-3 border-b border-border p-4 last:border-b-0">
                        <Icon icon={CalendarDays} className="shrink-0 text-text-muted" />
                        <span className="flex min-w-0 flex-1 flex-col">
                          <span className="truncate text-body text-text">{e.name}</span>
                          {e.startsAt ? <span className="text-small text-text-muted">{format.when(new Date(e.startsAt))}</span> : null}
                        </span>
                      </li>
                    ))}
                  </ul>
                </Card>
              ) : null}
              {h.communities.length ? (
                <Card title={t('portal.portalPart.communities')} data-testid="member-home-communities">
                  <ul className="flex flex-col">
                    {h.communities.map((c) => (
                      <li key={c.id} className="border-b border-border last:border-b-0">
                        <PortalLink to={`communities/${c.id}`} className="flex items-center gap-3 p-4 hover:bg-hover">
                          <Cover url={c.coverUrl} icon={UsersRound} className="w-20" />
                          <span className="min-w-0 flex-1 truncate text-body text-text">{c.name}</span>
                          <Icon icon={ChevronRight} size="sm" className="text-text-muted rtl:-scale-x-100" />
                        </PortalLink>
                      </li>
                    ))}
                  </ul>
                </Card>
              ) : null}
              {h.pages.length ? (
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
              {files.length ? (
                <Card title={t('portal.portalPart.files')} data-testid="member-home-files">
                  <ul className="flex flex-col">
                    {files.map((f) => (
                      <li key={f.id} className="border-b border-border last:border-b-0">
                        <PortalLink to="files" className="flex items-center gap-3 p-4 hover:bg-hover">
                          <Icon icon={FileText} className="shrink-0 text-text-muted" />
                          <span className="min-w-0 flex-1 truncate text-body text-text">{f.name}</span>
                          <Icon icon={ChevronRight} size="sm" className="shrink-0 text-text-muted rtl:-scale-x-100" />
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
