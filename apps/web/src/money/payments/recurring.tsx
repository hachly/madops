// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Checkbox, Dialog, DialogContent, FieldRow, Icon, Input, Label, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { MoreVertical, Pencil, Repeat, Square } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useContactPage } from '../../shared/contact-page.ts';
import { contactKind } from '../../records/kinds.ts';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { ContactLabel, ContactName, todayIn, useAct, useLocalDate, useMoney } from '../common.tsx';
import { useGivenCurrency } from './commerce-data.ts';
import { CurrencyWait } from './invoice-preview.tsx';
import { LinesEditor, linesInput, newLine, usePrices, type LineDraft } from './lines-editor.tsx';
import { ConfirmDialog, ListBody, ListCard, Segments, sumByCurrency } from './list-parts.tsx';
import { wholeOf } from './promotions.tsx';
import { PAYMENT_READS, type InvoiceSchedule } from './types.ts';
import { CreateFooter } from '../../shared/create-dialog.tsx';
import { useBusinessZone } from '../../shared/business-zone.ts';
import { zoneCity } from '../../shared/zone-picker.tsx';

const INTERVALS = ['week', 'month', 'year'] as const;
type Ending = 'never' | 'count' | 'date';

const RECURRING_VIEWS = ['all', 'running', 'finished'] as const;
type RecurringView = (typeof RECURRING_VIEWS)[number];

const nextOf = (s: InvoiceSchedule) => s.nextIssueOn === undefined ? s.upcoming.find(d => d >= todayIn(s.timeZone)) ?? null : s.nextIssueOn;

