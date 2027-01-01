// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Icon, Input, Label, Mono, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { ArrowLeft, Pause, Play, Plus, Rss, Save } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { ZoneNote } from '../shared/date-input.tsx';
import { useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ReadState, useAct } from '../money/common.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { useFormKey, withServer } from '../shared/drafts.ts';
import { ApprovalRequired, useZone } from './common.tsx';
import { AudienceCard, SenderSelect, TemplateSelect, audienceDraft, audienceInput, emptyAudience, type AudienceDraft, type Named } from './email-parts.tsx';

interface RssCampaign {
  id: string;
  name: string;
  feedUrl: string;
  feedTitle: string;
  templateId: string;
  templateName: string;
  subject: string;
  from: string | null;
  fromName: string | null;
  audience: { smartLists: Named[]; tags: string[]; contactIds: string[]; exclude: { smartLists: Named[]; tags: string[]; contactIds: string[] } };
  purpose: string;
  mode: 'digest' | 'each';
  schedule: { every: 'day' | 'week'; weekday: number | null; time: string; timeZone: string };
  status: 'active' | 'paused' | 'waiting-approval';
  lastCheckedAt: string | null;
  lastSentAt: string | null;
  nextCheckAt: string | null;
  failingSince: string | null;
  lastError: string | null;
  bulkJobIds: string[];
  createdAt: string;
  updatedAt: string;
}

const RSS_READS = ['email-campaigns.rss.list', 'email-campaigns.rss.get'] as const;
const WEEKDAYS = [1, 2, 3, 4, 5, 6, 0] as const;

function useScheduleWords(): (s: RssCampaign['schedule']) => string {
  const { t } = useApp();
  return (s) => (s.every === 'day' ? t('marketing.rss.everyDayAt', { time: s.time }) : t('marketing.rss.everyWeekAt', { day: t(`marketing.slots.weekday.${String(s.weekday ?? 1)}` as MessageKey), time: s.time }));
}

function RssStatus({ c }: { c: Pick<RssCampaign, 'status' | 'failingSince'> }) {
  const { t } = useApp();
  if (c.failingSince) return <Badge tone="danger">{t('marketing.feeds.failing')}</Badge>;
  return <Badge tone={c.status === 'active' ? 'success' : 'neutral'}>{t(c.status === 'active' ? 'marketing.status.active' : 'marketing.status.paused')}</Badge>;
}

