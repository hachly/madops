// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, ChoiceCards, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, type ChoiceCardOption } from '@mados/ui';
import { addDays, dateOf, instantAt, isTimeZone, offsetAt, type LocalDate } from '@mados/shared/local-time';
import { Calendar, CalendarCheck, CalendarClock, CalendarPlus, Clock, Hourglass, ListChecks, ListFilter, MailOpen, MessageSquare, MousePointerClick, Repeat, UserCheck } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../../api/api-context.tsx';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import type { Branch } from '../types.ts';
import { changeQuestion, stepsGoneWith, useConfirm } from '../confirm.tsx';
import { filterOf, SegmentsEditor, segmentsOf, useConditionFields } from './conditions.tsx';
import { Choice, Field, num, NumberField, obj, str, SwitchRow, type FormProps } from './fields.tsx';

const MODES = ['period', 'date', 'recurring', 'appointment', 'reply', 'user-reply', 'link-click', 'conditions', 'weekday', 'field', 'email-open', 'task-completed', 'appointment-booked'] as const;
type Mode = (typeof MODES)[number];
const EVENTS: readonly Mode[] = ['reply', 'email-open', 'task-completed', 'appointment-booked', 'user-reply', 'link-click'];
const TWO_PATHS: readonly Mode[] = [...EVENTS, 'conditions'];
const TIMED: readonly Mode[] = ['period', 'date', 'weekday', 'field', 'appointment'];
const ICONS = {
  period: Hourglass,
  date: CalendarClock,
  recurring: Repeat,
  weekday: Clock,
  field: Calendar,
  appointment: CalendarCheck,
  reply: MessageSquare,
  'user-reply': UserCheck,
  'link-click': MousePointerClick,
  conditions: ListFilter,
  'email-open': MailOpen,
  'task-completed': ListChecks,
  'appointment-booked': CalendarPlus,
} as const;
const MET_ID: Readonly<Record<string, string>> = { reply: 'replied', 'email-open': 'opened', 'task-completed': 'completed', 'appointment-booked': 'booked' };
const EVERY = ['day', 'week', 'month'] as const;

const UNITS = ['minutes', 'hours', 'days'] as const;
type Unit = (typeof UNITS)[number];
const WEEKDAYS = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'] as const;
const ANY = 'any';
const MINUTES: Readonly<Record<Unit, number>> = { minutes: 1, hours: 60, days: 1440 };

interface Until {
  at?: string;
  weekday?: string;
  time?: string;
  field?: { name: string; offsetDays: number };
  appointment?: { offsetMinutes: number };
  recurring?: Recurring;
}

interface Recurring {
  every: string;
  days?: string[] | undefined;
  dayOfMonth?: number | undefined;
  time: string;
  closes?: string | undefined;
}

function modeOf(step: FormProps['step']): Mode | null {
  const event = obj(step['event']);
  if (typeof event['kind'] === 'string' && (EVENTS as readonly string[]).includes(event['kind'])) return event['kind'] as Mode;
  if (step['conditions'] !== undefined) return 'conditions';
  if (step['for'] !== undefined) return 'period';
  const until = obj(step['until']) as Until;
  if (until.recurring !== undefined) return 'recurring';
  if (until.at !== undefined) return 'date';
  if (until.field !== undefined) return 'field';
  if (until.appointment !== undefined) return 'appointment';
  if (until.weekday !== undefined || until.time !== undefined) return 'weekday';
  return null;
}

function localOf(at: string, zone: string): string {
  const ms = Date.parse(at);
  if (Number.isNaN(ms)) return '';
  return new Date(ms + offsetAt(ms, zone)).toISOString().slice(0, 16);
}

function instantOf(local: string, zone: string): string | null {
  const [date, time] = local.split('T');
  if (!date || !time || !/^\d{4}-\d{2}-\d{2}$/.test(date)) return null;
  const ms = instantAt(date as LocalDate, time.slice(0, 5), zone);
  return Number.isNaN(ms) ? null : new Date(ms).toISOString().replace(/\.\d{3}Z$/, 'Z');
}

function splitMinutes(minutes: number): { amount: number; unit: Unit; after: boolean } {
  const size = Math.abs(minutes);
  const unit: Unit = size !== 0 && size % 1440 === 0 ? 'days' : size !== 0 && size % 60 === 0 ? 'hours' : 'minutes';
  return { amount: size / MINUTES[unit], unit, after: minutes > 0 };
}

