// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Combobox, Icon, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Plus, Trash2 } from 'lucide-react';
import { useEffect, useId, useMemo, useState } from 'react';
import { useToolQuery } from '../../../api/api-context.tsx';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { kindWord, needsValue, standardOperators } from '../../../records/kinds.ts';
import { coerce, operatorsOf, opText, ValueInput } from '../../../records/list/filter-builder.tsx';
import type { Condition, Filter, Operator, StandardFieldType } from '../../../records/types.ts';
import { allFields, type FieldRef } from '../../../records/values.tsx';
import { plainKey } from '../../../records/field-label.ts';
import { usePipelines } from '../../../shared/pipeline-picker.tsx';
import { factName, factsOf, useTriggerKinds, toolInputs } from '../trigger-kinds.ts';
import { exitsOf, kindWords } from '../steps.ts';
import { useNamed } from '../names.ts';
import { useKindConfig } from './target.tsx';
import { NamedSelect } from './trigger-options.tsx';
import type { Definition, Step, Trigger } from '../types.ts';

export type Join = 'all' | 'any';
export interface Segment {
  join: Join;
  conditions: Condition[];
}
export interface Segments {
  join: Join;
  segments: Segment[];
}

const isLeaf = (node: unknown): node is Condition => node !== null && typeof node === 'object' && typeof (node as { field?: unknown }).field === 'string' && typeof (node as { op?: unknown }).op === 'string';
const groupOf = (node: unknown): { join: Join; parts: unknown[] } | null => {
  if (node === null || typeof node !== 'object') return null;
  const all = (node as { all?: unknown }).all;
  const any = (node as { any?: unknown }).any;
  if (Array.isArray(all)) return { join: 'all', parts: all };
  if (Array.isArray(any)) return { join: 'any', parts: any };
  return null;
};

export function segmentsOf(filter: unknown): Segments | null {
  if (filter === undefined || filter === null) return { join: 'any', segments: [] };
  if (isLeaf(filter)) return { join: 'any', segments: [{ join: 'all', conditions: [filter] }] };
  const group = groupOf(filter);
  if (!group) return null;
  if (group.parts.every(isLeaf)) return { join: 'any', segments: [{ join: group.join, conditions: group.parts }] };
  const segments: Segment[] = [];
  for (const part of group.parts) {
    if (isLeaf(part)) segments.push({ join: 'all', conditions: [part] });
    else {
      const inner = groupOf(part);
      if (!inner || !inner.parts.every(isLeaf)) return null;
      segments.push({ join: inner.join, conditions: inner.parts });
    }
  }
  return { join: group.join, segments };
}

export function filterOf(shape: Segments): Filter | null {
  const segments = shape.segments.filter((s) => s.conditions.length > 0);
  const one = (s: Segment): Filter => (s.conditions.length === 1 ? (s.conditions[0] as Condition) : s.join === 'all' ? { all: s.conditions } : { any: s.conditions });
  if (segments.length === 0) return null;
  if (segments.length === 1) return one(segments[0] as Segment);
  const parts = segments.map(one);
  return shape.join === 'all' ? { all: parts } : { any: parts };
}

export interface ConditionField {
  key: string;
  label: string;
  hint: string;
  ref?: FieldRef;
  type?: string | undefined;
  triggerAlias?: string;
  idIn?: string;
}

const NO_OPTIONS = {};

const RUN_OPS: readonly Operator[] = ['is', 'is_not', 'contains', 'starts_with', 'empty', 'not_empty', 'more_than', 'less_than', 'between', 'before', 'after', 'in_last_days', 'in_next_days', 'more_than_days_ago', 'overdue'];

const runRef = (type: StandardFieldType): FieldRef => ({ source: 'standard', field: { key: '', label: 'automation.panel.conditionField', type, editable: false, defaultColumn: false, sortable: false } });

function editedAs(field: ConditionField | undefined, op: Operator): { ref: FieldRef | undefined; ops: readonly Operator[] } {
  if (field?.ref) return { ref: field.ref, ops: operatorsOf(field.ref) };
  const type = field?.type;
  if (type === 'money' || type === 'number' || type === 'date' || type === 'boolean') return { ref: runRef(type), ops: standardOperators(type) };
  if (type === 'id' || type === 'list') return { ref: undefined, ops: standardOperators('text') };
  return { ref: op === 'before' || op === 'after' ? runRef('date') : undefined, ops: RUN_OPS };
}

