// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Dialog, DialogContent, FieldRow, Input, Mono, Notice, Tabs, TabsList, TabsTrigger } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { clockOptions } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../shared/act.tsx';
import { mayShow, useMay } from '../../shared/may.tsx';
import { usePeople } from '../../shared/people.tsx';
import { useVisitWords } from '../../shared/visits.tsx';
import { DateInput } from '../../shared/date-input.tsx';
import { useVisitTime } from '../../shared/visit-time.ts';

type VisitLine = ToolOutput<'memberships.visits.list'>['history'][number];
const SHOWN = 5;

export function VisitsCard({ contactId, subAccountId }: { contactId: string; subAccountId: string }) {
  const { t, format, prefs } = useApp();
  const words = useVisitWords();
  const visitTime = useVisitTime();
  const { byId } = usePeople();
  const { may, probe } = useMay(['memberships.visits.adjust'], { failedIsNone: true });
  const [changing, setChanging] = useState(false);
  const [all, setAll] = useState(false);
  const visits = useToolQuery('memberships.visits.list', { contactIds: [contactId], history: true }).data;
  const balance = visits?.balances[0];
  const booked = useToolQuery('calendars.bookings.list', visits?.history.some((h) => h.bookingId) ? { contactId, filter: 'all', sort: '-start', limit: 200 } : null).data?.bookings;
  const calendars = useToolQuery('calendars.list', booked ? {} : null).data?.calendars;
  if (!visits || !balance || (!visits.sold && visits.history.length === 0)) return null;
  const said = (h: VisitLine) => (h.kind === 'ended' ? null : h.reason) ?? (h.kind === 'grant' ? (h.name ?? t('visits.line.grant')) : t(`visits.line.${h.kind}` as MessageKey));
  const when = new Intl.DateTimeFormat(prefs.dateLocale, { timeZone: prefs.timeZone, weekday: 'short', day: 'numeric', month: 'short', ...clockOptions(prefs.hourCycle) });
  const classOf = (h: VisitLine) => {
    const booking = h.kind === 'used' || h.kind === 'back' ? booked?.find((b) => b.id === h.bookingId) : undefined;
    const calendar = calendars?.find((c) => c.id === booking?.calendarId);
    return booking && calendar ? { id: booking.id, words: `${calendar.name}, ${h.date ? words.day(h.date) : (visitTime(calendar.id, booking.start)?.dated ?? when.format(new Date(booking.start)))}` } : null;
  };
  const moved = (h: VisitLine) => (!h.visits ? '' : `${h.visits > 0 ? '+' : '−'}${format.number(Math.abs(h.visits))}`);
  return (
    <Card
      title={t('visits.title')}
      data-testid="visits-card"
      actions={
        mayShow(may, 'memberships.visits.adjust') ? (
          <Button size="sm" onClick={() => setChanging(true)} data-testid="visits-change">
            {t('visits.change')}
          </Button>
        ) : null
      }
    >
      {probe}
      <div className="flex flex-col gap-3 p-3">
        <ul className="flex flex-col gap-1" data-testid="visits-left">
          {balance.packs.length === 0 ? <li className="text-body-medium text-text">{t('visits.left', { count: 0 })}</li> : null}
          {balance.packs.map((p) => (
            <li key={p.id} className="flex flex-col">
              <span className="text-body-medium text-text">{words.left(p)}</span>
              {p.name ? <span className="text-small text-text-muted">{p.name}</span> : null}
            </li>
          ))}
        </ul>
        {visits.history.length ? (
          <ul className="flex flex-col divide-y divide-border border-t border-border" data-testid="visits-history">
            {visits.history.slice(0, all ? undefined : SHOWN).map((h) => {
              const of = classOf(h);
              return (
                <li key={h.id} className="flex items-center gap-2 py-1.5">
                  <span className="flex min-w-0 flex-1 flex-col">
                    {of ? (
                      <Link to="/s/$subAccountId/calendars/appointments/$bookingId" params={{ subAccountId, bookingId: of.id }} className="text-body text-text hover:underline">
                        {of.words}
                      </Link>
                    ) : (
                      <span className="truncate text-body text-text">{said(h)}</span>
                    )}
                    <span className="text-caption text-text-muted">{[of ? said(h) : null, format.date(new Date(h.at)), h.kind === 'adjusted' && h.by ? byId(h.by.id)?.name : null].filter(Boolean).join(' · ')}</span>
                  </span>
                  <Mono className="text-body text-text">{moved(h)}</Mono>
                </li>
              );
            })}
          </ul>
        ) : null}
        {!all && visits.history.length > SHOWN ? (
          <Button variant="ghost" size="sm" className="self-center" onClick={() => setAll(true)} data-testid="visits-more">
            {t('visits.more')}
          </Button>
        ) : null}
      </div>
      {changing ? <ChangeVisits contactId={contactId} open={balance.packs.some((p) => p.left !== null && p.status !== 'paused')} onClose={() => setChanging(false)} /> : null}
    </Card>
  );
}

function ChangeVisits({ contactId, open, onClose }: { contactId: string; open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [way, setWay] = useState<'add' | 'take'>('add');
  const [count, setCount] = useState('1');
  const [reason, setReason] = useState('');
  const [until, setUntil] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const visits = Math.max(0, Number.parseInt(count, 10) || 0);
  const dated = way === 'add' && !open;
  const save = async () => {
    const done = await act({
      tool: 'memberships.visits.adjust',
      input: { contactId, visits: way === 'add' ? visits : -visits, reason: reason.trim(), ...(dated ? { until } : {}) },
      done: () => t(way === 'add' ? 'visits.added' : 'visits.taken', { count: visits }),
      refresh: ['memberships.visits.list'],
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (done) onClose();
  };
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('visits.change')} closeLabel={t('shell.close')} data-testid="visits-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
          <Tabs value={way} onValueChange={(v) => setWay(v === 'take' ? 'take' : 'add')}>
            <TabsList aria-label={t('visits.change')}>
              <TabsTrigger value="add">{t('visits.add')}</TabsTrigger>
              <TabsTrigger value="take" data-testid="visits-take">
                {t('visits.take')}
              </TabsTrigger>
            </TabsList>
          </Tabs>
          <FieldRow label={t('portal.plan.visits.count')} htmlFor="visits-count">
            <Input id="visits-count" type="number" min={1} className="w-24" value={count} onChange={(e) => setCount(e.target.value)} data-testid="visits-count" />
          </FieldRow>
          {dated ? (
            <FieldRow label={t('visits.lastDay')} htmlFor="visits-until">
              <DateInput id="visits-until" value={until} onDate={setUntil} data-testid="visits-until" />
            </FieldRow>
          ) : null}
          <FieldRow label={t('visits.reason')} htmlFor="visits-reason">
            <Input id="visits-reason" value={reason} onChange={(e) => setReason(e.target.value)} data-testid="visits-reason" />
          </FieldRow>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={visits === 0 || !reason.trim() || (dated && !until)} data-testid="visits-save">
              {t('portal.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
