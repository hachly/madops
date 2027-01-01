// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, Icon, Input, Label, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { Check, PencilLine, RotateCcw, Search, Send, Video, X } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { CopyLine } from '../../marketing/common.tsx';
import { ContactName, ReadState, useAct } from '../../money/common.tsx';
import { contactKind } from '../../records/kinds.ts';
import { RecordPicker } from '../../shared/record-picker.tsx';
import type { Channel } from '../types.ts';
import { TESTIMONIAL_READS, type Testimonial } from './types.ts';
import { usePagedList } from '../../shared/pages.tsx';

const STATUSES = ['waiting-review', 'approved', 'rejected', 'withdrawn', 'requested'] as const;
type Status = (typeof STATUSES)[number];
const ALL = 'all';

export interface ResponseFilters {
  collectorId: string | null;
  status: Status | null;
  consent: 'yes' | 'no' | null;
  q: string;
}

export const NO_FILTERS: ResponseFilters = { collectorId: null, status: null, consent: null, q: '' };

function inputOf(filters: ResponseFilters): ToolInput<'testimonials.list'> {
  return {
    limit: 60,
    ...(filters.collectorId ? { collectorId: filters.collectorId } : {}),
    ...(filters.status ? { status: filters.status } : {}),
    ...(filters.consent ? { marketingConsent: filters.consent === 'yes' } : {}),
    ...(filters.q.trim() ? { q: filters.q.trim() } : {}),
  };
}

