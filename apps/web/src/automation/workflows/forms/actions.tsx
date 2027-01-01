// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { CalendarPicker } from '../../../shared/calendar-picker.tsx';
import { PipelinePicker, StagePicker } from '../../../shared/pipeline-picker.tsx';
import { useToolQuery } from '../../../api/api-context.tsx';
import { WhenField } from '../merge-values.tsx';
import { useNewCalendar, useNewPipeline } from './create-in-place.tsx';
import { Choice, Field, ids, Named, NumberField, obj, str, TextField, type FormProps } from './fields.tsx';

const DND_CHOICES = ['all', 'sms', 'email', 'calls', 'whatsapp', 'social'] as const;
type DndChoice = (typeof DND_CHOICES)[number];
const DND_STATES = ['on', 'off'] as const;

export function DndForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const write = (change: Record<string, unknown>) => set({ input: { ...input, ...change } }, false);
  const channels = input['channels'];
  const one = Array.isArray(channels) && ids(channels).length === 1 ? (ids(channels)[0] ?? '') : '';
  const picked = channels === 'all' ? 'all' : one;
  const channel: DndChoice | '' = (DND_CHOICES as readonly string[]).includes(picked) ? (picked as DndChoice) : '';
  return (
    <>
      <Choice
        label={t('automation.panel.dnd.state')}
        value={input['on'] === false ? 'off' : 'on'}
        options={DND_STATES}
        disabled={readOnly}
        words={(v) => t(`automation.panel.dnd.${v}` as MessageKey)}
        onChange={(v) => write({ on: v === 'on' })}
      />
      <Choice
        label={t('automation.panel.dnd.channels')}
        value={channel}
        options={DND_CHOICES}
        disabled={readOnly}
        words={(v) => (v === 'all' ? t('automation.panel.dnd.all') : t(`crm.dnd.channel.${v}` as MessageKey))}
        onChange={(v) => write({ channels: v === 'all' ? 'all' : [v] })}
      />
    </>
  );
}

export function VerifyEmailForm() {
  const { t } = useApp();
  return <p className="text-caption text-text-muted">{t('automation.panel.verifyEmail.hint')}</p>;
}

const TRIGGER_CALENDAR = '{{trigger.calendarId}}';

export function BookingLinkForm({ step, definition, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const calendarId = str(input['calendarId']);
  const fromTrigger = calendarId === TRIGGER_CALENDAR || definition.triggers.some((tr) => tr.kind.startsWith('appointment.'));
  const newCalendar = useNewCalendar((calendarId) => set({ input: { ...input, calendarId } }, false));
  return (
    <>
      {readOnly ? null : newCalendar.dialog}
      <Field label={t('automation.panel.calendar')}>
        {(id) => (
          <CalendarPicker
            id={id}
            label={t('automation.panel.calendar')}
            value={calendarId === TRIGGER_CALENDAR ? null : fromTrigger ? calendarId : calendarId || null}
            disabled={readOnly}
            {...(fromTrigger ? { emptyOption: t('automation.panel.sameCalendar') } : {})}
            onChange={(chosen) => set({ input: { ...input, calendarId: chosen ?? (fromTrigger ? TRIGGER_CALENDAR : '') } }, false)}
            {...(readOnly ? {} : { footer: newCalendar.footer })}
          />
        )}
      </Field>
    </>
  );
}

export function AppointmentNoteForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  return (
    <TextField
      label={t('automation.panel.noteBody')}
      value={str(input['body'])}
      multiline
      hint={t('automation.panel.appointmentNote.hint')}
      readOnly={readOnly}
      onChange={(body, soon) => set({ input: { ...input, body } }, soon)}
    />
  );
}

const STATUSES = ['any', 'open', 'won', 'lost', 'abandoned'] as const;
type Status = (typeof STATUSES)[number];

export function FindOpportunityForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const pipelineId = str(step['pipelineId']) || null;
  const newPipeline = useNewPipeline((made) => set({ pipelineId: made, stageId: undefined }, false));
  const status: Status = (STATUSES as readonly string[]).includes(str(step['status'])) ? (str(step['status']) as Status) : 'any';
  return (
    <>
      {readOnly ? null : newPipeline.dialog}
      <Field label={t('automation.panel.pipeline')}>
        {(id) => (
          <PipelinePicker
            id={id}
            label={t('automation.panel.pipeline')}
            value={pipelineId}
            clearable
            disabled={readOnly}
            placeholder={t('automation.panel.findOpportunity.anyPipeline')}
            onChange={(next) => set({ pipelineId: next ?? undefined, stageId: undefined }, false)}
            {...(readOnly ? {} : { footer: newPipeline.footer })}
          />
        )}
      </Field>
      {pipelineId ? (
        <Field label={t('automation.panel.stage')}>
          {(id) => (
            <StagePicker
              id={id}
              label={t('automation.panel.stage')}
              pipelineId={pipelineId}
              value={str(step['stageId']) || null}
              none={t('automation.panel.findOpportunity.anyStage')}
              disabled={readOnly}
              onChange={(next) => set({ stageId: next ?? undefined }, false)}
            />
          )}
        </Field>
      ) : null}
      <Choice
        label={t('automation.panel.opportunityStatus')}
        value={status}
        options={STATUSES}
        disabled={readOnly}
        words={(v) => (v === 'any' ? t('automation.panel.findOpportunity.anyStatus') : t(`records.opportunity.status.${v}` as MessageKey))}
        onChange={(v) => set({ status: v }, false)}
      />
    </>
  );
}