export function earlierSteps(definition: Definition, stepId: string): Step[] {
  const before = new Map<string, string[]>();
  for (const step of definition.steps) for (const exit of exitsOf(step)) if (exit.next) before.set(exit.next, [...(before.get(exit.next) ?? []), step.id]);
  const seen = new Set<string>();
  const stack = [...(before.get(stepId) ?? [])];
  while (stack.length) {
    const id = stack.pop() as string;
    if (seen.has(id)) continue;
    seen.add(id);
    for (const earlier of before.get(id) ?? []) stack.push(earlier);
  }
  return definition.steps.filter((s) => seen.has(s.id));
}

export interface StepOutput {
  name: string;
  label: MessageKey;
  date?: true;
}

const out = (name: string, label: string, date?: true): StepOutput => ({ name, label: `automation.output.${label}` as MessageKey, ...(date ? { date } : {}) });

export function stepOutputs(step: Step): StepOutput[] {
  switch (step.kind) {
    case 'formatter':
      return [out(typeof step['output'] === 'string' && step['output'] !== '' ? step['output'] : 'result', 'result')];
    case 'webhook':
    case 'app-action':
      return [out('status', 'status'), out('body', 'body')];
    case 'ai':
      return [out('answer', 'answer')];
    case 'ai-call':
      return [out('outcome', 'callOutcome'), out('seconds', 'seconds'), out('summary', 'summary'), out('bookingId', 'appointment')];
    case 'interactive':
      return [out('choice', 'choice'), out('comment', 'comment')];
    case 'loop':
      return [out('item', 'item')];
    case 'find-opportunity':
      return [out('id', 'opportunity')];
    case 'find-create':
      return [out('id', step['recordKind'] === 'contact' ? 'contact' : 'found')];
    case 'book-appointment':
      return [out('id', 'appointment'), out('start', 'appointmentStart', true)];
    case 'tool':
      if (step['tool'] === 'calendars.links.create') return [out('url', 'bookingLink')];
      if (step['tool'] === 'notion.pages.create') return [out('link', 'notionPage')];
      if (step['tool'] === 'payments.documents.create') return [out('id', 'document')];
      if (step['tool'] === 'asana.projects.create') return [out('link', 'projectLink')];
      if (step['tool'] === 'asana.tasks.create') return [out('link', 'taskLink')];
      if (step['tool'] === 'basecamp.projects.create') return [out('link', 'projectLink')];
      if (step['tool'] === 'basecamp.todos.create') return [out('link', 'taskLink')];
      return [];
    default:
      return [];
  }
}

export function triggerRecordKind(trigger: Trigger): string | null {
  if (trigger.kind.startsWith('opportunity.')) return 'opportunity';
  if (trigger.kind.startsWith('ticket.') || trigger.kind === 'task.due' || trigger.kind === 'coupon.expired') return null;
  const named = trigger.options['kind'];
  if (typeof named !== 'string' || named === '' || named === 'contact') return 'contact';
  return named === 'opportunity' || named === 'company' || named.startsWith('custom:') ? named : null;
}

export function runRecordKind(definition: Definition): string | null {
  return definition.triggers.map(triggerRecordKind).find((kind) => kind !== null && kind !== 'contact') ?? null;
}

function useRecordFields(record: string | null, prefix: string): ConditionField[] {
  const { t } = useApp();
  const custom = useToolQuery('custom-fields.list', record === null ? null : { kind: record }).data?.fields;
  const { pipelines } = usePipelines([], record === 'opportunity');
  const kind = useKindConfig(record, pipelines);
  return useMemo(() => {
    const hint = kind === null || record === 'contact' ? t('automation.panel.cond.contact') : kindWord(t, kind, 'one');
    return (kind === null ? [] : allFields(kind, custom ?? []))
      .filter((ref) => operatorsOf(ref).length > 0)
      .map((ref) => ({ key: `${prefix}${ref.field.key}`, label: ref.source === 'standard' ? t(ref.field.label) : ref.field.name, hint, ref }));
  }, [t, custom, record, prefix, kind]);
}