export function RecurringList({ creating, onNew, onClosed }: { creating: boolean; onNew: () => void; onClosed: () => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const money = useMoney();
  const localDate = useLocalDate();
  const [view, setView] = useState<RecurringView>('all');
  const [editing, setEditing] = useState<InvoiceSchedule | null>(null);
  const [ending, setEnding] = useState<InvoiceSchedule | null>(null);
  const list = useToolQuery('payments.invoices.schedules.list', { limit: 200 });
  const all: readonly InvoiceSchedule[] = list.data?.schedules ?? [];
  const shown = all.filter(s => view === 'all' || (nextOf(s) !== null) === (view === 'running'));
  const buyers = useContactPage(shown.map(s => s.contactId));
  const { prices } = usePrices(shown.flatMap(s => s.lines.flatMap(line => line.priceId ? [line.priceId] : [])));
  const invoices = useToolQuery('payments.invoices.list', shown.some(s => s.lastIssuedOn === undefined && s.issuedInvoiceIds.length > 0) ? { limit: 200 } : null);
  const issuedOn = new Map((invoices.data?.invoices ?? []).map((i) => [i.id, i.issuedOn] as const));
  const lastIssued = (s: InvoiceSchedule) => {
    if (s.lastIssuedOn !== undefined) return s.lastIssuedOn;
    const last = s.issuedInvoiceIds.at(-1);
    return last ? (issuedOn.get(last) ?? null) : null;
  };
  const end = (s: InvoiceSchedule) => act({ tool: 'payments.invoices.schedules.update', input: { id: s.id, endsOn: todayIn(s.timeZone) }, done: () => t('money.recurring.ended'), refresh: PAYMENT_READS });
  const amountOf = (s: InvoiceSchedule): string => {
    const units = s.lines.map((l) => ({ unit: l.priceId ? (prices.get(l.priceId)?.price.amount ?? null) : (l.unitAmount ?? null), quantity: l.quantity }));
    if (units.some((u) => u.unit === null)) return '—';
    return sumByCurrency(units.flatMap(({ unit, quantity }) => (unit ? [{ amountMicros: Number(BigInt(Math.round(unit.amountMicros)) * BigInt(quantity)), currency: unit.currency }] : []))).map(money).join(' · ') || '—';
  };
  const segments = RECURRING_VIEWS.map((v) => ({
    id: v,
    label: v === 'all' ? t('money.payments.all') : t(`money.recurring.view.${v}` as MessageKey),
    ...(list.data ? { count: all.filter((s) => v === 'all' || (nextOf(s) !== null) === (v === 'running')).length } : {}),
  }));
  return (
    <>
      <ListCard label={t('money.payments.filters')} toolbar={<Segments label={t('money.payments.status')} segments={segments} value={view} onChange={setView} testId="recurring-view" />}>
        <ListBody
          query={list}
          empty={() => shown.length === 0}
          icon={Repeat}
          emptyTitle={view !== 'all' ? t('money.payments.noMatch') : t('money.recurring.empty')}
          emptyAction={view !== 'all' ? undefined : <Button variant="primary" onClick={onNew}>{t('money.recurring.new')}</Button>}
          testId="recurring"
        >
          {() => (
            <Table data-testid="recurring-table">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('money.recurring.name')}</TableHead>
                  <TableHead>{t('money.invoice.contact')}</TableHead>
                  <TableHead>{t('money.recurring.lastIssued')}</TableHead>
                  <TableHead>{t('money.recurring.frequency')}</TableHead>
                  <TableHead className="text-end">{t('money.invoice.amount')}</TableHead>
                  <TableHead>{t('money.recurring.next')}</TableHead>
                  <TableHead>{t('money.payments.status')}</TableHead>
                  <TableHead className="w-12">
                    <span className="sr-only">{t('money.payments.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {shown.map((s) => {
                  const upcoming = nextOf(s);
                  const last = lastIssued(s);
                  return (
                    <TableRow key={s.id} data-testid="recurring-row">
                      <TableCell className="text-text" data-testid="recurring-name">
                        {s.name ?? <span className="text-text-muted">{t('money.recurring.unnamed')}</span>}
                      </TableCell>
                      <TableCell>
                        <ContactLabel id={s.contactId} row={buyers.rows.get(s.contactId)} loading={buyers.loading} />
                      </TableCell>
                      <TableCell data-testid="recurring-last">{last ? localDate(last) : s.issuedInvoiceIds.length ? '—' : <span className="text-text-muted">{t('money.recurring.notYet')}</span>}</TableCell>
                      <TableCell>
                        <span className="flex flex-wrap items-center gap-2">
                          {t(s.every === 1 ? 'money.recurring.everyOne' : 'money.recurring.everyN', { every: format.number(s.every), interval: t(`money.interval.${s.interval}` as MessageKey) })}
                          {s.autoCharge ? <Badge tone="accent">{t('money.recurring.autoCharge')}</Badge> : null}
                        </span>
                      </TableCell>
                      <TableCell className="text-end">
                        <Mono>{amountOf(s)}</Mono>
                      </TableCell>
                      <TableCell>
                        {upcoming ? localDate(upcoming) : '—'}
                        {upcoming && (s.endsOn || s.count !== null) ? (
                          <span className="block text-small text-text-muted">
                            {s.endsOn ? t('money.recurring.untilDate', { date: localDate(s.endsOn) }) : t('money.recurring.afterCount', { count: format.number(s.count ?? 0) })}
                          </span>
                        ) : null}
                      </TableCell>
                      <TableCell>
                        <Badge tone={upcoming ? 'success' : 'neutral'} data-testid="recurring-status">
                          {upcoming ? t('money.recurring.view.running') : t('money.recurring.finished')}
                        </Badge>
                      </TableCell>
                      <TableCell className="text-end">
                        {upcoming ? (
                          <Menu>
                            <MenuTrigger asChild>
                              <Button size="icon-sm" variant="ghost" aria-label={t('money.payments.actions')} data-testid="recurring-actions">
                                <Icon icon={MoreVertical} size="sm" />
                              </Button>
                            </MenuTrigger>
                            <MenuContent>
                              <MenuItem onSelect={() => setEditing(s)} data-testid="recurring-edit">
                                <Icon icon={Pencil} size="sm" />
                                {t('money.recurring.edit')}
                              </MenuItem>
                              <MenuItem className="text-danger" onSelect={() => setEnding(s)} data-testid="recurring-end">
                                <Icon icon={Square} size="sm" />
                                {t('money.recurring.end')}
                              </MenuItem>
                            </MenuContent>
                          </Menu>
                        ) : null}
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          )}
        </ListBody>
      </ListCard>
      {creating ? <ScheduleDialog schedule={null} onClose={onClosed} /> : null}
      {editing ? <ScheduleDialog schedule={editing} onClose={() => setEditing(null)} /> : null}
      <ConfirmDialog
        open={ending !== null}
        title={t('money.recurring.endTitle')}
        confirm={t('money.recurring.end')}
        keep={t('money.recurring.endKeep')}
        onConfirm={() => {
          if (ending) void end(ending);
          setEnding(null);
        }}
        onClose={() => setEnding(null)}
        testId="recurring-end-dialog"
      />
    </>
  );
}

const draftOfScheduleLine = (l: InvoiceSchedule['lines'][number]): LineDraft => ({
  key: crypto.randomUUID(),
  priceId: l.priceId ?? null,
  description: l.description ?? '',
  quantity: l.quantity,
  unitMicros: l.unitAmount?.amountMicros ?? null,
});

const NONE = 'none';

function ScheduleDialog({ schedule, onClose }: { schedule: InvoiceSchedule | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const localDate = useLocalDate();
  const { zone } = useBusinessZone();
  const place = useGivenCurrency(schedule?.lines);
  const known = place.currency;
  const currency = known ?? '';
  const [name, setName] = useState(schedule?.name ?? '');
  const [contactId, setContactId] = useState<string | null>(schedule?.contactId ?? null);
  const planFixed = schedule !== null && schedule.issuedInvoiceIds.length > 0;
  const [lines, setLines] = useState<LineDraft[]>(() => (schedule?.lines.length ? schedule.lines.map(draftOfScheduleLine) : [newLine()]));
  const [period, setPeriod] = useState<(typeof INTERVALS)[number]>(schedule?.interval ?? 'month');
  const [every, setEvery] = useState(String(schedule?.every ?? 1));
  const [startsOn, setStartsOn] = useState(() => schedule?.startsOn ?? todayIn(zone));
  const [ending, setEnding] = useState<Ending>(schedule?.endsOn ? 'date' : schedule?.count != null ? 'count' : 'never');
  const [count, setCount] = useState(String(schedule?.count ?? 12));
  const [endsOn, setEndsOn] = useState(schedule?.endsOn ?? '');
  const [email, setEmail] = useState(schedule ? schedule.channels.includes('email') : true);
  const [sms, setSms] = useState(schedule ? schedule.channels.includes('sms') : false);
  const [card, setCard] = useState<string>(schedule?.paymentMethodId ?? NONE);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const cards = useToolQuery('payments.cards.list', contactId ? { contactId } : null);
  const saved = (cards.data?.cards ?? []).filter((c) => c.removedAt === null);
  const input = linesInput(lines, currency);
  const channels = [...(email ? (['email'] as const) : []), ...(sms ? (['sms'] as const) : [])];
  const kept = schedule?.paymentMethodId && !saved.some((c) => c.id === schedule.paymentMethodId) ? schedule.paymentMethodId : null;
  const save = async () => {
    if (!contactId) return;
    setBusy(true);
    setError(null);
    const onError = (caught: ToolCallError) => {
      setError(caught);
      return true;
    };
    const ends = { ...(ending === 'count' && wholeOf(count) !== undefined ? { count: wholeOf(count) } : {}), ...(ending === 'date' && endsOn ? { endsOn } : {}) };
    const done = schedule
      ? await act({
          tool: 'payments.invoices.schedules.update',
          input: {
            id: schedule.id,
            name: name.trim() || null,
            lines: input,
            channels,
            ...(planFixed ? {} : { interval: period, every: wholeOf(every) ?? 1, startsOn }),
            count: ending === 'count' ? (wholeOf(count) ?? null) : null,
            endsOn: ending === 'date' && endsOn ? endsOn : null,
            paymentMethodId: card === NONE ? null : card,
          },
          done: () => t('money.recurring.saved'),
          refresh: PAYMENT_READS,
          onError,
        })
      : await act({
          tool: 'payments.invoices.schedules.create',
          input: {
            contactId,
            lines: input,
            interval: period,
            every: wholeOf(every) ?? 1,
            startsOn,
            timeZone: zone,
            channels,
            ...(name.trim() ? { name: name.trim() } : {}),
            ...(card !== NONE ? { paymentMethodId: card } : {}),
            ...ends,
          },
          done: () => t('money.recurring.made'),
          refresh: PAYMENT_READS,
          onError,
        });
    setBusy(false);
    if (done) onClose();
  };
  const field = (path: string) => error?.fieldMessage(path) ?? null;
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={schedule ? t('money.recurring.editTitle') : t('money.recurring.new')} closeLabel={t('shell.close')} className="sm:max-w-3xl" data-testid="recurring-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error && !error.body.fields?.length ? <Notice tone="danger" title={schedule ? t('money.recurring.notSaved') : t('money.recurring.refused')} description={error.message} /> : null}
          <FieldRow label={t('money.recurring.name')} htmlFor="recurring-name" error={field('name')}>
            <Input id="recurring-name" value={name} maxLength={100} onChange={(e) => setName(e.target.value)} data-testid="recurring-name-input" />
          </FieldRow>
          <div className="grid gap-3 sm:grid-cols-2">
            <FieldRow label={t('money.invoice.contact')} htmlFor="recurring-contact" error={field('contactId')}>
              {schedule ? (
                <div id="recurring-contact" className="flex h-control items-center text-body text-text">
                  <ContactName id={schedule.contactId} />
                </div>
              ) : (
                <RecordPicker
                  id="recurring-contact"
                  kind={contactKind}
                  value={contactId}
                  onChange={(id) => {
                    setContactId(id);
                    setCard(NONE);
                  }}
                  label={t('money.invoice.contact')}
                />
              )}
            </FieldRow>
            <FieldRow label={t('money.recurring.startsOn')} htmlFor="recurring-starts" error={field('startsOn')}>
              {planFixed && schedule ? (
                <div id="recurring-starts" className="flex h-control items-center text-body text-text">
                  {localDate(schedule.startsOn)}
                </div>
              ) : (
                <Input id="recurring-starts" type="date" value={startsOn} onChange={(e) => setStartsOn(e.target.value)} />
              )}
            </FieldRow>
            <FieldRow label={t('money.recurring.repeat')} htmlFor="recurring-every" error={field('every')}>
              <div className="flex items-center gap-2">
                <Input id="recurring-every" inputMode="numeric" className="w-16" value={every} disabled={planFixed} onChange={(e) => setEvery(e.target.value)} />
                <Select value={period} disabled={planFixed} onValueChange={(v) => setPeriod(v as (typeof INTERVALS)[number])}>
                  <SelectTrigger className="min-w-0 flex-1" aria-label={t('money.recurring.interval')}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {INTERVALS.map((iv) => (
                      <SelectItem key={iv} value={iv}>
                        {t(`money.recurring.intervalPick.${iv}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            </FieldRow>
            <FieldRow label={t('money.recurring.ends')} htmlFor="recurring-ending" error={field('count') ?? field('endsOn')}>
              <div className="flex items-center gap-2">
                <Select value={ending} onValueChange={(v) => setEnding(v as Ending)}>
                  <SelectTrigger id="recurring-ending" className="min-w-0 flex-1">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="never">{t('money.recurring.ending.never')}</SelectItem>
                    <SelectItem value="count">{t('money.recurring.ending.count')}</SelectItem>
                    <SelectItem value="date">{t('money.recurring.ending.date')}</SelectItem>
                  </SelectContent>
                </Select>
                {ending === 'count' ? <Input aria-label={t('money.recurring.ending.count')} inputMode="numeric" className="w-16" value={count} onChange={(e) => setCount(e.target.value)} /> : null}
                {ending === 'date' ? <Input aria-label={t('money.recurring.ending.date')} type="date" className="w-40" value={endsOn} onChange={(e) => setEndsOn(e.target.value)} /> : null}
              </div>
            </FieldRow>
            <FieldRow label={t('money.recurring.autoPay')} htmlFor="recurring-card" error={field('paymentMethodId')}>
              <Select value={card} disabled={!contactId} onValueChange={setCard}>
                <SelectTrigger id="recurring-card" data-testid="recurring-card">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {kept ? <SelectItem value={kept}>{t('money.recurring.keepCard')}</SelectItem> : null}
                  <SelectItem value={NONE}>{t('money.recurring.noAutoPay')}</SelectItem>
                  {saved.map((c) => (
                    <SelectItem key={c.id} value={c.id}>
                      {t('money.recurring.cardLabel', { brand: c.brand, last4: c.last4, month: String(c.expMonth).padStart(2, '0'), year: String(c.expYear).slice(-2) })}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
            <FieldRow label={t('money.recurring.sendBy')} htmlFor="recurring-email">
              <div className="flex h-control items-center gap-4">
                <span className="flex items-center gap-2">
                  <Checkbox id="recurring-email" checked={email} onCheckedChange={(v) => setEmail(v === true)} />
                  <Label htmlFor="recurring-email">{t('money.channel.email')}</Label>
                </span>
                <span className="flex items-center gap-2">
                  <Checkbox id="recurring-sms" checked={sms} onCheckedChange={(v) => setSms(v === true)} />
                  <Label htmlFor="recurring-sms">{t('money.channel.sms')}</Label>
                </span>
              </div>
            </FieldRow>
          </div>
          {known === null ? <CurrencyWait error={place.error} retry={place.retry} /> : <LinesEditor lines={lines} onChange={setLines} currency={known} />}
          {field('lines') ? <p className="text-small text-danger">{field('lines')}</p> : null}
          <p className="text-small text-text-muted">{t('money.recurring.zone', { zone: zoneCity(schedule?.timeZone ?? zone) })}</p>
          <CreateFooter onCancel={onClose} action={schedule ? t('money.recurring.save') : t('money.recurring.create')} disabled={busy || known === null || !contactId || input.length === 0 || (!email && !sms)} testId="recurring-submit" />
        </form>
      </DialogContent>
    </Dialog>
  );
}
