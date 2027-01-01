// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { isTimeZone } from '@mados/shared/local-time';
import { onlyMergeField } from '@mados/shared';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Input } from '@mados/ui';
import { useMemo, type ReactNode } from 'react';
import { DateTimeInput } from '../../shared/date-input.tsx';
import { useBusinessZone } from '../../shared/business-zone.ts';
import { toZonedInput } from '../../i18n/format.ts';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey, Translate } from '../../i18n/translator.ts';
import { plainKey } from '../../records/field-label.ts';
import { MergeFieldsExtra, type MergeFieldGroup } from '../../shared/merge-fields.tsx';
import { earlierSteps, stepOutputs } from './forms/conditions.tsx';
import { Choice, Field } from './forms/fields.tsx';
import { nameOf } from './steps.ts';
import { factName, factsOf, toolInputs, useTriggerKinds } from './trigger-kinds.ts';
import type { Definition } from './types.ts';

export interface WorkflowValue {
  name: string;
  label: string;
  date: boolean;
}

const PLAIN_FACTS = new Set(['text', 'number', 'money', 'date', 'boolean']);
const USES_IDS = new Set(['tool', 'webhook', 'code', 'app-action']);
const FORM_OPTIONS = ['formId', 'surveyId', 'quizId'] as const;

const DATE_ONLY: ReadonlySet<string> = new Set(['record.date date', 'invoice.changed dueOn', 'order.placed deliveryDay', 'document.expired expiresOn']);

export const factWords = (name: string, t: Translate): string => t(`automation.fact.${factName(name)}` as MessageKey) || plainKey(factName(name));

export function useWorkflowValues(definition: Definition, stepId: string | null): { id: string; label: string; values: WorkflowValue[] }[] {
  const { t } = useApp();
  const kinds = useTriggerKinds(definition.triggers.map((tr) => tr.kind));
  const formOf = (options: Readonly<Record<string, unknown>>) => FORM_OPTIONS.map((name) => options[name]).find((id): id is string => typeof id === 'string' && id !== '');
  const asked = definition.triggers.find((tr) => formOf(tr.options) !== undefined);
  const formId = asked ? formOf(asked.options) : undefined;
  const form = useToolQuery('sites.forms.get', formId ? { id: formId } : null).data;
  const withIds = USES_IDS.has(definition.steps.find((step) => step.id === stepId)?.kind ?? '');
  return useMemo(() => {
    const groups = definition.triggers.map((trigger) => {
      const facts = factsOf(kinds, trigger).filter((fact) => (PLAIN_FACTS.has(fact.type) && !fact.note) || (withIds && fact.type === 'id')).map((fact) => ({ name: `trigger.${fact.name}`, label: factWords(fact.name, t), date: fact.type === 'date' && !DATE_ONLY.has(`${trigger.kind} ${fact.name}`) }));
      const keep = trigger.kind === 'inbound-webhook' && Array.isArray(trigger.options['keep']) ? trigger.options['keep'].filter((p): p is string => typeof p === 'string' && p !== '') : [];
      const answers = trigger === asked ? (form?.fields ?? []).filter((field) => !field.mapTo?.startsWith('contact.')).map((field) => ({ name: `trigger.answers.${field.key}`, label: field.label, date: false })) : [];
      return {
        id: trigger.id,
        label: t('automation.mergeFields.fromTrigger', { name: nameOf(definition, trigger.id, t) ?? '' }),
        values: [...toolInputs(trigger).filter((input) => input.name).map((input) => ({ name: `trigger.inputs.${input.name}`, label: input.name, date: input.type === 'date' })), ...answers, ...facts, ...keep.map((path) => ({ name: `trigger.${path}`, label: path, date: false }))],
      };
    });
    const earlier = stepId === null ? [] : earlierSteps(definition, stepId);
    const steps = earlier.flatMap((step) =>
      stepOutputs(step).map((kept) => ({ name: `steps.${step.id}.${kept.name}`, label: `${nameOf(definition, step.id, t) ?? ''}: ${t(kept.label)}`, date: kept.date === true })),
    );
    return [...groups, { id: 'steps', label: t('automation.mergeFields.fromSteps'), values: steps }].filter((group) => group.values.length > 0);
  }, [definition, stepId, kinds, t, asked, form, withIds]);
}

const LOCAL = /^(\d{4}-\d{2}-\d{2})[T ](\d{2}:\d{2})(?::\d{2})?$/;

type WhenMode = 'now' | 'pick' | 'workflow' | 'typed';