export function useConditionFields(definition: Definition, stepId: string | null, record: string | null = 'contact'): ConditionField[] {
  const { t } = useApp();
  const about = stepId === null ? null : runRecordKind(definition);
  const theirs = useRecordFields(about, `${about}.`);
  const own = useRecordFields(record, '');
  const kinds = useTriggerKinds(definition.triggers.map((tr) => tr.kind));
  return useMemo(() => {
    const out: ConditionField[] = [...theirs, ...own];
    const facts = new Map<string, { type?: string | undefined; idIn?: string }>();
    for (const trigger of definition.triggers) {
      for (const fact of factsOf(kinds, trigger)) {
        const kept = facts.get(fact.name);
        facts.set(fact.name, { type: !kept || kept.type === fact.type ? fact.type : undefined, ...(fact.type === 'id' ? { idIn: trigger.kind } : {}) });
      }
    }
    const trigger = t('automation.panel.cond.trigger');
    for (const [fact, kept] of facts) out.push({ key: `trigger.${fact}`, label: plainKey(factName(fact)), hint: trigger, ...kept, ...(stepId === null ? { triggerAlias: fact } : {}) });
    for (const input of definition.triggers.flatMap(toolInputs)) if (input.name) out.push({ key: `trigger.inputs.${input.name}`, label: input.name, hint: trigger, type: input.type === 'yes-no' ? 'boolean' : input.type === 'choice' ? 'text' : input.type });
    if (stepId !== null) {
      for (const step of earlierSteps(definition, stepId)) {
        const name = step.name || t(kindWords(step));
        for (const kept of stepOutputs(step)) out.push({ key: `steps.${step.id}.${kept.name}`, label: `${name}: ${t(kept.label)}`, hint: t('automation.panel.cond.step'), type: kept.date ? 'date' : undefined });
      }
    }
    return out;
  }, [t, theirs, own, kinds, definition, stepId]);
}

