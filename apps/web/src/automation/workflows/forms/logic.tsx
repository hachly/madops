// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Combobox, Input, Textarea } from '@mados/ui';
import { TagPicker } from '../../../shared/tag-picker.tsx';
import { useToolQuery } from '../../../api/api-context.tsx';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { contactKind } from '../../../records/kinds.ts';
import { allFields } from '../../../records/values.tsx';
import { FactPicker } from '../../../shared/fact-picker.tsx';
import { MergeFieldPicker } from '../../../shared/merge-fields.tsx';
import { stepChoiceWords } from '../graph.ts';
import { Choice, Field, lines, str, TextField, type FormProps } from './fields.tsx';

const GOALS = ['tag', 'booking', 'purchase', 'click', 'reply'] as const;

export function GoalForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const condition = (step['condition'] as { tag?: string; event?: string } | undefined) ?? {};
  const goal = condition.event && (GOALS as readonly string[]).includes(condition.event) ? (condition.event as (typeof GOALS)[number]) : 'tag';
  return (
    <>
      <Choice label={t('automation.panel.goal.type')} value={goal} options={GOALS} disabled={readOnly} words={(g) => t(`automation.panel.goal.is.${g}` as MessageKey)} onChange={(g) => set({ condition: g === 'tag' ? { tag: condition.tag ?? '' } : { event: g }, productId: undefined, offerId: undefined }, false)} />
      {goal === 'tag' ? (
        <Field label={t('automation.panel.goalTag')}>
          {(id) => <TagPicker id={id} value={condition.tag || null} creatable disabled={readOnly} text={{ label: t('automation.panel.goalTag') }} onChange={(tag) => set({ condition: { tag: tag ?? '' } }, false)} />}
        </Field>
      ) : null}
      {goal === 'purchase' ? (
        <Field label={t('automation.panel.goalBought')}>
          {(id) => (
            <FactPicker
              id={id}
              of="bought"
              label={t('automation.panel.goalBought')}
              placeholder={t('automation.panel.goalAnything')}
              value={str(step['productId']) || str(step['offerId']) || null}
              disabled={readOnly}
              onChange={(item, kind) => set({ productId: kind === 'product' ? (item ?? undefined) : undefined, offerId: kind === 'offer' ? (item ?? undefined) : undefined }, false)}
            />
          )}
        </Field>
      ) : null}
      <Choice
        label={t('automation.panel.whenUnmet')}
        value={str(step['whenUnmet']) || 'continue'}
        options={['wait', 'continue', 'end']}
        disabled={readOnly}
        words={(w) => t(`automation.goal.${w}` as MessageKey)}
        onChange={(w) => set({ whenUnmet: w }, false)}
      />
    </>
  );
}

export function GotoForm({ step, definition, set, readOnly }: FormProps) {
  const { t } = useApp();
  const others = definition.steps.filter((s) => s.id !== step.id);
  return (
    <Choice
      label={t('automation.panel.gotoTarget')}
      value={str(step['target'])}
      options={others.map((s) => s.id)}
      disabled={readOnly}
      words={(id) => stepChoiceWords(definition, others, id, t)}
      onChange={(id) => set({ target: id }, false)}
    />
  );
}

export function RouterForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  return <TextField label={t('automation.panel.routerValue')} value={str(step['value'])} merge={false} readOnly={readOnly} onChange={(value, soon) => set({ value }, soon)} />;
}

const FORMATTER_OPS = ['text.upper', 'text.lower', 'text.trim', 'text.split', 'date.format', 'number.round', 'number.add', 'number.subtract', 'number.multiply', 'number.divide', 'list.join', 'list.count'] as const;
const FORMATTER_OPTION: Readonly<Partial<Record<(typeof FORMATTER_OPS)[number], string>>> = { 'text.split': 'separator', 'list.join': 'separator', 'number.round': 'places', 'date.format': 'format' };

