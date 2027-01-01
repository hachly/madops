// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Icon, Menu, MenuContent, MenuItem, MenuTrigger, Mono, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, cn } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { CalendarDays, ChevronLeft, ChevronRight, FileUp, List, Mail, Megaphone, Plus, Repeat, Rss, Settings, Share2, Store, type LucideIcon } from 'lucide-react';
import { Suspense, useMemo, useState, type DragEvent } from 'react';
import { today as todayIn } from '../i18n/format.ts';
import { ZoneNote } from '../shared/date-input.tsx';
import { campaignRange } from './date-range.ts';
import { useApi, useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { useBootSession } from '../api/boot.ts';
import type { ToolInput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { weekStartHere } from '../i18n/device-clock.ts';
import type { MessageKey } from '../i18n/translator.ts';
import { ModulePage } from '../pages/module-page.tsx';
import { Unparked } from '../shell/parked.tsx';
import { preloadable } from '../routes/intent.ts';
import { marketingTabs } from '../routes/tabs.ts';
import { LoadingRows, ReadState, useAct } from '../money/common.tsx';
import { ConfirmDialog } from '../money/payments/list-parts.tsx';
import { IfMay } from '../shared/may.tsx';
import { CampaignTemplates, ImportDialog, SocialFeeds, SocialQueues } from './social-extras.tsx';
import { EmailCampaignList } from './email-list.tsx';
import { SocialStatistics } from './social-stats.tsx';
import { ReconnectNotice } from './reconnect-notice.tsx';
import { ApprovalBadge, EmailStatusBadge, StatusBadge, addDays, dayDate, instantOf, localDay, localTime, useEmailStatus, useZone, useZonedFormat } from './common.tsx';
import { CAMPAIGN_READS, NOT_GONE, STATUS_FILTERS, type CalendarItem, type CampaignType, type SocialAccount } from './types.ts';
import type { MarketingSearch } from './search.ts';

const { View: AdAudiences } = preloadable(marketingTabs.audiences);
const { View: AffiliateManager } = preloadable(marketingTabs.affiliates);
const { View: Prospecting } = preloadable(marketingTabs.prospecting);
const { View: RssEmails } = preloadable(marketingTabs['email-rss']);
const { View: EmailStatistics } = preloadable(marketingTabs['email-stats']);
const { View: TriggerLinks } = preloadable(marketingTabs['trigger-links']);

const CAMPAIGN_KINDS: readonly CampaignType[] = ['social', 'email', 'ad'];

export const TYPE_ICON: Record<CampaignType, LucideIcon> = { social: Share2, email: Mail, ad: Megaphone, 'profile-post': Store };

export function MarketingScreen() {
  const { subAccountId } = useParams({ strict: false });
  const api = useOptionalApi();
  const { type }: MarketingSearch = useSearch({ strict: false });
  if (!api || !subAccountId) return <ModulePage module="marketing" />;
  return (
    <Unparked module={type === 'affiliates' || type === 'prospecting' ? type : null}>
      <Marketing key={subAccountId} subAccountId={subAccountId} />
    </Unparked>
  );
}

const ALL = 'all';

function Marketing({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const search: MarketingSearch = useSearch({ strict: false });
  const zone = useZone();
  const zf = useZonedFormat(zone);
  const type = search.type ?? 'all';
  const [importing, setImporting] = useState(false);
  const kind = CAMPAIGN_KINDS.find((k) => k === type);
  const view = search.view ?? (type === 'email' ? 'list' : 'calendar');
  const emailList = type === 'email' && view === 'list';
  const campaigns = (type === 'all' || kind !== undefined) && !emailList;
  const range = search.range ?? 'month';
  const today = todayIn(zone);
  const anchor = search.date ?? today;
  const set = (change: { [K in keyof MarketingSearch]?: MarketingSearch[K] | undefined }) => {
    const next = Object.fromEntries(Object.entries({ ...search, ...change }).filter(([, v]) => v !== undefined)) as MarketingSearch;
    void navigate({ to: '/s/$subAccountId/marketing', params: { subAccountId }, search: next });
  };

  const firstDay = weekStartHere(useBootSession().data?.country);
  const { first, last, days, period } = useMemo(() => campaignRange(anchor, range, firstDay, zone), [anchor, range, firstDay, zone]);
  const input: ToolInput<'campaigns.list'> = {
    ...period,
    ...(kind ? { types: [kind] } : {}),
    ...(search.status ? { statuses: [search.status] } : {}),
    ...(search.account ? { accountId: search.account } : {}),
    ...(search.mine ? { approver: 'me' } : {}),
  };
  const list = useToolQuery('campaigns.list', campaigns ? input : null);
  const accounts = useToolQuery('social-accounts.list', campaigns && type !== 'email' ? {} : null);
  const move = (step: number) => {
    if (range === 'week') return set({ date: addDays(anchor, step * 7) });
    const [y, m] = anchor.split('-').map(Number);
    const at = new Date(Date.UTC(y ?? 1970, (m ?? 1) - 1 + step, 1));
    set({ date: at.toISOString().slice(0, 10) });
  };
  const title = range === 'week' ? `${zf.calendarDate(dayDate(first))} – ${zf.calendarDate(dayDate(last))}` : zf.month(dayDate(anchor));
  const openItem = (item: CalendarItem) => {
    if (item.type === 'email') void navigate({ to: '/s/$subAccountId/marketing/emails/$campaignId', params: { subAccountId, campaignId: item.id } });
    else if (item.type === 'ad') void navigate({ to: '/s/$subAccountId/marketing/ads/$adId', params: { subAccountId, adId: item.id } });
    else if (item.type === 'social' || item.type === 'profile-post') void navigate({ to: '/s/$subAccountId/marketing/posts/$postId', params: { subAccountId, postId: item.id } });
  };
  const newPost = (day?: string) => void navigate({ to: '/s/$subAccountId/marketing/posts/$postId', params: { subAccountId, postId: 'new' }, search: day ? { day } : {} });
  const newEmail = () => void navigate({ to: '/s/$subAccountId/marketing/emails/$campaignId', params: { subAccountId, campaignId: 'new' } });
  const connected = accounts.data?.accounts.filter((a) => a.status !== 'disconnected') ?? [];

  return (
    <div className="flex min-h-full flex-col" data-testid="marketing-page">
      <PageHeader
        title={t('module.marketing')}
        actions={
          <>
            {type === 'email' || type === 'email-rss' || type === 'email-stats' ? null : (
              <Button variant="ghost" onClick={() => void navigate({ to: '/s/$subAccountId/settings/$section', params: { subAccountId, section: type === 'ad' || type === 'audiences' ? 'ad-accounts' : 'social-accounts' } })} data-testid="marketing-accounts">
                <Icon icon={Settings} size="sm" />
                <span className="max-md:sr-only">{t('marketing.accounts')}</span>
              </Button>
            )}
            <IfMay tool="email-campaigns.create">
              <Menu>
                <MenuTrigger asChild>
                  <Button variant="primary" data-testid="marketing-new">
                    <Icon icon={Plus} size="sm" />
                    {t('marketing.new')}
                  </Button>
                </MenuTrigger>
                <MenuContent>
                  <MenuItem onSelect={() => newPost()} data-testid="new-social-post">
                    <Icon icon={Share2} size="sm" />
                    {t('marketing.new.social')}
                  </MenuItem>
                  <MenuItem onSelect={() => void navigate({ to: '/s/$subAccountId/marketing/ads/$adId', params: { subAccountId, adId: 'new' } })} data-testid="new-ad">
                    <Icon icon={Megaphone} size="sm" />
                    {t('marketing.new.ad')}
                  </MenuItem>
                  <MenuItem onSelect={() => setImporting(true)} data-testid="new-import">
                    <Icon icon={FileUp} size="sm" />
                    {t('marketing.new.import')}
                  </MenuItem>
                  <MenuItem onSelect={newEmail} data-testid="new-email-campaign">
                    <Icon icon={Mail} size="sm" />
                    {t('marketing.new.email')}
                  </MenuItem>
                  <MenuItem onSelect={() => void navigate({ to: '/s/$subAccountId/marketing/emails/rss/$rssId', params: { subAccountId, rssId: 'new' } })} data-testid="new-rss-email">
                    <Icon icon={Rss} size="sm" />
                    {t('marketing.new.rssEmail')}
                  </MenuItem>
                </MenuContent>
              </Menu>
            </IfMay>
          </>
        }
      />
      <div className="min-w-0 flex-1">
        {campaigns ? (
        <div className="flex flex-wrap items-center gap-2 px-4 py-3 md:px-6" role="toolbar" aria-label={t('marketing.filters')}>
            <>
          <Select value={search.status ?? ALL} onValueChange={(v) => set({ status: v === ALL ? undefined : (v as MarketingSearch['status']) })}>
            <SelectTrigger className="w-40" aria-label={t('marketing.statusFilter')}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL}>{t('marketing.anyStatus')}</SelectItem>
              {STATUS_FILTERS.map((s) => (
                <SelectItem key={s} value={s}>
                  {t(`marketing.status.${s}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {connected.length > 0 && type !== 'email' ? (
            <Select value={search.account ?? ALL} onValueChange={(v) => set({ account: v === ALL ? undefined : v })}>
              <SelectTrigger className="w-48" aria-label={t('marketing.accountFilter')}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={ALL}>{t('marketing.anyAccount')}</SelectItem>
                {connected.map((a) => (
                  <SelectItem key={a.id} value={a.id}>
                    {a.name} · {a.networkLabel}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          ) : null}
          <label className="flex h-control items-center gap-2 text-body text-text-secondary">
            <Switch checked={search.mine === true} onCheckedChange={(c) => set({ mine: c ? true : undefined })} data-testid="marketing-mine" />
            {t('marketing.waitingForMe')}
          </label>
            </>
        </div>
        ) : null}
        {campaigns ? (
        <div className="flex flex-wrap items-center gap-2 border-y border-border px-4 py-2 md:px-6">
          <div className="flex items-center gap-1">
            <Button size="icon-sm" variant="ghost" onClick={() => move(-1)} aria-label={t('marketing.previous')}>
              <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
            </Button>
            <Button size="sm" onClick={() => set({ date: undefined })}>
              {t('marketing.today')}
            </Button>
            <Button size="icon-sm" variant="ghost" onClick={() => move(1)} aria-label={t('marketing.next')}>
              <Icon icon={ChevronRight} size="sm" className="rtl:-scale-x-100" />
            </Button>
          </div>
          <h2 className="min-w-0 flex-1 basis-40 truncate text-heading text-text" data-testid="marketing-period">
            {title}
          </h2>
          <ZoneNote zone={zone} className="max-md:hidden" />
          <Select value={range} onValueChange={(v) => set({ range: v as 'month' | 'week' })}>
            <SelectTrigger className="w-28" aria-label={t('marketing.range')}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="month">{t('marketing.range.month')}</SelectItem>
              <SelectItem value="week">{t('marketing.range.week')}</SelectItem>
            </SelectContent>
          </Select>
          <div className="flex rounded-md border border-border" role="group" aria-label={t('marketing.view')}>
            <Button size="sm" variant={view === 'calendar' ? 'secondary' : 'ghost'} aria-pressed={view === 'calendar'} onClick={() => set({ view: 'calendar' })} data-testid="view-calendar">
              <Icon icon={CalendarDays} size="sm" />
              <span className="max-md:sr-only">{t('marketing.view.calendar')}</span>
            </Button>
            <Button size="sm" variant={view === 'list' ? 'secondary' : 'ghost'} aria-pressed={view === 'list'} onClick={() => set({ view: 'list' })} data-testid="view-list">
              <Icon icon={List} size="sm" />
              <span className="max-md:sr-only">{t('marketing.view.list')}</span>
            </Button>
          </div>
        </div>
        ) : null}
        <div className="flex-1 px-4 py-4 md:px-6">
          {emailList ? (
            <EmailCampaignList
              subAccountId={subAccountId}
              search={{ status: search.emailStatus, q: search.q, folder: search.folder }}
              set={(change) => set({ ...('status' in change ? { emailStatus: change.status } : {}), ...('q' in change ? { q: change.q } : {}), ...('folder' in change ? { folder: change.folder } : {}) })}
              onCalendar={() => set({ view: 'calendar' })}
            />
          ) : null}
          <Suspense fallback={<LoadingRows />}>
            {type === 'trigger-links' ? <TriggerLinks /> : null}
            {type === 'audiences' ? <AdAudiences /> : null}
            {type === 'feeds' ? <SocialFeeds /> : null}
            {type === 'queues' ? <SocialQueues /> : null}
            {type === 'templates' ? <CampaignTemplates /> : null}
            {type === 'email-rss' ? <RssEmails /> : null}
            {type === 'statistics' ? <SocialStatistics /> : null}
            {type === 'email-stats' ? <EmailStatistics /> : null}
            {type === 'prospecting' ? <Prospecting category={search.category} city={search.city} set={set} /> : null}
            {type === 'affiliates' ? <AffiliateManager list={search.list ?? 'programs'} programId={search.program} state={search.state} affiliateId={search.affiliate} set={set} /> : null}
          </Suspense>
          {campaigns && type !== 'email' && accounts.data ? <ReconnectNotice subAccountId={subAccountId} accounts={accounts.data.accounts} /> : null}
          {campaigns && connected.length === 0 && accounts.data && type !== 'email' ? (
            <div className="pb-3">
              <Badge tone="warning">{t('marketing.noAccounts')}</Badge>{' '}
              <Button size="sm" variant="ghost" onClick={() => void navigate({ to: '/s/$subAccountId/settings/$section', params: { subAccountId, section: 'social-accounts' } })}>
                {t('marketing.connectAccounts')}
              </Button>
            </div>
          ) : null}
          {!campaigns ? null : view === 'calendar' ? (
            <CampaignCalendar days={days} anchor={anchor} range={range} today={today} zone={zone} query={list} onOpen={openItem} onNew={newPost} />
          ) : (
            <ReadState query={list} empty={(d) => d.campaigns.length === 0} icon={CalendarDays} emptyTitle={t('marketing.empty')} testId="campaigns">
              {(d) => <CampaignTable items={d.campaigns} zone={zone} accounts={accounts.data?.accounts ?? []} onOpen={openItem} />}
            </ReadState>
          )}
        </div>
      </div>
      <ImportDialog open={importing} onClose={() => setImporting(false)} />
    </div>
  );
}

function CampaignTable({ items, zone, accounts, onOpen }: { items: CalendarItem[]; zone: string; accounts: SocialAccount[]; onOpen: (item: CalendarItem) => void }) {
  const { t } = useApp();
  const zf = useZonedFormat(zone);
  const names = (ids: string[]) => ids.map((id) => accounts.find((a) => a.id === id)?.name ?? '').filter(Boolean).join(', ');
  return (
    <Table data-testid="campaigns-table">
      <TableHeader>
        <TableRow>
          <TableHead>{t('marketing.col.campaign')}</TableHead>
          <TableHead>{t('marketing.col.type')}</TableHead>
          <TableHead>{t('marketing.col.status')}</TableHead>
          <TableHead>{t('marketing.col.when')}</TableHead>
          <TableHead>{t('marketing.col.accounts')}</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {items.map((item) => (
          <TableRow
            key={item.id}
            tabIndex={0}
            className="cursor-pointer"
            onClick={() => onOpen(item)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') onOpen(item);
            }}
            data-testid={`campaign-row-${item.id}`}
          >
            <TableCell>
              <span className="flex min-w-0 items-center gap-2">
                <Icon icon={TYPE_ICON[item.type]} size="sm" className="shrink-0 text-text-muted" />
                <span className="truncate">{item.summary || t('marketing.untitled')}</span>
              </span>
            </TableCell>
            <TableCell>{t(`marketing.kind.${item.type}` as MessageKey)}</TableCell>
            <TableCell>
              <span className="flex items-center gap-1">
                {item.type === 'email' ? <EmailStatusBadge item={item} /> : <StatusBadge status={item.outside ? 'published' : item.status} />}
                {item.status !== 'waiting-approval' ? <ApprovalBadge approval={item.approval} /> : null}
                {item.outside ? <Badge>{t('marketing.outside')}</Badge> : null}
              </span>
            </TableCell>
            <TableCell>
              <Mono>{item.scheduledAt ? zf.dateTime(new Date(item.scheduledAt)) : zf.date(new Date(item.at))}</Mono>
            </TableCell>
            <TableCell className="text-text-muted">{names(item.accountIds)}</TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}

interface CalendarProps {
  days: string[];
  anchor: string;
  range: 'month' | 'week';
  today: string;
  zone: string;
  query: ReturnType<typeof useToolQuery<'campaigns.list'>>;
  onOpen: (item: CalendarItem) => void;
  onNew: (day: string) => void;
}

const movable = (item: CalendarItem) => !item.outside && NOT_GONE.includes(item.status);

function CampaignCalendar({ days, anchor, range, today, zone, query, onOpen, onNew }: CalendarProps) {
  const { t } = useApp();
  const emailStatus = useEmailStatus();
  const api = useApi();
  const act = useAct();
  const zf = useZonedFormat(zone);
  const [over, setOver] = useState<string | null>(null);
  const [asksAgain, setAsksAgain] = useState<{ item: CalendarItem; day: string } | null>(null);
  const items = query.data?.campaigns ?? [];
  const byDay = useMemo(() => {
    const map = new Map<string, CalendarItem[]>();
    for (const item of items) {
      const day = localDay(item.scheduledAt ?? item.at, zone);
      map.set(day, [...(map.get(day) ?? []), item]);
    }
    return map;
  }, [items, zone]);
  const month = anchor.slice(0, 7);
  const limit = range === 'month' ? 3 : 50;

  const reschedule = (item: CalendarItem, day: string) => {
    const time = item.scheduledAt ? localTime(item.scheduledAt, zone) : '09:00';
    const at = instantOf(day, time, zone);
    if (item.scheduledAt && Date.parse(item.scheduledAt) === Date.parse(at)) return;
    api.cache.update<{ timeZone: string; campaigns: CalendarItem[] }>('campaigns.list', (d) => ({ ...d, campaigns: d.campaigns.map((c) => (c.id === item.id ? { ...c, scheduledAt: at } : c)) }));
    void act({ tool: 'campaigns.reschedule', input: { id: item.id, scheduledAt: at }, done: (r) => (r.approval === 'requested' ? t('marketing.approval.sent') : t('marketing.moved', { when: zf.dateTime(new Date(at)) })), refresh: [...CAMPAIGN_READS] }).then((done) => {
      if (!done) api.cache.invalidate('campaigns.list');
    });
  };
  const drop = (e: DragEvent, day: string) => {
    e.preventDefault();
    setOver(null);
    const id = e.dataTransfer.getData('text/campaign');
    const item = items.find((i) => i.id === id);
    if (item?.type === 'ad' && (item.approval === 'approved' || item.approval === 'requested')) setAsksAgain({ item, day });
    else if (item) reschedule(item, day);
  };

  if (query.error && !query.data) return <ReadState query={query} empty={() => false} icon={CalendarDays} emptyTitle="" testId="campaigns">{() => null}</ReadState>;

  const chip = (item: CalendarItem) => (
    <button
      key={item.id}
      type="button"
      draggable={movable(item)}
      onDragStart={(e) => {
        e.dataTransfer.setData('text/campaign', item.id);
        e.dataTransfer.effectAllowed = 'move';
      }}
      onClick={() => onOpen(item)}
      className={cn('flex w-full min-w-0 items-center gap-1 rounded-sm border border-border bg-surface px-1 py-0.5 text-start text-small hover:bg-hover', item.status === 'failed' && 'border-danger', item.status === 'waiting-approval' && 'border-warning')}
      data-testid={`calendar-item-${item.id}`}
      data-status={item.status}
    >
      <Icon icon={TYPE_ICON[item.type]} size="xs" className="shrink-0 text-text-muted" />
      {item.scheduledAt ? <Mono className="shrink-0 text-mono-small text-text-muted">{zf.time(new Date(item.scheduledAt))}</Mono> : null}
      <span className="min-w-0 flex-1 truncate">{item.summary || t('marketing.untitled')}</span>
      {item.seriesId ? <Icon icon={Repeat} size="xs" className="shrink-0 text-text-muted" aria-label={t('marketing.calendar.repeats')} data-testid={`calendar-repeats-${item.id}`} /> : null}
      <span className="sr-only">{item.type === 'email' ? emailStatus(item) : t(`marketing.status.${item.outside ? 'published' : item.status}` as MessageKey)}</span>
      <span aria-hidden className={cn('size-1.5 shrink-0 rounded-full', DOT[item.outside ? 'published' : item.status] ?? 'bg-border-strong')} />
    </button>
  );

  const weekdays = days.slice(0, 7);
  return (
    <>
      <div className="max-md:hidden" data-testid="campaign-calendar">
        <div className="grid grid-cols-7 border-s border-t border-border">
          {weekdays.map((d) => (
            <div key={d} className="border-e border-b border-border bg-surface-subtle px-2 py-1 text-small-medium text-text-muted">
              {new Intl.DateTimeFormat(zf.dateLocale, { weekday: 'short', timeZone: 'UTC' }).format(dayDate(d))}
            </div>
          ))}
          {days.map((d) => {
            const list = byDay.get(d) ?? [];
            return (
              <div
                key={d}
                onDragOver={(e) => {
                  e.preventDefault();
                  setOver(d);
                }}
                onDragLeave={() => setOver((o) => (o === d ? null : o))}
                onDrop={(e) => drop(e, d)}
                className={cn('group flex min-w-0 flex-col gap-1 border-e border-b border-border p-1', range === 'month' ? 'min-h-28' : 'min-h-80', over === d ? 'bg-accent-soft' : range === 'month' && d.slice(0, 7) !== month ? 'bg-surface-subtle' : 'bg-surface')}
                data-day={d}
              >
                <div className="flex items-center justify-between">
                  <span className={cn('inline-flex size-6 items-center justify-center rounded-full font-mono text-mono-small', d === today ? 'bg-accent text-accent-text' : 'text-text-muted')}>{Number(d.slice(8))}</span>
                  <Button size="icon-sm" variant="ghost" className="opacity-0 group-hover:opacity-100 focus-visible:opacity-100" onClick={() => onNew(d)} aria-label={t('marketing.newOn', { day: zf.calendarDate(dayDate(d)) })}>
                    <Icon icon={Plus} size="xs" />
                  </Button>
                </div>
                {list.slice(0, limit).map(chip)}
                {list.length > limit ? <span className="px-1 text-small text-text-muted">{t('marketing.more', { count: list.length - limit })}</span> : null}
              </div>
            );
          })}
        </div>
      </div>
      <div className="flex flex-col gap-3 md:hidden" data-testid="campaign-agenda">
        {days
          .filter((d) => byDay.has(d))
          .map((d) => (
            <section key={d} className="flex flex-col gap-1">
              <h3 className={cn('text-small-medium', d === today ? 'text-text-accent' : 'text-text-muted')}>{zf.calendarDate(dayDate(d))}</h3>
              {(byDay.get(d) ?? []).map(chip)}
            </section>
          ))}
        {query.data && items.length === 0 ? <p className="text-body text-text-muted">{t('marketing.emptyPeriod')}</p> : null}
      </div>
      <ConfirmDialog
        open={asksAgain !== null}
        title={asksAgain?.item.name ?? ''}
        description={t('ads.editor.asksAgain')}
        confirm={t('ads.editor.save')}
        keep={t('records.cancel')}
        tone="primary"
        onConfirm={() => {
          if (asksAgain) reschedule(asksAgain.item, asksAgain.day);
          setAsksAgain(null);
        }}
        onClose={() => setAsksAgain(null)}
        testId="calendar-asks-again"
      />
    </>
  );
}

const DOT: Record<string, string> = {
  draft: 'bg-border-strong',
  'waiting-approval': 'bg-warning',
  scheduled: 'bg-accent',
  publishing: 'bg-accent',
  sending: 'bg-accent',
  published: 'bg-success',
  sent: 'bg-success',
  'partly-published': 'bg-warning',
  failed: 'bg-danger',
};