export function ConditionRow({
  condition,
  fields,
  onChange,
  onRemove,
  readOnly,
}: {
  condition: Condition;
  fields: readonly ConditionField[];
  onChange: (condition: Condition) => void;
  onRemove: (() => void) | null;
  readOnly: boolean;
}) {
  const { t } = useApp();
  const valueId = useId();
  const field = fields.find((f) => f.triggerAlias === condition.field) ?? fields.find((f) => f.key === condition.field);
  const { ref, ops } = editedAs(field, condition.op);
  const [raw, setRaw] = useState<unknown>(condition.value ?? '');
  useEffect(() => {
    const typed = coerce(ref, condition.op, raw);
    if (JSON.stringify(typed ?? '') !== JSON.stringify(condition.value ?? '')) setRaw(condition.value ?? '');
  }, [condition.value]);
  const write = (op: Operator, value: unknown) => {
    setRaw(value);
    onChange(needsValue(op) ? { field: condition.field, op, value: coerce(editedAs(field, op).ref, op, value) } : { field: condition.field, op });
  };
  const names = useNamed(field?.idIn ? field.key.replace(/^trigger\./, '') : '', field?.idIn ?? '', NO_OPTIONS);
  const options = fields.filter((f) => (/^trigger\..*\.money$/.test(f.key) ? f.key === field?.key : `${f.key}.money` !== field?.key)).map((f) => ({ id: f.key, label: f.label, hint: f.hint, keywords: [f.key] }));
  return (
    <div className="flex flex-col gap-2 rounded-md border border-border bg-surface-subtle p-2" data-testid="condition-row">
      <div className="flex items-center gap-2">
        <div className="min-w-0 flex-1">
          <Combobox
            options={options}
            value={field?.key ?? (condition.field || null)}
            valueLabel={plainKey(condition.field.split('.').at(-1) ?? '')}
            disabled={readOnly}
            onValueChange={(key) => {
              if (!key) return;
              const next = fields.find((f) => f.key === key);
              const nextOps = editedAs(next, condition.op).ops;
              const op = nextOps.includes(condition.op) ? condition.op : (nextOps[0] ?? 'is');
              setRaw(op === 'between' ? ['', ''] : '');
              onChange(needsValue(op) ? { field: key, op, value: op === 'between' ? ['', ''] : '' } : { field: key, op });
            }}
            text={{ label: t('automation.panel.conditionField'), placeholder: t('automation.panel.cond.pickField'), search: t('automation.panel.cond.searchFields'), empty: t('automation.panel.cond.noFields') }}
          />
        </div>
        {onRemove && !readOnly ? (
          <Button size="icon-sm" variant="ghost" aria-label={t('automation.panel.cond.remove')} onClick={onRemove}>
            <Icon icon={Trash2} size="sm" />
          </Button>
        ) : null}
      </div>
      <Select value={condition.op} disabled={readOnly} onValueChange={(op) => write(op as Operator, op === 'between' ? ['', ''] : needsValue(op as Operator) && !Array.isArray(raw) ? raw : '')}>
        <SelectTrigger className="bg-surface" aria-label={t('automation.panel.conditionOp')}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {(ops.includes(condition.op) ? ops : [condition.op, ...ops]).map((op) => (
            <SelectItem key={op} value={op}>
              {t(opText(ref, op))}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      {needsValue(condition.op) ? (
        names !== null && ['is', 'is_not'].includes(condition.op) ? (
          <NamedSelect id={valueId} label={t('records.filter.value')} value={typeof raw === 'string' ? raw : ''} items={names} required readOnly={readOnly} onChange={(id) => write(condition.op, id ?? '')} />
        ) : (
          <fieldset disabled={readOnly} className="contents">
            <ValueInput field={ref} condition={{ ...condition, value: raw }} onChange={(value) => write(condition.op, value)} onEnter={() => undefined} />
          </fieldset>
        )
      ) : null}
    </div>
  );
}

const NEW_CONDITION: Condition = { field: 'tags', op: 'contains', value: '' };

function JoinPill({ join, onChange, readOnly, label }: { join: Join; onChange: (join: Join) => void; readOnly: boolean; label: string }) {
  const { t } = useApp();
  return (
    <Select value={join} disabled={readOnly} onValueChange={(v) => onChange(v === 'any' ? 'any' : 'all')}>
      <SelectTrigger className="h-control-sm w-20 self-center" aria-label={label}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value="all">{t('automation.panel.cond.and')}</SelectItem>
        <SelectItem value="any">{t('automation.panel.cond.or')}</SelectItem>
      </SelectContent>
    </Select>
  );
}

export function SegmentsEditor({ value, onChange, fields, readOnly, keep = true }: { value: Segments; onChange: (value: Segments) => void; fields: readonly ConditionField[]; readOnly: boolean; keep?: boolean }) {
  const { t } = useApp();
  const total = value.segments.reduce((n, s) => n + s.conditions.length, 0);
  const setSegment = (i: number, segment: Segment | null) =>
    onChange({ ...value, segments: segment === null ? value.segments.filter((_, n) => n !== i) : value.segments.map((s, n) => (n === i ? segment : s)) });
  return (
    <div className="flex flex-col gap-2" data-testid="segments">
      {value.segments.map((segment, i) => (
        <div key={i} className="flex flex-col gap-2">
          {i > 0 ? <JoinPill join={value.join} readOnly={readOnly} label={t('automation.panel.cond.segmentJoin')} onChange={(join) => onChange({ ...value, join })} /> : null}
          <div className="flex flex-col gap-2 rounded-md border border-border p-2" data-testid="segment">
            <div className="flex items-center justify-between gap-2">
              <span className="text-small-medium text-text-secondary">{t('automation.panel.cond.segment', { n: i + 1 })}</span>
              {!readOnly && (value.segments.length > 1 || !keep) ? (
                <Button size="icon-sm" variant="ghost" aria-label={t('automation.panel.cond.removeSegment')} onClick={() => setSegment(i, null)}>
                  <Icon icon={Trash2} size="sm" />
                </Button>
              ) : null}
            </div>
            {segment.conditions.map((condition, c) => (
              <div key={`${i}-${c}-${condition.field}`} className="flex flex-col gap-2">
                {c > 0 ? <JoinPill join={segment.join} readOnly={readOnly} label={t('automation.panel.cond.conditionJoin')} onChange={(join) => setSegment(i, { ...segment, join })} /> : null}
                <ConditionRow
                  condition={condition}
                  fields={fields}
                  readOnly={readOnly}
                  onChange={(next) => setSegment(i, { ...segment, conditions: segment.conditions.map((x, n) => (n === c ? next : x)) })}
                  onRemove={total > 1 || !keep ? () => setSegment(i, segment.conditions.length > 1 ? { ...segment, conditions: segment.conditions.filter((_, n) => n !== c) } : null) : null}
                />
              </div>
            ))}
            {!readOnly ? (
              <Button size="sm" variant="ghost" className="self-start" onClick={() => setSegment(i, { ...segment, conditions: [...segment.conditions, NEW_CONDITION] })} data-testid="add-condition">
                <Icon icon={Plus} size="sm" />
                {t('automation.panel.cond.addCondition')}
              </Button>
            ) : null}
          </div>
        </div>
      ))}
      {!readOnly ? (
        <Button size="sm" variant="secondary" className="self-start" onClick={() => onChange({ ...value, segments: [...value.segments, { join: 'all', conditions: [NEW_CONDITION] }] })} data-testid="add-segment">
          <Icon icon={Plus} size="sm" />
          {t('automation.panel.cond.addSegment')}
        </Button>
      ) : null}
    </div>
  );
}