const DATE_FORMATS = ['D MMMM YYYY', 'MMMM D, YYYY', 'DD MMM YYYY', 'DD/MM/YYYY', 'MM/DD/YYYY', 'YYYY-MM-DD'] as const;
const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];

function exampleOf(pattern: string): string {
  const parts: Record<string, string> = { YYYY: '2026', MMMM: MONTHS[11] ?? '', MMM: (MONTHS[11] ?? '').slice(0, 3), MM: '12', DD: '01', D: '1' };
  return pattern.replace(/YYYY|MMMM|MMM|MM|DD|D/g, (token) => parts[token] ?? token);
}

function DateFormatPick({ value, readOnly, onChange }: { value: string; readOnly: boolean; onChange: (format: string) => void }) {
  const { t } = useApp();
  const formats: string[] = [...DATE_FORMATS, ...(value && !(DATE_FORMATS as readonly string[]).includes(value) ? [value] : [])];
  return <Choice label={t('automation.formatter.option.format')} value={value || 'YYYY-MM-DD'} options={formats} disabled={readOnly} words={exampleOf} onChange={onChange} />;
}

export function FormatterForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const op = (FORMATTER_OPS as readonly string[]).includes(str(step['op'])) ? (str(step['op']) as (typeof FORMATTER_OPS)[number]) : 'text.upper';
  const option = FORMATTER_OPTION[op];
  const options = (step['options'] as Record<string, unknown> | undefined) ?? {};
  const custom = useToolQuery('custom-fields.list', { kind: 'contact' }).data?.fields;
  const fields = allFields(contactKind, custom ?? [])
    .filter((ref) => ref.source === 'custom' || ref.field.editable)
    .map((ref) => ({ id: ref.field.key, label: ref.source === 'standard' ? t(ref.field.label) : ref.field.name }));
  const writeTo = str(step['writeTo']);
  return (
    <>
      <Choice label={t('automation.panel.formatterOp')} value={op} options={FORMATTER_OPS} disabled={readOnly} words={(o) => t(`automation.formatter.${o}` as MessageKey)} onChange={(o) => set({ op: o, options: {} }, false)} />
      <Field label={t('automation.panel.formatterInputs')} hint={t('automation.panel.formatterInputsHint')}>
        {(id) => (
          <>
            <Textarea id={id} rows={2} value={lines(step['inputs'])} readOnly={readOnly} onChange={(e) => set({ inputs: e.target.value.split('\n') })} />
            {!readOnly ? <MergeFieldPicker onPick={(field) => set({ inputs: [...((step['inputs'] as string[] | undefined) ?? []).filter((v) => v !== ''), field] }, false)} /> : null}
          </>
        )}
      </Field>
      {option === 'format' ? (
        <DateFormatPick value={str(options['format'])} readOnly={readOnly} onChange={(format) => set({ options: { ...options, format } }, false)} />
      ) : option ? (
        <Field label={t(`automation.formatter.option.${option}` as MessageKey)}>
          {(id) => <Input id={id} value={str(options[option])} readOnly={readOnly} onChange={(e) => set({ options: { ...options, [option]: option === 'places' ? Number(e.target.value) || 0 : e.target.value } })} />}
        </Field>
      ) : null}
      <TextField
        label={t('automation.panel.formatterOutput')}
        value={str(step['output'])}
        merge={false}
        readOnly={readOnly}
        onChange={(output, soon) => set({ output }, soon)}
      />
      <Field label={t('automation.panel.formatterWriteTo')}>
        {(id) => (
          <Combobox
            id={id}
            options={fields}
            value={writeTo || null}
            {...(custom ? { valueLabel: t('automation.trigger.gone') } : {})}
            disabled={readOnly}
            onValueChange={(key) => set({ writeTo: key ?? undefined }, false)}
            text={{ label: t('automation.panel.formatterWriteTo'), placeholder: t('automation.panel.formatterWriteToNone'), search: t('automation.panel.cond.searchFields'), empty: t('automation.panel.cond.noFields'), clear: t('automation.panel.formatterWriteToClear') }}
          />
        )}
      </Field>
    </>
  );
}