const CONVERSATION_ACTIONS = ['mark-read', 'mark-unread', 'close', 'reopen', 'star', 'unstar'] as const;
type ConversationAction = (typeof CONVERSATION_ACTIONS)[number];

export function ConversationForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const action: ConversationAction = (CONVERSATION_ACTIONS as readonly string[]).includes(str(step['action'])) ? (str(step['action']) as ConversationAction) : 'mark-read';
  return (
    <Choice
      label={t('automation.panel.conversation.action')}
      value={action}
      options={CONVERSATION_ACTIONS}
      disabled={readOnly}
      words={(v) => t(`automation.conversation.${v}` as MessageKey)}
      onChange={(v) => set({ action: v }, false)}
    />
  );
}

const DIRECTIONS = ['outbound', 'inbound'] as const;

export function LogCallForm({ step, definition, set, readOnly }: FormProps) {
  const { t } = useApp();
  const direction = step['direction'] === 'inbound' ? 'inbound' : 'outbound';
  const duration = step['durationSeconds'];
  const outcomes = useToolQuery('call-outcomes.list', {}).data?.outcomes;
  const outcome = str(step['outcome']);
  const text = (key: string) => (value: string, soon: boolean) => set({ [key]: value === '' ? undefined : value }, soon);
  const seconds = typeof duration === 'number' ? duration : null;
  const length = (minutes: number, secs: number) => set({ durationSeconds: Math.max(0, minutes * 60 + secs) }, true);
  return (
    <>
      <Choice
        label={t('automation.panel.logCall.direction')}
        value={direction}
        options={DIRECTIONS}
        disabled={readOnly}
        words={(v) => t(`automation.logCall.${v}` as MessageKey)}
        onChange={(v) => set({ direction: v }, false)}
      />
      <TextField label={t('automation.panel.logCall.number')} value={str(step['number'])} placeholder={t('automation.panel.logCall.numberHint')} readOnly={readOnly} onChange={text('number')} />
      <WhenField label={t('automation.panel.logCall.at')} value={str(step['at'])} now={t('automation.when.now')} hint={t('automation.panel.logCall.atHint')} definition={definition} stepId={step.id} readOnly={readOnly} onChange={(at, soon) => set({ at: at === '' ? undefined : at }, soon)} />
      {seconds === null && duration !== undefined ? (
        <TextField
          label={t('automation.panel.logCall.duration')}
          value={str(duration)}
          readOnly={readOnly}
          onChange={(value, soon) => {
            const trimmed = value.trim();
            set({ durationSeconds: trimmed === '' ? 0 : /^\d+$/.test(trimmed) ? Number(trimmed) : value }, soon);
          }}
        />
      ) : (
        <div className="grid grid-cols-2 gap-2">
          <NumberField label={t('automation.panel.logCall.minutes')} value={Math.floor((seconds ?? 0) / 60)} min={0} readOnly={readOnly} onChange={(m) => length(m ?? 0, (seconds ?? 0) % 60)} />
          <NumberField label={t('automation.panel.logCall.seconds')} value={(seconds ?? 0) % 60} min={0} readOnly={readOnly} onChange={(s) => length(Math.floor((seconds ?? 0) / 60), s ?? 0)} />
        </div>
      )}
      <Named
        label={t('automation.panel.logCall.outcome')}
        value={outcome}
        items={outcomes?.map((o) => ({ id: o.name, name: o.name }))}
        none={t('automation.panel.logCall.noOutcome')}
        readOnly={readOnly}
        onChange={(name) => set({ outcome: name }, false)}
        {...(outcomes?.length === 0 ? { hint: t('automation.panel.logCall.outcomeHint') } : {})}
      />
      <TextField label={t('automation.panel.logCall.note')} value={str(step['note'])} multiline readOnly={readOnly} onChange={text('note')} />
    </>
  );
}