export function TestimonialList({ filters, setFilters, onCreate }: { filters: ResponseFilters; setFilters: (next: ResponseFilters) => void; onCreate: () => void }) {
  const { t } = useApp();
  const collectors = useToolQuery('testimonials.collectors.list', {});
  const [typed, setTyped] = useState(filters.q);
  const [asking, setAsking] = useState(false);
  useEffect(() => {
    const timer = window.setTimeout(() => {
      if (typed !== filters.q) setFilters({ ...filters, q: typed });
    }, 300);
    return () => window.clearTimeout(timer);
  }, [typed, filters, setFilters]);
  const list = usePagedList('testimonials.list', inputOf(filters));
  const names = new Map((collectors.data?.collectors ?? []).map((c) => [c.id, c.name]));
  const filtered = filters.collectorId !== null || filters.status !== null || filters.consent !== null || filters.q.trim() !== '';
  return (
    <div className="flex flex-col gap-4" data-testid="video-responses">
      <div className="flex flex-wrap items-center gap-2" role="toolbar" aria-label={t('marketing.filters')}>
        <Select value={filters.collectorId ?? ALL} onValueChange={(v) => setFilters({ ...filters, collectorId: v === ALL ? null : v })}>
          <SelectTrigger className="w-60 max-md:w-full" aria-label={t('reputation.video.responses.collector')} data-testid="responses-collector">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('reputation.video.responses.allCollectors')}</SelectItem>
            {(collectors.data?.collectors ?? []).map((c) => (
              <SelectItem key={c.id} value={c.id}>
                {c.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <div className="ms-auto flex flex-wrap items-center gap-2 max-md:ms-0 max-md:w-full">
          <Select value={filters.status ?? ALL} onValueChange={(v) => setFilters({ ...filters, status: v === ALL ? null : (v as Status) })}>
            <SelectTrigger className="w-44 max-md:flex-1" aria-label={t('marketing.col.status')} data-testid="responses-status">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL}>{t('reputation.video.responses.allStatuses')}</SelectItem>
              {STATUSES.map((s) => (
                <SelectItem key={s} value={s}>
                  {t(`reputation.testimonials.status.${s}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Select value={filters.consent ?? ALL} onValueChange={(v) => setFilters({ ...filters, consent: v === 'yes' || v === 'no' ? v : null })}>
            <SelectTrigger className="w-48 max-md:flex-1" aria-label={t('reputation.video.responses.consent')} data-testid="responses-consent">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL}>{t('reputation.video.responses.consentAny')}</SelectItem>
              <SelectItem value="yes">{t('reputation.video.responses.consentYes')}</SelectItem>
              <SelectItem value="no">{t('reputation.video.responses.consentNo')}</SelectItem>
            </SelectContent>
          </Select>
          <div className="relative max-md:w-full">
            <Icon icon={Search} size="sm" className="pointer-events-none absolute start-3 top-1/2 -translate-y-1/2 text-text-muted" />
            <Input className="w-56 ps-9 max-md:w-full" type="search" placeholder={t('reputation.video.responses.search')} aria-label={t('reputation.video.responses.search')} value={typed} onChange={(e) => setTyped(e.target.value)} data-testid="responses-search" />
          </div>
          <Button onClick={() => setAsking(true)} data-testid="testimonial-ask">
            <Icon icon={Video} size="sm" />
            {t('reputation.testimonials.ask')}
          </Button>
        </div>
      </div>
      <ReadState
        query={list}
        empty={(d) => d.testimonials.length === 0}
        icon={Video}
        emptyTitle={filtered ? t('reputation.video.responses.noneFiltered') : t('reputation.video.responses.empty')}
        {...(filtered
          ? {}
          : {
              emptyAction: (
                <Button variant="primary" onClick={onCreate} data-testid="responses-create">
                  {t('reputation.video.createCollector')}
                </Button>
              ),
            })}
        testId="testimonials"
      >
        {(d) => (
          <div className="grid gap-4 lg:grid-cols-2 2xl:grid-cols-3">
            {d.testimonials.map((x) => (
              <ResponseCard key={x.id} item={x} collectorName={x.collectorId ? (names.get(x.collectorId) ?? null) : null} />
            ))}
          </div>
        )}
      </ReadState>
      {list.pager}
      <AskVideoDialog open={asking} onClose={() => setAsking(false)} />
    </div>
  );
}

const TONE: Record<Testimonial['status'], 'success' | 'danger' | 'warning' | 'neutral'> = { approved: 'success', rejected: 'danger', withdrawn: 'danger', 'waiting-review': 'warning', requested: 'neutral' };

export function ResponseCard({ item: x, collectorName }: { item: Testimonial; collectorName: string | null }) {
  const { t, format } = useApp();
  const act = useAct();
  const [editing, setEditing] = useState(false);
  const decide = (status: 'approved' | 'rejected' | 'waiting-review') =>
    void act({ tool: 'testimonials.update', input: { id: x.id, status }, done: () => t(`reputation.video.responses.done.${status}` as MessageKey), refresh: TESTIMONIAL_READS });
  const when = x.video?.receivedAt ?? x.requestedAt;
  return (
    <Card data-testid={`testimonial-${x.id}`}>
      <div className="flex flex-col gap-3 p-4">
        <div className="flex flex-wrap items-center gap-2">
          <span className="min-w-0 truncate text-body-medium text-text">{x.contactId ? <ContactName id={x.contactId} /> : x.author || t('reputation.video.responses.someone')}</span>
          <Badge tone={TONE[x.status]}>{t(`reputation.testimonials.status.${x.status}` as MessageKey)}</Badge>
          {x.marketingConsent ? <Badge tone="success">{t('reputation.video.responses.consentBadge')}</Badge> : null}
          {x.sendStatus === 'blocked' ? <Badge tone="danger">{x.sendDetail ?? t('reputation.request.blocked')}</Badge> : null}
          <span className="ms-auto text-small text-text-muted">{format.date(new Date(when))}</span>
        </div>
        <p className="text-small text-text-muted" data-testid="testimonial-source">
          {x.collectorId
            ? t('reputation.video.responses.through', { name: collectorName ?? t('reputation.video.responses.deletedCollector') })
            : x.channel
              ? t('reputation.video.responses.byLink', { channel: t(`reputation.channel.${x.channel}` as MessageKey) })
              : null}
        </p>
        {x.video?.link ? (
          <video src={x.video.link.url} controls preload="metadata" playsInline className="aspect-video w-full rounded-md border border-border bg-text" data-testid="testimonial-video">
            <track kind="captions" />
          </video>
        ) : null}
        {x.title ? <p className="text-body-medium text-text">{x.title}</p> : null}
        {x.notes ? <p className="text-small whitespace-pre-wrap text-text-secondary">{x.notes}</p> : null}
        {x.status === 'withdrawn' && x.withdrawnAt ? (
          <p className="text-small text-text-muted" data-testid="testimonial-withdrawn">
            {t(x.withdrawnBy === 'contact' ? 'reputation.video.responses.withdrawnByContact' : 'reputation.video.responses.withdrawnByUser', { date: format.date(new Date(x.withdrawnAt)) })}
          </p>
        ) : null}
        <div className="flex flex-wrap gap-2">
          {x.status === 'waiting-review' ? (
            <>
              <Button size="sm" variant="primary" onClick={() => decide('approved')} data-testid="testimonial-approve">
                <Icon icon={Check} size="sm" />
                {t('marketing.approval.approve')}
              </Button>
              <Button size="sm" variant="danger" onClick={() => decide('rejected')} data-testid="testimonial-reject">
                <Icon icon={X} size="sm" />
                {t('marketing.approval.reject')}
              </Button>
            </>
          ) : null}
          {x.status === 'approved' || x.status === 'rejected' ? (
            <Button size="sm" onClick={() => decide('waiting-review')} data-testid="testimonial-review-again">
              <Icon icon={RotateCcw} size="sm" />
              {t('reputation.video.responses.reviewAgain')}
            </Button>
          ) : null}
          {x.status !== 'withdrawn' ? (
            <Button size="sm" variant="ghost" onClick={() => setEditing(true)} data-testid="testimonial-edit">
              <Icon icon={PencilLine} size="sm" />
              {t('reputation.video.responses.edit')}
            </Button>
          ) : null}
          {x.status === 'approved' || x.status === 'waiting-review' || x.status === 'rejected' ? (
            <Button size="sm" variant="ghost" onClick={() => void act({ tool: 'testimonials.update', input: { id: x.id, withdrawn: true }, done: () => t('reputation.testimonials.withdrawnDone'), refresh: TESTIMONIAL_READS })} data-testid="testimonial-withdrawal">
              {t('reputation.testimonials.recordWithdrawal')}
            </Button>
          ) : null}
        </div>
      </div>
      <DetailsDialog item={editing ? x : null} onClose={() => setEditing(false)} />
    </Card>
  );
}

function DetailsDialog({ item, onClose }: { item: Testimonial | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [title, setTitle] = useState('');
  const [notes, setNotes] = useState('');
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!item) return;
    setTitle(item.title);
    setNotes(item.notes);
    setError(null);
  }, [item]);
  if (!item) return null;
  const save = async () => {
    const done = await act({
      tool: 'testimonials.update',
      input: { id: item.id, title: title.trim(), notes },
      done: () => t('reputation.video.responses.saved'),
      refresh: TESTIMONIAL_READS,
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (done) onClose();
  };
  return (
    <Dialog open onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('reputation.video.responses.edit')} closeLabel={t('shell.close')} data-testid="testimonial-details">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          <Label htmlFor="testimonial-title">{t('reputation.video.responses.title')}</Label>
          <Input id="testimonial-title" maxLength={200} value={title} onChange={(e) => setTitle(e.target.value)} data-testid="testimonial-title" />
          <Label htmlFor="testimonial-notes">{t('reputation.video.responses.notes')}</Label>
          <Textarea id="testimonial-notes" rows={4} maxLength={4000} value={notes} onChange={(e) => setNotes(e.target.value)} data-testid="testimonial-notes" />
          {error ? <Notice tone="danger" title={error} /> : null}
          <div className="flex justify-end">
            <Button variant="primary" type="submit" data-testid="testimonial-details-save">
              {t('reputation.settings.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function AskVideoDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [contactId, setContactId] = useState<string | null>(null);
  const [channel, setChannel] = useState<Channel>('email');
  const [message, setMessage] = useState('');
  const [result, setResult] = useState<{ status: string; statusDetail: string | null; url: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const send = async () => {
    if (!contactId) return;
    setError(null);
    const out = await act({
      tool: 'testimonials.request',
      input: { contactId, channel, ...(message.trim() ? { message: message.trim() } : {}) },
      done: () => t('reputation.testimonials.asked'),
      refresh: TESTIMONIAL_READS,
      undoable: false,
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (out) setResult(out);
  };
  return (
    <Dialog
      open={open}
      onOpenChange={(o) => {
        if (!o) {
          setResult(null);
          onClose();
        }
      }}
    >
      <DialogContent title={t('reputation.testimonials.ask')} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3">
          <RecordPicker kind={contactKind} value={contactId} onChange={(id) => setContactId(id)} label={t('reputation.contact')} />
          <Select value={channel} onValueChange={(v) => setChannel(v as Channel)}>
            <SelectTrigger aria-label={t('reputation.channel')}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {(['email', 'sms', 'whatsapp'] as const).map((c) => (
                <SelectItem key={c} value={c}>
                  {t(`reputation.channel.${c}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Textarea aria-label={t('reputation.settings.message')} placeholder={t('reputation.settings.messageHint')} rows={2} value={message} onChange={(e) => setMessage(e.target.value)} />
          {result ? (
            <>
              <Notice tone={result.status === 'sent' ? 'success' : 'warning'} title={t(`reputation.request.${result.status}` as MessageKey)} description={result.statusDetail ?? undefined} />
              <CopyLine value={result.url} />
            </>
          ) : null}
          {error ? <Notice tone="danger" title={error} /> : null}
          <div className="flex justify-end">
            <Button variant="primary" disabled={!contactId} onClick={() => void send()}>
              <Icon icon={Send} size="sm" />
              {t('reputation.send')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
