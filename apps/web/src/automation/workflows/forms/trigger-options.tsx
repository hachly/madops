// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Checkbox, Combobox, Input, Label, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { useEffect, useId, useState, type ReactNode } from 'react';
import { useToolQuery } from '../../../api/api-context.tsx';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey, Translate } from '../../../i18n/translator.ts';
import { plainKey } from '../../../records/field-label.ts';
import { ListedPicker } from '../../../shared/listed-picker.tsx';
import { PersonPicker } from '../../../shared/people.tsx';
import { PipelinePicker, StagePicker } from '../../../shared/pipeline-picker.tsx';
import { TagPicker } from '../../../shared/tag-picker.tsx';
import { listedFor, useOptionItems, type NamedItem } from '../names.ts';
import { valueWords } from '../summaries.ts';
import type { Trigger, TriggerKind } from '../types.ts';
import { ToolInputsField } from './agent-tool.tsx';
import { Field, obj, str, SwitchRow } from './fields.tsx';
import { AGENT_TOOL } from '../steps.ts';
import { useNewPipeline } from './create-in-place.tsx';

type Option = TriggerKind['options'][number];

const SCHEDULES = ['once', 'daily', 'weekly', 'monthly'] as const;
const WEEKDAYS = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'] as const;
const MATCHES = ['contains', 'exact', 'starts-with', 'not-contains'] as const;
const ANY = '\u0000any';
export function NamedSelect({ id, label, value, items, onChange, readOnly, required, any }: { any?: string; id: string; label: string; value: string; items: readonly NamedItem[] | undefined; onChange: (v: string | undefined) => void; readOnly: boolean; required: boolean }) {
  const { t } = useApp();
  const gone = value !== '' && items !== undefined && !items.some((i) => i.id === value);
  return (
    <Select value={value || (required ? '' : ANY)} disabled={readOnly} onValueChange={(v) => onChange(v === ANY ? undefined : v)}>
      <SelectTrigger id={id} aria-label={label}>
        <SelectValue placeholder={t('automation.trigger.pick')} />
      </SelectTrigger>
      <SelectContent>
        {required ? null : <SelectItem value={ANY}>{any ?? t('automation.trigger.any')}</SelectItem>}
        {gone ? <SelectItem value={value}>{t('automation.trigger.gone')}</SelectItem> : null}
        {items?.map((i) => (
          <SelectItem key={i.id} value={i.id}>
            {i.name}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

export const optionWords = (name: string, t: Translate, kind = ''): string =>
  (kind ? t(`automation.trigger.option.${kind}.${name}` as MessageKey) : '') || t(`automation.trigger.option.${name}` as MessageKey) || plainKey(name);

const MARKED: ReadonlySet<string> = new Set(['showed', 'no-show']);

export function useArrived(trigger: Trigger): readonly string[] {
  const { workflowId } = useParams({ strict: false });
  const workflow = useToolQuery('workflows.get', trigger.kind === 'inbound-webhook' && workflowId ? { id: workflowId } : null).data;
  return workflow?.inboundWebhooks.find((hook) => hook.triggerId === trigger.id)?.fields ?? [];
}

const MAPPING_WORDS = {
  email: { label: 'automation.trigger.mapping.email', example: 'automation.trigger.mapping.emailExample' },
  phone: { label: 'automation.trigger.mapping.phone', example: 'automation.trigger.mapping.phoneExample' },
  name: { label: 'automation.trigger.mapping.name', example: 'automation.trigger.mapping.nameExample' },
} as const satisfies Record<'email' | 'phone' | 'name', Record<'label' | 'example', MessageKey>>;

export function OptionField({ option, trigger, value, onChange, readOnly }: { option: Option; trigger: Trigger; value: unknown; onChange: (v: unknown, soon?: boolean) => void; readOnly: boolean }) {
  const { t } = useApp();
  const fieldId = useId();
  const newPipeline = useNewPipeline((v) => onChange(v, false));
  const website = trigger.kind === 'website.event' && (option.name === 'event' || option.name === 'url');
  const words = website ? t(`automation.trigger.option.website.${option.name}` as MessageKey) : optionWords(option.name, t, trigger.kind);
  const seenNames = useToolQuery('sites.tracking.events.list', website && option.name === 'event' ? { limit: 100 } : null).data?.events;
  const required = option.required || (trigger.kind === 'schedule' && option.name === 'date');
  const label = `${words}${required ? ' *' : ''}`;
  const anyRecord = option.type === 'record-kind' && !option.required && trigger.kind !== 'record.date';
  const text = str(value) || (option.type === 'record-kind' && trigger.kind === 'record.date' ? 'contact' : '');
  const set = (v: unknown) => onChange(v, false);
  const source = option.type === 'id' ? listedFor(option.name, trigger.kind) : null;
  const items = useOptionItems(source ? undefined : option, trigger);
  const arrived = useArrived(trigger);

  if (option.name === 'includeUnverified') {
    return (
      <div className="flex flex-col gap-2">
        <div className="flex items-center justify-between gap-2">
          <Label htmlFor={fieldId}>{t('automation.trigger.option.website.includeUnverified')}</Label>
          <Switch id={fieldId} checked={value === true} disabled={readOnly} onCheckedChange={(on) => set(on ? true : undefined)} data-testid="trigger-option-includeUnverified" />
        </div>
        {value === true ? (
          <Notice tone="warning" title={t('automation.trigger.option.website.unverifiedWarning')} description={t('automation.trigger.option.website.unverifiedWarningDescription')} data-testid="trigger-unverified-warning" />
        ) : null}
      </div>
    );
  }
  if (trigger.kind === 'inbound-webhook' && option.name === 'onceBy') {
    return (
      <Field label={words} hint={t('automation.trigger.onceByHint')}>
        {(id) => <Input id={id} value={text} placeholder={t('automation.trigger.onceByExample')} readOnly={readOnly} data-testid="trigger-option-onceBy" onChange={(e) => onChange(e.target.value.trim(), true)} />}
      </Field>
    );
  }
  if (option.type === 'agent-inputs') return <ToolInputsField trigger={trigger} readOnly={readOnly} onChange={onChange} />;
  if (option.type === 'boolean' && trigger.kind === AGENT_TOOL) return <SwitchRow label={words} hint={t('automation.trigger.agentTool.looksUpHint')} checked={value === true} disabled={readOnly} onChange={set} />;
  if (option.type === 'boolean') {
    return (
      <div className="flex items-center justify-between gap-2">
        <Label htmlFor={fieldId}>{words}</Label>
        <Switch id={fieldId} checked={value === true} disabled={readOnly} onCheckedChange={(on) => set(on)} />
      </div>
    );
  }
  const row = (control: (id: string) => ReactNode, hint?: string) => (
    <Field label={label} {...(hint ? { hint } : {})}>
      {control}
    </Field>
  );
  if (option.type === 'tag') return row((id) => <TagPicker id={id} value={text || null} onChange={(v) => set(v ?? undefined)} creatable clearable={!option.required} disabled={readOnly} text={{ label: words }} />);
  if (option.name === 'pipelineId') {
    return row((id) => (
      <>
        {readOnly ? null : newPipeline.dialog}
        <PipelinePicker id={id} value={text || null} onChange={(v) => onChange(v ?? undefined, false)} clearable={!option.required} disabled={readOnly} label={words} {...(readOnly ? {} : { footer: newPipeline.footer })} />
      </>
    ));
  }
  if (option.name === 'stageId') {
    const pipelineId = str(trigger.options['pipelineId']);
    return row(
      (id) => <StagePicker id={id} pipelineId={pipelineId || null} value={text || null} onChange={(v) => set(v ?? undefined)} disabled={readOnly} label={words} {...(option.required ? {} : { none: t('automation.trigger.anyStage') })} />,
      pipelineId ? undefined : t('automation.trigger.stageNeedsPipeline'),
    );
  }
  if (option.name === 'assigneeId') return row((id) => <PersonPicker id={id} label={words} value={text || null} clearable disabled={readOnly} onChange={(v) => set(v ?? undefined)} />);
  if (source) {
    return row((id) => <ListedPicker of={source} id={id} label={words} value={text || null} placeholder={t('automation.trigger.pick')} {...(option.required ? {} : { none: t('automation.trigger.any') })} disabled={readOnly} onChange={(v) => set(v ?? undefined)} />);
  }
  if (items !== null) {
    return row((id) =>
      option.type === 'field' || (items?.length ?? 0) > 12 ? (
        <Combobox
          id={id}
          options={(items ?? []).map((i) => ({ id: i.id, label: i.name }))}
          value={text || null}
          {...(items ? { valueLabel: t('automation.trigger.gone') } : {})}
          disabled={readOnly}
          onValueChange={(v) => set(v ?? undefined)}
          text={{ label: words, placeholder: t('automation.trigger.pick'), search: t('automation.trigger.pickSearch'), empty: t('automation.trigger.pickNone', { thing: words }), ...(option.required ? {} : { clear: t('automation.trigger.clear') }) }}
        />
      ) : (
        <NamedSelect id={id} label={words} value={text} items={items} readOnly={readOnly} required={option.required || (option.type === 'record-kind' && !anyRecord)} onChange={set} {...(anyRecord ? { any: t('automation.trigger.anyRecord') } : trigger.kind === 'schedule' && option.name === 'smartListId' ? { any: t('automation.trigger.noList') } : {})} />
      ), option.type === 'appointment-status' && MARKED.has(text) ? t('automation.trigger.marked', { status: valueWords(text, t) }) : undefined);
  }
  if (option.type === 'schedule') return row((id) => <NamedSelect id={id} label={words} value={text} required readOnly={readOnly} onChange={set} items={SCHEDULES.map((s) => ({ id: s, name: t(`automation.trigger.every.${s}` as MessageKey) }))} />);
  if (option.type === 'date') {
    if (trigger.kind === 'schedule' && trigger.options['every'] !== 'once') return null;
    return row((id) => <Input id={id} type="date" value={text} required={required} readOnly={readOnly} data-testid={`trigger-option-${option.name}`} onChange={(e) => set(e.target.value === '' ? undefined : e.target.value)} />);
  }
  if (option.type === 'day-of-month') {
    if (trigger.options['every'] !== 'monthly') return null;
    const days = Array.from({ length: 31 }, (_, i) => ({ id: String(i + 1), name: i === 30 ? t('shared.repeat.lastDay') : String(i + 1) }));
    return row((id) => <NamedSelect id={id} label={words} value={typeof value === 'number' ? String(value) : '1'} required readOnly={readOnly} onChange={(day) => set(Number(day))} items={days} />);
  }
  if (option.type === 'weekdays') {
    if (trigger.options['every'] !== 'weekly') return null;
    const days = Array.isArray(value) ? value.filter((d): d is string => typeof d === 'string') : [];
    return (
      <fieldset className="flex flex-col gap-2">
        <legend className="text-small-medium text-text">{label}</legend>
        <div className="flex flex-wrap gap-3">
          {WEEKDAYS.map((d) => (
            <label key={d} className="flex items-center gap-1 text-body text-text">
              <Checkbox checked={days.includes(d)} disabled={readOnly} onCheckedChange={(on) => set(on === true ? WEEKDAYS.filter((w) => w === d || days.includes(w)) : days.filter((w) => w !== d))} />
              {t(`automation.panel.wait.day.${d}` as MessageKey)}
            </label>
          ))}
        </div>
      </fieldset>
    );
  }
  if (option.name === 'offsetMinutes' || option.name === 'offsetDays') {
    return row((id) => <OffsetControl id={id} label={words} value={typeof value === 'number' ? value : null} days={option.name === 'offsetDays'} readOnly={readOnly} onChange={(v) => onChange(v, true)} />);
  }
  if (option.type === 'mapping') {
    const mapping = obj(value);
    const write = (field: keyof typeof MAPPING_WORDS, path: string) => {
      const next: Record<string, unknown> = { ...mapping, [field]: path.trim() };
      if (path.trim() === '') delete next[field];
      onChange(next, true);
    };
    return (
      <fieldset className="flex flex-col gap-2" data-testid="webhook-mapping">
        <legend className="text-small-medium text-text">{label}</legend>
        <div className="flex flex-col gap-2">
          {(['email', 'phone', 'name'] as const).map((field) => {
            const label = t(MAPPING_WORDS[field].label);
            const path = str(mapping[field]);
            return (
              <Field key={field} label={label} {...(arrived.length > 0 && path !== '' && !arrived.includes(path) ? { hint: t('automation.trigger.mapping.notSent', { field: path }) } : {})}>
                {(id) =>
                  arrived.length === 0 ? (
                    <Input id={id} value={path} placeholder={t(MAPPING_WORDS[field].example)} readOnly={readOnly} onChange={(e) => write(field, e.target.value)} />
                  ) : (
                    <Combobox
                      id={id}
                      options={arrived.map((name) => ({ id: name, label: name }))}
                      value={path || null}
                      valueLabel={path}
                      disabled={readOnly}
                      onValueChange={(name) => write(field, name ?? '')}
                      text={{ label, placeholder: t('automation.trigger.pick'), search: t('automation.panel.cond.searchFields'), empty: t('automation.panel.cond.noFields'), clear: t('automation.trigger.clear') }}
                    />
                  )
                }
              </Field>
            );
          })}
        </div>
      </fieldset>
    );
  }
  if (option.type === 'list') {
    const list = Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : [];
    if (arrived.length > 0) {
      const names = [...new Set([...arrived, ...list])];
      return (
        <fieldset className="flex flex-col gap-2" data-testid="webhook-keep">
          <legend className="text-small-medium text-text">{label}</legend>
          <div className="flex max-h-56 flex-col gap-2 overflow-y-auto">
            {names.map((name) => (
              <label key={name} className="flex items-center gap-2 break-all text-body text-text">
                <Checkbox checked={list.includes(name)} disabled={readOnly} onCheckedChange={(on) => set(names.filter((n) => (n === name ? on === true : list.includes(n))))} />
                {name}
              </label>
            ))}
          </div>
        </fieldset>
      );
    }
    return row(
      (id) => (
        <Input
          id={id}
          defaultValue={list.join(', ')}
          placeholder={t('automation.trigger.keepExample')}
          readOnly={readOnly}
          onChange={(e) => onChange(e.target.value.split(',').map((v) => v.trim()).filter((v) => v !== ''), true)}
        />
      ),
    );
  }
  if (option.type === 'match') {
    const match = obj(value);
    const type = (MATCHES as readonly string[]).includes(str(match['type'])) ? str(match['type']) : 'contains';
    const write = (next: { type?: string; phrase?: string }, soon = false) => {
      const phrase = next.phrase ?? str(match['phrase']);
      onChange(phrase.trim() === '' ? undefined : { type: next.type ?? type, phrase }, soon);
    };
    return (
      <div className="grid grid-cols-2 gap-2">
        <Field label={label}>
          {(id) => <NamedSelect id={id} label={words} value={type} required readOnly={readOnly} onChange={(v) => write({ type: v ?? 'contains' })} items={MATCHES.map((m) => ({ id: m, name: t(`automation.trigger.match.${m}` as MessageKey) }))} />}
        </Field>
        <Field label={t('automation.trigger.phrase')}>{(id) => <Input id={id} value={str(match['phrase'])} readOnly={readOnly} onChange={(e) => write({ phrase: e.target.value }, true)} />}</Field>
      </div>
    );
  }
  if (website) {
    const names = [...new Set((seenNames ?? []).map((e) => e.name))].sort();
    return row(
      (id) => (
        <>
          <Input id={id} value={text} list={option.name === 'event' ? `${id}-names` : undefined} placeholder={t(`automation.trigger.option.website.${option.name}Example` as MessageKey)} readOnly={readOnly} onChange={(e) => onChange(e.target.value === '' && option.name === 'url' ? undefined : e.target.value)} data-testid={`trigger-option-${option.name}`} />
          {option.name === 'event' ? (
            <datalist id={`${id}-names`}>
              {names.map((n) => (
                <option key={n} value={n} />
              ))}
            </datalist>
          ) : null}
        </>
      ),
    );
  }
  if (trigger.kind === 'lead-form.submitted' && option.name === 'formId') {
    return (
      <Field label={t('automation.trigger.onlyLeadForm')}>
        {(id) => <LeadFormPicker id={id} label={t('automation.trigger.onlyLeadForm')} adAccountId={str(trigger.options['channelAccountId'])} value={text} readOnly={readOnly} onChange={set} />}
      </Field>
    );
  }
  const numeric = option.type === 'integer' || option.type === 'number';
  return row(
    (id) => (
      <Input
        id={id}
        type={numeric ? 'number' : option.type === 'time' ? 'time' : 'text'}
        value={typeof value === 'string' || typeof value === 'number' ? value : value === undefined ? '' : JSON.stringify(value)}
        readOnly={readOnly}
        onChange={(e) => onChange(numeric ? (e.target.value === '' ? undefined : Number(e.target.value)) : e.target.value)}
      />
    ),
  );
}

function LeadFormPicker({ id, label, adAccountId, value, readOnly, onChange }: { id: string; label: string; adAccountId: string; value: string; readOnly: boolean; onChange: (v: string | undefined) => void }) {
  const { t } = useApp();
  const forms = useToolQuery('ad-leads.forms.list', adAccountId ? { adAccountId, allPages: true } : null);
  const list = forms.data?.forms ?? [];
  const problem = forms.error?.message ?? forms.data?.problem;
  const any = { id: ANY, label: t('automation.trigger.anyLeadFormShort') };
  const chosen = list.some((f) => f.ref === value || f.id === value);
  return (
    <>
      <Combobox
        id={id}
        className="w-full"
        options={[any, ...list.map((f) => ({ id: f.id === value ? f.id : f.ref, label: f.name, ...(f.status && f.status !== 'active' ? { hint: f.status } : {}) }))]}
        value={value || ANY}
        {...(value && !chosen ? { valueLabel: forms.loading ? t('shared.loading') : problem || !adAccountId ? value : t('automation.trigger.gone') } : {})}
        onValueChange={(v) => onChange(v === null || v === ANY ? undefined : v)}
        disabled={readOnly || !adAccountId}
        loading={forms.loading}
        testId="trigger-option-formId"
        text={{ label, placeholder: any.label, search: t('ads.editor.searchForms'), empty: t('shared.record.empty'), loading: t('shared.loading') }}
      />
      {problem ? <p className="text-caption text-danger">{problem}</p> : null}
    </>
  );
}

const UNITS = { minutes: 1, hours: 60, days: 1440 } as const;
type Unit = keyof typeof UNITS;

function OffsetControl({ id, label, value: given, days, readOnly, onChange }: { id: string; label: string; value: number | null; days: boolean; readOnly: boolean; onChange: (value: number) => void }) {
  const { t } = useApp();
  useEffect(() => {
    if (given === null && !readOnly) onChange(0);
  }, [given, readOnly, onChange]);
  const value = given ?? 0;
  const [shown, setShown] = useState(() => offsetParts(value, days));
  if (value !== partsValue(shown, days)) setShown(offsetParts(value, days));
  const write = (next: OffsetParts) => {
    setShown(next);
    onChange(partsValue(next, days));
  };
  const count = Number(shown.amount) || 0;
  return (
    <div className="flex flex-wrap items-center gap-2" data-testid="trigger-offset">
      {shown.side !== 'on' ? (
        <>
          <Input id={id} type="number" min={0} className="w-20" aria-label={label} value={shown.amount} readOnly={readOnly} onChange={(e) => write({ ...shown, amount: e.target.value })} />
          {days ? (
            <span className="text-body text-text">{t('automation.trigger.offset.days', { count })}</span>
          ) : (
            <Select value={shown.unit} disabled={readOnly} onValueChange={(u) => write({ ...shown, unit: u as Unit })}>
              <SelectTrigger className="w-28" aria-label={t('automation.trigger.offset.unit')} data-testid="trigger-offset-unit">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {(Object.keys(UNITS) as Unit[]).map((u) => (
                  <SelectItem key={u} value={u}>
                    {t(`automation.trigger.offset.${u}` as MessageKey, { count })}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          )}
        </>
      ) : null}
      <Select value={shown.side} disabled={readOnly} onValueChange={(s) => write({ ...shown, side: s as OffsetParts['side'], amount: shown.amount === '' || shown.amount === '0' ? '1' : shown.amount })}>
        <SelectTrigger className="w-40" aria-label={t('automation.trigger.offset.side')}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {(['before', 'on', 'after'] as const).map((s) => (
            <SelectItem key={s} value={s}>
              {t(`automation.trigger.offset.${days ? 'date' : 'due'}.${s}` as MessageKey)}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );
}

interface OffsetParts {
  amount: string;
  unit: Unit;
  side: 'before' | 'on' | 'after';
}

function offsetParts(value: number, days: boolean): OffsetParts {
  const size = Math.abs(value);
  const unit: Unit = days || size % UNITS.days === 0 ? 'days' : size % UNITS.hours === 0 ? 'hours' : 'minutes';
  return { amount: String(size / (days ? 1 : UNITS[unit])), unit, side: value < 0 ? 'before' : value > 0 ? 'after' : 'on' };
}

function partsValue(parts: OffsetParts, days: boolean): number {
  if (parts.side === 'on') return 0;
  const n = Math.max(0, Math.trunc(Number(parts.amount) || 0));
  return (parts.side === 'before' ? -1 : 1) * n * (days ? 1 : UNITS[parts.unit]);
}