export function WaitForm({ step, definition, set, readOnly, onRemoveBranch }: FormProps) {
  const { t, prefs, format } = useApp();
  const mode = modeOf(step);
  const [choosing, setChoosing] = useState(mode === null);
  const settingsZone = str(definition.settings.timeZone);
  const placeZone = useToolQuery('settings.get', settingsZone === 'sub-account' ? { key: 'general.time-zone' } : null);
  const waitingForZone = settingsZone === 'sub-account' && placeZone.loading;
  const subAccountZone = str(placeZone.data?.value);
  const zone = isTimeZone(settingsZone) ? settingsZone : settingsZone === 'sub-account' && isTimeZone(subAccountZone) ? subAccountZone : prefs.timeZone;
  const cards: ChoiceCardOption[] = MODES.map((m) => ({ value: m, icon: ICONS[m], title: t(`automation.panel.wait.type.${m}` as MessageKey) }));
  const branches = step.branches ?? [];

  const confirm = useConfirm();
  const pick = async (next: Mode) => {
    setChoosing(false);
    if (next === mode) return;
    const gone = !TWO_PATHS.includes(next) && branches.length > 1 ? stepsGoneWith(definition, step.id, branches.slice(1).map((b) => b.id)) : [];
    if (gone.length > 0 && !(await confirm.ask(changeQuestion(definition, t('automation.confirm.wait.title'), gone, t, format.list)))) return;
    const change: Record<string, unknown> = { for: undefined, until: undefined, event: undefined, conditions: undefined };
    if (!TIMED.includes(next)) change['advanceWindow'] = undefined;
    if (next === 'period') change['for'] = { amount: 1, unit: 'days' };
    if (next === 'date') change['until'] = { at: instantOf(`${addDays(dateOf(Date.now(), zone), 1)}T09:00`, zone) ?? undefined };
    if (next === 'weekday') change['until'] = { weekday: 'mon', time: '09:00' };
    if (next === 'field') change['until'] = { field: { name: 'dateOfBirth', offsetDays: 0 }, time: '09:00' };
    if (next === 'appointment') change['until'] = { appointment: { offsetMinutes: -60 } };
    if (next === 'recurring') change['until'] = { recurring: { every: 'day', time: '09:00' } };
    if (EVENTS.includes(next)) change['event'] = { kind: next, within: { amount: 1, unit: 'days' } };
    if (next === 'conditions') change['conditions'] = { filter: { field: 'tags', op: 'contains', value: '' }, within: { amount: 1, unit: 'days' } };
    if (TWO_PATHS.includes(next)) {
      if (branches.length < 2) {
        const met: Branch = { id: MET_ID[next] ?? 'happened', name: t(`automation.panel.wait.met.${next}` as MessageKey) || t('automation.panel.wait.happened'), next: step.next ?? branches[0]?.next ?? null };
        const timeout: Branch = { id: 'timed-out', name: t('automation.panel.wait.timedOut'), next: null };
        change['branches'] = [met, timeout];
        change['next'] = undefined;
      }
    } else if (branches.length > 0) {
      change['branches'] = undefined;
      change['next'] = branches[0]?.next ?? null;
      const others = branches.slice(1);
      const last = others.pop();
      for (const other of others) onRemoveBranch(other.id, undefined, true);
      if (last) {
        onRemoveBranch(last.id, change, true);
        return;
      }
    }
    set(change, false);
  };

  if (choosing || mode === null) {
    return (
      <div className="flex flex-col gap-2" data-testid="wait-types">
        {confirm.dialog}
        <ChoiceCards rows label={t('automation.panel.wait.types')} options={cards} value={mode} onValueChange={(v) => (readOnly ? undefined : void pick(v as Mode))} />
        {mode !== null ? (
          <Button size="sm" variant="ghost" className="self-start" onClick={() => setChoosing(false)}>
            {t('automation.panel.wait.keep')}
          </Button>
        ) : null}
      </div>
    );
  }

  const until = obj(step['until']) as Until;
  const setUntil = (change: { [K in keyof Until]?: Until[K] | undefined }, soon = false) => set({ until: Object.fromEntries(Object.entries({ ...until, ...change }).filter(([, v]) => v !== undefined)) }, soon);
  return (
    <div className="flex flex-col gap-3" data-testid="wait-form">
      {confirm.dialog}
      <div className="flex items-center justify-between gap-2 rounded-md border border-border bg-surface-subtle px-3 py-2" data-testid="wait-selected">
        <span className="min-w-0 truncate text-body-medium text-text">{t(`automation.panel.wait.type.${mode}` as MessageKey)}</span>
        {!readOnly ? (
          <Button size="sm" variant="secondary" onClick={() => setChoosing(true)} data-testid="wait-change-type">
            {t('automation.panel.wait.change')}
          </Button>
        ) : null}
      </div>
      {mode === 'period' ? <PeriodFields step={step} set={set} readOnly={readOnly} /> : null}
      {mode === 'date' ? (
        <Field label={t('automation.panel.wait.dateTime')} hint={waitingForZone ? t('shared.loading') : t('automation.panel.wait.zoneHint', { zone })}>
          {(id) => waitingForZone ? <Skeleton id={id} className="h-control w-full" /> : (
            <Input
              id={id}
              type="datetime-local"
              value={until.at ? localOf(until.at, zone) : ''}
              readOnly={readOnly}
              onChange={(e) => {
                const at = instantOf(e.target.value, zone);
                if (at) setUntil({ at });
              }}
            />
          )}
        </Field>
      ) : null}
      {mode === 'weekday' ? (
        <div className="grid grid-cols-2 gap-2">
          <Choice
            label={t('automation.panel.wait.weekday')}
            value={until.weekday && (WEEKDAYS as readonly string[]).includes(until.weekday) ? (until.weekday as (typeof WEEKDAYS)[number]) : ANY}
            options={[ANY, ...WEEKDAYS]}
            disabled={readOnly}
            words={(d) => t(`automation.panel.wait.day.${d}` as MessageKey)}
            onChange={(d) => setUntil({ weekday: d === ANY ? undefined : d })}
          />
          <TimeField label={t('automation.panel.wait.time')} value={until.time ?? ''} readOnly={readOnly} onChange={(time) => setUntil({ time })} />
        </div>
      ) : null}
      {mode === 'field' ? <FieldDateFields until={until} setUntil={setUntil} readOnly={readOnly} /> : null}
      {mode === 'appointment' ? <AppointmentOffset minutes={until.appointment?.offsetMinutes ?? 0} readOnly={readOnly} onChange={(offsetMinutes) => setUntil({ appointment: { offsetMinutes } })} /> : null}
      {mode === 'recurring' ? <RecurringFields value={until.recurring ?? { every: 'day', time: '09:00' }} readOnly={readOnly} onChange={(recurring, soon) => setUntil({ recurring }, soon)} /> : null}
      {mode === 'weekday' || mode === 'field' || mode === 'appointment' || mode === 'recurring' ? <p className="text-caption text-text-muted">{t('automation.panel.wait.contactZone')}</p> : null}
      {mode === 'link-click' ? <LinkPick step={step} set={set} readOnly={readOnly} /> : null}
      {mode === 'conditions' ? <ConditionsFields step={step} definition={definition} set={set} readOnly={readOnly} /> : null}
      {EVENTS.includes(mode) ? <EventFields step={step} set={set} readOnly={readOnly} /> : null}
      {TIMED.includes(mode) ? <AdvanceWindow step={step} set={set} readOnly={readOnly} /> : null}
    </div>
  );
}