const nextHour = (zone: string): string => `${toZonedInput(new Date(Date.now() + 3_600_000).toISOString(), zone).slice(0, 13).replace('T', ' ')}:00`;

export function useWorkflowZone(definition: Definition | undefined): { zone: string; loading: boolean } {
  const own = definition?.settings.timeZone;
  const named = typeof own === 'string' && isTimeZone(own) ? own : null;
  const place = useToolQuery('settings.get', named ? null : { key: 'general.time-zone' });
  const { zone } = useBusinessZone();
  const set = place.data?.value;
  return { zone: named ?? (typeof set === 'string' && isTimeZone(set) ? set : zone), loading: named === null && place.loading };
}

export function useFirstWhen(definition: Definition, stepId: string): () => string {
  const values = useWorkflowValues(definition, stepId);
  const start = values.some((g) => g.values.some((v) => v.name === 'trigger.start'));
  const { zone } = useWorkflowZone(definition);
  return () => (start ? '{{trigger.start}}' : nextHour(zone));
}

export function WhenField({ label, value, onChange, readOnly, definition, stepId, now, hint }: { label: string; value: string; onChange: (value: string | undefined, soon: boolean) => void; readOnly: boolean; definition: Definition; stepId: string; now?: string; hint?: string }) {
  const { t } = useApp();
  const { zone } = useWorkflowZone(definition);
  const dates = useWorkflowValues(definition, stepId).flatMap((g) => g.values.filter((v) => v.date));
  const only = onlyMergeField(value);
  const one = only !== null && only.fallback === undefined ? only.field : undefined;
  const local = LOCAL.exec(value);
  const mode: WhenMode = value === '' && now !== undefined ? 'now' : one !== undefined ? 'workflow' : value === '' || local ? 'pick' : 'typed';
  const modes: WhenMode[] = [...(now !== undefined ? ['now' as const] : []), 'pick', ...(dates.length > 0 || mode === 'workflow' ? ['workflow' as const] : []), ...(mode === 'typed' ? ['typed' as const] : [])];
  const words = (m: WhenMode) => (m === 'now' ? (now ?? '') : t(`automation.when.${m}` as MessageKey));
  const choose = (m: WhenMode) => onChange(m === 'now' ? undefined : m === 'workflow' ? `{{${dates[0]?.name ?? 'trigger.start'}}}` : nextHour(zone), false);
  const items = one !== undefined && !dates.some((d) => d.name === one) ? [...dates, { name: one, label: factWords(one.split('.').at(-1) ?? one, t), date: true }] : dates;
  return (
    <>
      <Choice label={label} value={mode} options={modes} disabled={readOnly} words={words} onChange={choose} />
      {mode === 'pick' ? (
        <Field label={t('automation.when.at')} {...(hint ? { hint } : {})}>
          {(id) => <DateTimeInput id={id} zone="UTC" note={false} value={local ? `${local[1]}T${local[2]}:00.000Z` : null} readOnly={readOnly} onChange={(at) => onChange(at?.slice(0, 16).replace('T', ' ') ?? '', false)} data-testid="when-picked" />}
        </Field>
      ) : null}
      {mode === 'workflow' ? (
        <Field label={t('automation.when.value')}>
          {(id) => (
            <Select value={one ?? ''} disabled={readOnly} onValueChange={(name) => onChange(`{{${name}}}`, false)}>
              <SelectTrigger id={id} aria-label={t('automation.when.value')} data-testid="when-value">
                <SelectValue placeholder={t('automation.panel.choose')} />
              </SelectTrigger>
              <SelectContent>
                {items.map((d) => (
                  <SelectItem key={d.name} value={d.name}>
                    {d.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          )}
        </Field>
      ) : null}
      {mode === 'typed' ? (
        <Field label={t('automation.when.typed')}>{(id) => <Input id={id} value={value} readOnly={readOnly} onChange={(e) => onChange(e.target.value, true)} />}</Field>
      ) : null}
    </>
  );
}

export function WorkflowMergeFields({ definition, stepId, children }: { definition: Definition; stepId: string | null; children: ReactNode }) {
  const groups = useWorkflowValues(definition, stepId);
  const extra = useMemo<MergeFieldGroup[]>(() => groups.map((g) => ({ id: g.id, label: g.label, fields: g.values.map((v) => ({ name: v.name, label: v.label })) })), [groups]);
  return <MergeFieldsExtra value={extra}>{children}</MergeFieldsExtra>;
}
