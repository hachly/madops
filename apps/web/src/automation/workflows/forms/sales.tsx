// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { CalendarPicker } from '../../../shared/calendar-picker.tsx';
import { useToolQuery } from '../../../api/api-context.tsx';
import { useApp } from '../../../app-context.tsx';
import { MoneyInput } from '../../../shared/money-input.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { PersonPicker } from '../../../shared/people.tsx';
import { useFirstWhen, WhenField } from '../merge-values.tsx';
import { useNewCalendar } from './create-in-place.tsx';
import { Choice, Field, OpportunityPipelineFields, str, SwitchRow, TextField, useBusinessCurrency, type FormProps } from './fields.tsx';

const STATUSES = ['keep', 'open', 'won', 'lost', 'abandoned'] as const;

export function OpportunityForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const pipelineId = str(step['pipelineId']);
  const status = (STATUSES as readonly string[]).includes(str(step['status'])) ? (str(step['status']) as (typeof STATUSES)[number]) : 'keep';
  const saved = (step['value'] as { amountMicros?: number } | undefined)?.amountMicros;
  const currency = useBusinessCurrency();
  if (step['action'] === 'remove') {
    return (
      <>
        <OpportunityPipelineFields pipelineId={pipelineId} readOnly={readOnly} onPipeline={(id) => set({ pipelineId: id }, false)} />
        <p className="text-caption text-text-muted">{t('automation.panel.removeOpportunity.hint')}</p>
      </>
    );
  }
  return (
    <>
      <OpportunityPipelineFields
        pipelineId={pipelineId}
        stageId={str(step['stageId'])}
        onPipeline={(id) => set({ pipelineId: id, stageId: undefined }, false)}
        onStage={(id) => set({ stageId: id ?? undefined }, false)}
        readOnly={readOnly}
      />
      <TextField
        label={t('automation.panel.opportunityName')}
        value={str(step['opportunityName'])}
        placeholder={t('automation.panel.opportunityName.hint')}
        readOnly={readOnly}
        onChange={(name, soon) => set({ opportunityName: name === '' ? undefined : name }, soon)}
      />
      <TextField label={t('automation.panel.opportunitySource')} value={str(step['source'])} readOnly={readOnly} onChange={(source, soon) => set({ source: source === '' ? undefined : source }, soon)} />
      <Field label={t('automation.panel.dealValue')}>
        {(id) => <MoneyInput id={id} value={saved ?? null} {...(currency ? { currency } : {})} disabled={readOnly} onChange={(micros) => set({ value: micros === null ? undefined : { amountMicros: micros } }, true)} />}
      </Field>
      <Field label={t('automation.panel.dealOwner')}>
        {(id) => <PersonPicker id={id} label={t('automation.panel.dealOwner')} value={str(step['ownerId']) || null} clearable disabled={readOnly} onChange={(userId) => set({ ownerId: userId ?? undefined }, false)} />}
      </Field>
      <Choice label={t('automation.panel.opportunityStatus')} value={status} options={STATUSES} disabled={readOnly} words={(v) => (v === 'keep' ? t('automation.panel.statusKeep') : t(`records.opportunity.status.${v}`))} onChange={(v) => set({ status: v === 'keep' ? undefined : v }, false)} />
      <SwitchRow label={t('automation.panel.allowSeveral')} checked={step['allowSeveral'] === true} disabled={readOnly} onChange={(on) => set({ allowSeveral: on }, false)} />
    </>
  );
}

const BOOK_WHEN = ['next-open', 'given'] as const;
const WHICH_APPOINTMENT = ['trigger', 'next'] as const;

export function AppointmentForm({ step, definition, set, readOnly }: FormProps) {
  const { t } = useApp();
  const firstWhen = useFirstWhen(definition, step.id);
  const newCalendar = useNewCalendar((calendarId) => set({ calendarId }, false));
  const statuses = useToolQuery('calendars.statuses.list', {});
  const booking = step.kind === 'book-appointment';
  const names = (statuses.data?.statuses ?? []).map((s) => s.name).filter((n) => n !== 'held' && !(booking && n === 'cancelled'));
  const statusWords = (name: string) => t(`money.report.value.status.${name}` as MessageKey) || name;
  const calendarPick = (any: boolean) => (
    <Field label={t('automation.panel.calendar')}>
      {(id) => (
        <CalendarPicker
          id={id}
          label={t('automation.panel.calendar')}
          value={str(step['calendarId']) || null}
          onChange={(calendarId) => set({ calendarId: calendarId ?? undefined }, false)}
          disabled={readOnly}
          placeholder={t('automation.panel.choose')}
          {...(readOnly ? {} : { footer: newCalendar.footer })}
          {...(any ? { emptyOption: t('automation.panel.anyCalendar') } : {})}
        />
      )}
    </Field>
  );
  const statusPick = (value: string, none?: string) => (
    <Field label={t('automation.panel.appointmentStatus')}>
      {(id) => (
        <Select value={value || (none ? 'booked' : '')} onValueChange={(v) => set({ status: none && v === 'booked' ? undefined : v }, false)} disabled={readOnly}>
          <SelectTrigger id={id} aria-label={t('automation.panel.appointmentStatus')}>
            <SelectValue placeholder={t('automation.panel.choose')} />
          </SelectTrigger>
          <SelectContent>
            {names.map((n) => (
              <SelectItem key={n} value={n}>
                {statusWords(n)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )}
    </Field>
  );
  if (booking) {
    const when = str(step['when']) === 'given' ? 'given' : 'next-open';
    return (
      <>
        {readOnly ? null : newCalendar.dialog}
        {calendarPick(false)}
        <Choice label={t('automation.panel.bookWhen')} value={when} options={BOOK_WHEN} disabled={readOnly} words={(v) => t(`automation.bookWhen.${v}` as MessageKey)} onChange={(v) => set({ when: v, start: v === 'given' ? str(step['start']) || firstWhen() : undefined }, false)} />
        {when === 'given' ? <WhenField label={t('automation.panel.bookStart')} value={str(step['start'])} hint={t('automation.panel.bookStartHint')} definition={definition} stepId={step.id} readOnly={readOnly} onChange={(start, soon) => set({ start: start ?? '' }, soon)} /> : null}
        {statusPick(str(step['status']), 'booked')}
      </>
    );
  }
  const startsFromOne = definition.triggers.some((tr) => tr.kind.startsWith('appointment.') || ['inbound-webhook', 'app.event'].includes(tr.kind));
  const which = str(step['appointment']) === 'next' || !startsFromOne ? 'next' : 'trigger';
  return (
    <>
      {startsFromOne ? (
        <Choice label={t('automation.panel.whichAppointment')} value={which} options={WHICH_APPOINTMENT} disabled={readOnly} words={(v) => t(`automation.whichAppointment.${v}` as MessageKey)} onChange={(v) => set({ appointment: v, calendarId: undefined }, false)} />
      ) : (
        <p className="text-caption text-text-muted">{t('automation.panel.nextAppointment')}</p>
      )}
      {which === 'next' ? calendarPick(true) : null}
      {which === 'next' && !readOnly ? newCalendar.dialog : null}
      {statusPick(str(step['status']))}
    </>
  );
}