function DaysPick({ label, value, onChange, readOnly }: { label: string; value: readonly string[]; onChange: (days: string[]) => void; readOnly: boolean }) {
  const { t } = useApp();
  return (
    <fieldset className="flex flex-col gap-2">
      <legend className="text-small-medium text-text">{label}</legend>
      <div className="flex flex-wrap gap-3">
        {WEEKDAYS.map((d) => (
          <label key={d} className="flex items-center gap-1 text-body text-text">
            <Checkbox checked={value.includes(d)} disabled={readOnly} onCheckedChange={(on) => onChange(on === true ? WEEKDAYS.filter((w) => w === d || value.includes(w)) : value.filter((w) => w !== d))} />
            {t(`automation.panel.wait.day.${d}` as MessageKey)}
          </label>
        ))}
      </div>
    </fieldset>
  );
}

function RecurringFields({ value, onChange, readOnly }: { value: Recurring; onChange: (value: Recurring, soon?: boolean) => void; readOnly: boolean }) {
  const { t } = useApp();
  const every = (EVERY as readonly string[]).includes(value.every) ? (value.every as (typeof EVERY)[number]) : 'day';
  const write = (change: Partial<Recurring>, soon = false) => {
    const next = { ...value, ...change };
    onChange(
      Object.fromEntries(Object.entries({ ...next, days: next.every === 'week' ? next.days : undefined, dayOfMonth: next.every === 'month' ? next.dayOfMonth : undefined }).filter(([, v]) => v !== undefined)) as unknown as Recurring,
      soon,
    );
  };
  return (
    <>
      <Choice label={t('automation.panel.wait.every')} value={every} options={EVERY} disabled={readOnly} words={(e) => t(`automation.panel.wait.every.${e}` as MessageKey)} onChange={(e) => write({ every: e, ...(e === 'week' ? { days: value.days ?? ['mon'] } : {}), ...(e === 'month' ? { dayOfMonth: value.dayOfMonth ?? 1 } : {}) })} />
      {every === 'week' ? <DaysPick label={t('automation.panel.wait.onDays')} value={value.days ?? []} readOnly={readOnly} onChange={(days) => write({ days: days.length ? days : undefined })} /> : null}
      {every === 'month' ? <NumberField label={t('automation.panel.wait.dayOfMonth')} min={1} value={value.dayOfMonth} readOnly={readOnly} onChange={(n) => write({ dayOfMonth: n === undefined ? undefined : Math.min(31, Math.max(1, n)) }, true)} /> : null}
      <div className="grid grid-cols-2 gap-2">
        <TimeField label={t('automation.panel.wait.opens')} value={value.time} readOnly={readOnly} onChange={(time) => (time ? write({ time }) : undefined)} />
        <TimeField label={t('automation.panel.wait.closes')} value={value.closes ?? ''} readOnly={readOnly} onChange={(closes) => write({ closes })} />
      </div>
    </>
  );
}