export function RssEmails() {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  const schedule = useScheduleWords();
  const list = useToolQuery('email-campaigns.rss.list', {});
  const open = (id: string) => {
    if (subAccountId) void navigate({ to: '/s/$subAccountId/marketing/emails/rss/$rssId', params: { subAccountId, rssId: id } });
  };
  return (
    <div className="flex flex-col gap-3" data-testid="rss-emails">
      {list.data && list.data.campaigns.length > 0 ? (
        <div className="flex justify-end">
          <Button variant="primary" onClick={() => open('new')} data-testid="rss-email-new">
            <Icon icon={Plus} size="sm" />
            {t('marketing.rss.new')}
          </Button>
        </div>
      ) : null}
      <ReadState
        query={list}
        empty={(d) => d.campaigns.length === 0}
        icon={Rss}
        emptyTitle={t('marketing.rss.empty')}
        emptyAction={
          <Button variant="primary" onClick={() => open('new')} data-testid="rss-email-new">
            <Icon icon={Plus} size="sm" />
            {t('marketing.rss.new')}
          </Button>
        }
        testId="rss-emails"
      >
        {(d) => (
          <Table data-testid="rss-emails-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('marketing.col.campaign')}</TableHead>
                <TableHead>{t('marketing.rss.feed')}</TableHead>
                <TableHead>{t('marketing.rss.when')}</TableHead>
                <TableHead>{t('marketing.col.status')}</TableHead>
                <TableHead>{t('marketing.rss.lastSent')}</TableHead>
                <TableHead>{t('marketing.rss.nextCheck')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.campaigns.map((c) => (
                <TableRow
                  key={c.id}
                  tabIndex={0}
                  className="cursor-pointer"
                  onClick={() => open(c.id)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') open(c.id);
                  }}
                  data-testid={`rss-email-row-${c.id}`}
                >
                  <TableCell className="font-medium">{c.name}</TableCell>
                  <TableCell className="text-text-muted">{c.feedTitle || c.feedUrl}</TableCell>
                  <TableCell>{schedule(c.schedule)}</TableCell>
                  <TableCell>
                    <RssStatus c={c} />
                  </TableCell>
                  <TableCell>
                    <Mono>{c.lastSentAt ? format.dateTime(new Date(c.lastSentAt)) : '—'}</Mono>
                  </TableCell>
                  <TableCell>
                    <Mono>{c.status === 'active' && c.nextCheckAt ? format.dateTime(new Date(c.nextCheckAt)) : '—'}</Mono>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </ReadState>
    </div>
  );
}

interface Draft extends AudienceDraft {
  name: string;
  feedUrl: string;
  templateId: string;
  subject: string;
  from: string;
  fromName: string;
  mode: 'digest' | 'each';
  every: 'day' | 'week';
  weekday: number;
  time: string;
}

const blank: Draft = { name: '', feedUrl: '', templateId: '', subject: '', from: '', fromName: '', mode: 'digest', every: 'week', weekday: 1, time: '09:00', ...emptyAudience };

const draftOf = (c: RssCampaign): Draft => ({
  name: c.name,
  feedUrl: c.feedUrl,
  templateId: c.templateId,
  subject: c.subject,
  from: c.from ?? '',
  fromName: c.fromName ?? '',
  mode: c.mode,
  every: c.schedule.every,
  weekday: c.schedule.weekday ?? 1,
  time: c.schedule.time,
  ...audienceDraft(c.audience),
});

export function RssEmailScreen() {
  const { subAccountId, rssId } = useParams({ strict: false });
  const api = useOptionalApi();
  const { key, becomes } = useFormKey(String(rssId));
  if (!api || !subAccountId || !rssId) return <ModulePage module="marketing" />;
  return <RssEmailPage key={key} subAccountId={subAccountId} rssId={rssId} onMade={becomes} />;
}

function RssEmailPage({ subAccountId, rssId, onMade }: { subAccountId: string; rssId: string; onMade: (id: string) => void }) {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const act = useAct();
  const zone = useZone();
  const isNew = rssId === 'new';
  const found = useToolQuery('email-campaigns.rss.get', isNew ? null : { id: rssId });
  const c = found.data;
  const [draft, setDraft] = useState<Draft>(blank);
  const server = useRef(blank);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!c) return;
    const was = server.current;
    const now = draftOf(c);
    server.current = now;
    setDraft((d) => withServer(d, was, now));
  }, [c]);
  const set = (change: Partial<Draft>) => setDraft((d) => ({ ...d, ...change }));
  const fail = (e: ToolCallError) => {
    setError(e);
    return true;
  };
  const back = () => void navigate({ to: '/s/$subAccountId/marketing', params: { subAccountId }, search: { type: 'email-rss' } });
  const input = () => ({
    name: draft.name.trim(),
    feedUrl: draft.feedUrl.trim(),
    templateId: draft.templateId,
    subject: draft.subject.trim(),
    from: draft.from || null,
    fromName: draft.fromName.trim() || null,
    audience: audienceInput(draft),
    mode: draft.mode,
    schedule: { every: draft.every, ...(draft.every === 'week' ? { weekday: draft.weekday } : {}), time: draft.time },
  });
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      if (isNew) {
        const made = await act({ tool: 'email-campaigns.rss.create', input: input(), done: () => t('marketing.rss.made'), refresh: RSS_READS, onError: fail });
        if (!made) return;
        server.current = draft;
        onMade(made.id);
        void navigate({ to: '/s/$subAccountId/marketing/emails/rss/$rssId', params: { subAccountId, rssId: made.id }, replace: true });
        return;
      }
      await act({ tool: 'email-campaigns.rss.update', input: { id: rssId, ...input() }, done: () => t('marketing.rss.saved'), refresh: RSS_READS, onError: fail });
    } finally {
      setBusy(false);
    }
  };
  const toggle = () => {
    if (!c) return;
    setError(null);
    void act({ tool: 'email-campaigns.rss.update', input: { id: c.id, active: c.status !== 'active' }, done: () => (c.status === 'active' ? t('marketing.rss.paused') : t('marketing.rss.resumed')), refresh: RSS_READS, onError: fail });
  };
  const ready = draft.name.trim() !== '' && draft.feedUrl.trim() !== '' && draft.templateId !== '';

  const body = (
    <div className="grid gap-4 px-6 py-4 lg:grid-cols-3" data-testid="rss-editor">
      <div className="flex min-w-0 flex-col gap-4 lg:col-span-2">
        <ApprovalRequired error={error} />
        {error && error.code !== 'approval_required' ? <Notice tone="danger" title={error.message} data-testid="rss-error" /> : null}
        {c?.lastError ? <Notice tone="danger" title={t('marketing.rss.failing', { since: c.failingSince ? format.dateTime(new Date(c.failingSince)) : '' })} description={c.lastError} data-testid="rss-failing" /> : null}
        <Card title={t('marketing.email.details')}>
          <div className="grid gap-3 p-3 sm:grid-cols-2">
            <div className="flex flex-col gap-1 sm:col-span-2">
              <Label htmlFor="rss-name">{t('marketing.email.name')}</Label>
              <Input id="rss-name" value={draft.name} onChange={(e) => set({ name: e.target.value })} data-testid="rss-name" />
            </div>
            <div className="flex flex-col gap-1 sm:col-span-2">
              <Label htmlFor="rss-feed">{t('marketing.feeds.url')}</Label>
              <Input id="rss-feed" type="url" value={draft.feedUrl} onChange={(e) => set({ feedUrl: e.target.value })} data-testid="rss-feed" />
              {c?.feedTitle ? <span className="text-small text-text-muted">{c.feedTitle}</span> : null}
            </div>
            <div className="flex flex-col gap-1 sm:col-span-2">
              <Label htmlFor="rss-template">{t('marketing.email.template')}</Label>
              <TemplateSelect value={draft.templateId} subject={draft.subject} name={draft.name} onChange={(picked) => set(picked)} disabled={false} id="rss-template" testId="rss-template" />
              <span className="text-small text-text-muted">{t('marketing.rss.templateHint')}</span>
            </div>
            <div className="flex flex-col gap-1 sm:col-span-2">
              <Label htmlFor="rss-subject">{t('marketing.email.subject')}</Label>
              <Input id="rss-subject" value={draft.subject} onChange={(e) => set({ subject: e.target.value })} placeholder={t('marketing.rss.subjectHint')} data-testid="rss-subject" />
            </div>
            <div className="flex flex-col gap-1">
              <Label htmlFor="rss-from">{t('marketing.email.from')}</Label>
              <SenderSelect value={draft.from} onChange={(from) => set({ from })} disabled={false} id="rss-from" />
            </div>
            <div className="flex flex-col gap-1">
              <Label htmlFor="rss-from-name">{t('marketing.email.fromName')}</Label>
              <Input id="rss-from-name" value={draft.fromName} onChange={(e) => set({ fromName: e.target.value })} />
            </div>
            <div className="flex flex-col gap-1 sm:col-span-2">
              <Label htmlFor="rss-mode">{t('marketing.rss.mode')}</Label>
              <Select value={draft.mode} onValueChange={(v) => set({ mode: v as Draft['mode'] })}>
                <SelectTrigger id="rss-mode" data-testid="rss-mode">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="digest">{t('marketing.rss.mode.digest')}</SelectItem>
                  <SelectItem value="each">{t('marketing.rss.mode.each')}</SelectItem>
                </SelectContent>
              </Select>
            </div>
          </div>
        </Card>
        <AudienceCard value={draft} onChange={(a) => set(a)} open testPrefix="rss" />
      </div>
      <div className="flex min-w-0 flex-col gap-4">
        <Card title={t('marketing.rss.when')}>
          <div className="flex flex-col gap-2 p-3">
            <Select value={draft.every} onValueChange={(v) => set({ every: v as Draft['every'] })}>
              <SelectTrigger aria-label={t('marketing.rss.every')} data-testid="rss-every">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="day">{t('marketing.rss.every.day')}</SelectItem>
                <SelectItem value="week">{t('marketing.rss.every.week')}</SelectItem>
              </SelectContent>
            </Select>
            <div className="flex gap-2">
              {draft.every === 'week' ? (
                <Select value={String(draft.weekday)} onValueChange={(v) => set({ weekday: Number(v) })}>
                  <SelectTrigger className="flex-1" aria-label={t('marketing.slots.day')} data-testid="rss-weekday">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {WEEKDAYS.map((d) => (
                      <SelectItem key={d} value={String(d)}>
                        {t(`marketing.slots.weekday.${String(d)}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              ) : null}
              <Input className="w-32" type="time" aria-label={t('marketing.slots.time')} value={draft.time} onChange={(e) => set({ time: e.target.value })} data-testid="rss-time" />
            </div>
            <ZoneNote zone={zone} />
          </div>
        </Card>
        {c ? (
          <Card title={t('marketing.rss.status')}>
            <dl className="flex flex-col gap-2 p-3 text-body" data-testid="rss-status">
              <div className="flex items-center justify-between gap-2">
                <dt className="text-text-muted">{t('marketing.col.status')}</dt>
                <dd>
                  <RssStatus c={c} />
                </dd>
              </div>
              <div className="flex items-center justify-between gap-2">
                <dt className="text-text-muted">{t('marketing.rss.lastSent')}</dt>
                <dd>
                  <Mono>{c.lastSentAt ? format.dateTime(new Date(c.lastSentAt)) : '—'}</Mono>
                </dd>
              </div>
              <div className="flex items-center justify-between gap-2">
                <dt className="text-text-muted">{t('marketing.rss.nextCheck')}</dt>
                <dd>
                  <Mono>{c.status === 'active' && c.nextCheckAt ? format.dateTime(new Date(c.nextCheckAt)) : '—'}</Mono>
                </dd>
              </div>
              <div className="flex items-center justify-between gap-2">
                <dt className="text-text-muted">{t('marketing.rss.sends')}</dt>
                <dd>
                  <Mono>{format.number(c.bulkJobIds.length)}</Mono>
                </dd>
              </div>
            </dl>
          </Card>
        ) : (
          <p className="text-small text-text-muted">{t('marketing.rss.newHint')}</p>
        )}
      </div>
    </div>
  );

  return (
    <div className="flex min-h-full flex-col" data-testid="rss-page">
      <PageHeader
        title={
          <span className="flex items-center gap-2">
            <Button size="icon-sm" variant="ghost" onClick={back} aria-label={t('marketing.back')}>
              <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
            </Button>
            {isNew ? t('marketing.rss.new') : c?.name || t('marketing.rss.title')}
            {c ? <RssStatus c={c} /> : null}
          </span>
        }
        actions={
          <>
            {c ? (
              <Button onClick={toggle} data-testid="rss-toggle">
                <Icon icon={c.status === 'active' ? Pause : Play} size="sm" />
                {c.status === 'active' ? t('marketing.ads.pause') : t('marketing.ads.resume')}
              </Button>
            ) : null}
            <Button variant="primary" disabled={busy || !ready} onClick={() => void save()} data-testid="rss-save">
              <Icon icon={Save} size="sm" />
              {isNew ? t('marketing.rss.start') : t('marketing.save')}
            </Button>
          </>
        }
      />
      {isNew || server.current !== blank ? (
        body
      ) : (
        <ReadState query={found} empty={() => false} icon={Rss} emptyTitle="" testId="rss">
          {() => body}
        </ReadState>
      )}
    </div>
  );
}