function LinkPick({ step, set, readOnly }: Pick<FormProps, 'step' | 'set' | 'readOnly'>) {
  const { t } = useApp();
  const links = useToolQuery('links.list', { kind: 'trigger', limit: 200 }).data?.links ?? [];
  const event = obj(step['event']);
  const linkId = str(event['linkId']);
  const label = t('automation.panel.wait.link');
  return (
    <Field label={label}>
      {(id) => (
        <Select value={linkId || ANY} disabled={readOnly} onValueChange={(v) => set({ event: { ...event, linkId: v === ANY ? undefined : v } }, false)}>
          <SelectTrigger id={id} aria-label={label}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ANY}>{t('automation.panel.wait.anyLink')}</SelectItem>
            {linkId && !links.some((l) => l.id === linkId) ? <SelectItem value={linkId}>{t('automation.trigger.gone')}</SelectItem> : null}
            {links.map((l) => (
              <SelectItem key={l.id} value={l.id}>
                {l.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )}
    </Field>
  );
}

function ConditionsFields({ step, definition, set, readOnly }: Pick<FormProps, 'step' | 'definition' | 'set' | 'readOnly'>) {
  const { t } = useApp();
  const fields = useConditionFields(definition, step.id);
  const conditions = obj(step['conditions']);
  const shape = segmentsOf(conditions['filter']);
  const within = conditions['within'] === undefined ? null : obj(conditions['within']);
  const unit = (UNITS as readonly string[]).includes(str(within?.['unit'])) ? (str(within?.['unit']) as Unit) : 'days';
  const amount = num(within?.['amount']) ?? 1;
  const write = (change: Record<string, unknown>, soon = false) => set({ conditions: Object.fromEntries(Object.entries({ ...conditions, ...change }).filter(([, v]) => v !== undefined)) }, soon);
  return (
    <>
      {shape === null ? (
        <p className="text-caption text-text-muted">{t('automation.panel.complexCondition')}</p>
      ) : (
        <SegmentsEditor value={shape.segments.length ? shape : { join: 'any', segments: [{ join: 'all', conditions: [{ field: 'tags', op: 'contains', value: '' }] }] }} fields={fields} readOnly={readOnly} onChange={(next) => write({ filter: filterOf(next) ?? undefined }, true)} />
      )}
      <SwitchRow label={t('automation.panel.wait.stopAfter')} checked={within !== null} disabled={readOnly} onChange={(on) => write({ within: on ? { amount: 1, unit: 'days' } : undefined })} />
      {within !== null ? (
        <div className="grid grid-cols-2 gap-2">
          <Field label={t('automation.panel.wait.within', { unit: t(`automation.unit.${unit}` as MessageKey) })}>
            {(id) => <Input id={id} type="number" min={1} value={amount} readOnly={readOnly} onChange={(e) => write({ within: { amount: Math.max(1, Math.trunc(Number(e.target.value)) || 1), unit } }, true)} />}
          </Field>
          <Choice label={t('automation.panel.unit')} value={unit} options={UNITS} disabled={readOnly} words={(u) => t(`automation.unit.${u}` as MessageKey)} onChange={(u) => write({ within: { amount, unit: u } })} />
        </div>
      ) : null}
    </>
  );
}

function AdvanceWindow({ step, set, readOnly }: Pick<FormProps, 'step' | 'set' | 'readOnly'>) {
  const { t } = useApp();
  const held = step['advanceWindow'] === undefined ? null : obj(step['advanceWindow']);
  const write = (change: Record<string, unknown>) => set({ advanceWindow: Object.fromEntries(Object.entries({ ...(held ?? {}), ...change }).filter(([, v]) => v !== undefined)) }, false);
  return (
    <div className="flex flex-col gap-3 border-t border-border pt-3" data-testid="advance-window">
      <SwitchRow label={t('automation.panel.wait.advance')} checked={held !== null} disabled={readOnly} onChange={(on) => set({ advanceWindow: on ? { days: ['mon', 'tue', 'wed', 'thu', 'fri'], opens: '09:00', closes: '17:00' } : undefined }, false)} />
      {held !== null ? (
        <>
          <DaysPick label={t('automation.panel.wait.onDays')} value={Array.isArray(held['days']) ? (held['days'] as unknown[]).map(str) : []} readOnly={readOnly} onChange={(days) => write({ days: days.length ? days : undefined })} />
          <div className="grid grid-cols-2 gap-2">
            <TimeField label={t('automation.panel.wait.opens')} value={str(held['opens'])} readOnly={readOnly} onChange={(opens) => (opens ? write({ opens }) : undefined)} />
            <TimeField label={t('automation.panel.wait.closes')} value={str(held['closes'])} readOnly={readOnly} onChange={(closes) => (closes ? write({ closes }) : undefined)} />
          </div>
        </>
      ) : null}
    </div>
  );
}

function TimeField({ label, value, onChange, readOnly }: { label: string; value: string; onChange: (time: string | undefined) => void; readOnly: boolean }) {
  return <Field label={label}>{(id) => <Input id={id} type="time" value={value} readOnly={readOnly} onChange={(e) => onChange(/^\d{2}:\d{2}/.test(e.target.value) ? e.target.value.slice(0, 5) : undefined)} />}</Field>;
}

function PeriodFields({ step, set, readOnly }: Pick<FormProps, 'step' | 'set' | 'readOnly'>) {
  const { t } = useApp();
  const wait = obj(step['for']) as { amount?: number; unit?: string };
  const units: readonly string[] = wait.unit === 'seconds' ? ['seconds', ...UNITS] : UNITS;
  const unit = units.includes(wait.unit ?? '') ? (wait.unit as string) : 'days';
  return (
    <div className="flex flex-col gap-3">
      <Field label={t('automation.panel.waitAmount', { unit: t(`automation.unit.${unit}` as MessageKey) })}>
        {(id) => <Input id={id} type="number" min={0} value={wait.amount ?? 0} readOnly={readOnly} onChange={(e) => set({ for: { amount: Math.trunc(Number(e.target.value)), unit } })} />}
      </Field>
      <Choice label={t('automation.panel.unit')} value={unit} options={units} disabled={readOnly} words={(u) => t(`automation.unit.${u}` as MessageKey)} onChange={(u) => set({ for: { amount: wait.amount ?? 1, unit: u } }, false)} />
    </div>
  );
}

function SideSelect({ label, after, onChange, readOnly }: { label: string; after: boolean; onChange: (after: boolean) => void; readOnly: boolean }) {
  const { t } = useApp();
  return (
    <Select value={after ? 'after' : 'before'} onValueChange={(v) => onChange(v === 'after')} disabled={readOnly}>
      <SelectTrigger aria-label={label}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value="before">{t('automation.panel.wait.before')}</SelectItem>
        <SelectItem value="after">{t('automation.panel.wait.after')}</SelectItem>
      </SelectContent>
    </Select>
  );
}

function FieldDateFields({ until, setUntil, readOnly }: { until: Until; setUntil: (change: { [K in keyof Until]?: Until[K] | undefined }, soon?: boolean) => void; readOnly: boolean }) {
  const { t } = useApp();
  const custom = useToolQuery('custom-fields.list', { kind: 'contact' }).data?.fields ?? [];
  const fields = [{ id: 'dateOfBirth', name: t('automation.panel.wait.birthday') }, ...custom.filter((f) => f.type === 'date').map((f) => ({ id: f.key, name: f.name }))];
  const field = until.field ?? { name: '', offsetDays: 0 };
  const days = Math.abs(field.offsetDays);
  return (
    <>
      <Field label={t('automation.panel.wait.field')}>
        {(id) => (
          <Select value={field.name} onValueChange={(name) => setUntil({ field: { ...field, name } })} disabled={readOnly}>
            <SelectTrigger id={id} aria-label={t('automation.panel.wait.field')}>
              <SelectValue placeholder={t('automation.panel.choose')} />
            </SelectTrigger>
            <SelectContent>
              {fields.some((f) => f.id === field.name) || field.name === '' ? null : <SelectItem value={field.name}>{field.name}</SelectItem>}
              {fields.map((f) => (
                <SelectItem key={f.id} value={f.id}>
                  {f.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        )}
      </Field>
      <div className="grid grid-cols-2 gap-2">
        <Field label={t('automation.panel.wait.offsetDays')}>
          {(id) => <Input id={id} type="number" min={0} value={days} readOnly={readOnly} onChange={(e) => setUntil({ field: { ...field, offsetDays: Math.trunc(Math.abs(Number(e.target.value))) * (field.offsetDays < 0 ? -1 : 1) } }, true)} />}
        </Field>
        <Field label={t('automation.panel.wait.side')}>
          {() => <SideSelect label={t('automation.panel.wait.side')} after={field.offsetDays >= 0} readOnly={readOnly} onChange={(after) => setUntil({ field: { ...field, offsetDays: days * (after ? 1 : -1) } })} />}
        </Field>
      </div>
      <TimeField label={t('automation.panel.wait.atTime')} value={until.time ?? '09:00'} readOnly={readOnly} onChange={(time) => setUntil({ time })} />
    </>
  );
}

function AppointmentOffset({ minutes, onChange, readOnly }: { minutes: number; onChange: (minutes: number) => void; readOnly: boolean }) {
  const { t } = useApp();
  const [shown, setShown] = useState(() => splitMinutes(minutes));
  const write = (next: typeof shown) => {
    setShown(next);
    onChange(Math.trunc(next.amount) * MINUTES[next.unit] * (next.after ? 1 : -1));
  };
  return (
    <div className="grid grid-cols-3 gap-2">
      <Field label={t('automation.panel.wait.amount')}>
        {(id) => <Input id={id} type="number" min={0} value={shown.amount} readOnly={readOnly} onChange={(e) => write({ ...shown, amount: Math.abs(Number(e.target.value)) || 0 })} />}
      </Field>
      <Choice label={t('automation.panel.unit')} value={shown.unit} options={UNITS} disabled={readOnly} words={(u) => t(`automation.unit.${u}` as MessageKey)} onChange={(unit) => write({ ...shown, unit })} />
      <Field label={t('automation.panel.wait.side')}>{() => <SideSelect label={t('automation.panel.wait.side')} after={shown.after} readOnly={readOnly} onChange={(after) => write({ ...shown, after })} />}</Field>
    </div>
  );
}

function EventFields({ step, set, readOnly }: Pick<FormProps, 'step' | 'set' | 'readOnly'>) {
  const { t } = useApp();
  const event = obj(step['event']);
  const within = obj(event['within']);
  const unit = (UNITS as readonly string[]).includes(str(within['unit'])) ? (str(within['unit']) as Unit) : 'days';
  const amount = num(within['amount']) ?? 1;
  const write = (next: { amount?: number; unit?: Unit }) => set({ event: { ...event, within: { amount: Math.max(1, Math.trunc(next.amount ?? amount)), unit: next.unit ?? unit } } }, next.amount !== undefined);
  return (
    <>
      <div className="grid grid-cols-2 gap-2">
        <Field label={t('automation.panel.wait.within', { unit: t(`automation.unit.${unit}` as MessageKey) })}>
          {(id) => <Input id={id} type="number" min={1} value={amount} readOnly={readOnly} onChange={(e) => write({ amount: Number(e.target.value) || 1 })} />}
        </Field>
        <Choice label={t('automation.panel.unit')} value={unit} options={UNITS} disabled={readOnly} words={(u) => t(`automation.unit.${u}` as MessageKey)} onChange={(u) => write({ unit: u })} />
      </div>
    </>
  );
}
