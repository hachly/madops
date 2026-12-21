// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Notice } from '@mados/ui';
import { addDays, dateOf, instantAt, isLocalDate, isTimeZone } from '@mados/shared/local-time';
import { Copy, Plus, RefreshCw, Trash2 } from 'lucide-react';
import { useId, useMemo, useState } from 'react';
import { useParams } from '@tanstack/react-router';
import { useApi, useToolQuery } from '../../../api/api-context.tsx';
import { ToolCallError } from '../../../api/tools.ts';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { TriggerPicker, type TriggerPick } from '../picker-panel.tsx';
import { clockWords } from '../summaries.ts';
import { triggerChoiceOf, triggerIcon } from '../steps.ts';
import type { Definition, Trigger, TriggerKind } from '../types.ts';
import type { Held } from '../use-draft.ts';
import { filterOf, SegmentsEditor, segmentsOf, triggerRecordKind, useConditionFields } from './conditions.tsx';
import { changeQuestion, filled, useConfirm } from '../confirm.tsx';
import { Field, Section, str } from './fields.tsx';
import { PanelFrame, RefusalNotice, type ProblemWords } from './frame.tsx';
import { OptionField, optionWords } from './trigger-options.tsx';

export interface TriggerPanelProps {
  trigger: Trigger;
  kinds: readonly TriggerKind[];
  onChange: (trigger: Trigger, soon?: boolean) => void;
  onLeave: () => void;
  onDelete: () => void;
  onClose: () => void;
  refusal: Held | null;
  problem: string | null;
  readOnly: boolean;
  definition?: Definition;
  publishedAt?: string | null;
}

const NEEDS: Readonly<Record<string, MessageKey>> = {
  schedule: 'automation.trigger.needs.every',
  time: 'automation.trigger.needs.time',
  text: 'automation.trigger.needs.fill',
  string: 'automation.trigger.needs.fill',
  number: 'automation.trigger.needs.fill',
  url: 'automation.trigger.needs.fill',
};

function RunsOnce({ trigger, definition, publishedAt }: { trigger: Trigger; definition: Definition | undefined; publishedAt: string | null }) {
  const { t, prefs, format } = useApp();
  const [now] = useState(() => Date.now());
  const own = str(definition?.settings.timeZone);
  const place = useToolQuery('settings.get', isTimeZone(own) ? null : { key: 'general.time-zone' });
  const at = str(trigger.options['at']).slice(0, 5);
  if (trigger.options['every'] !== 'once' || !/^\d{2}:\d{2}$/.test(at)) return null;
  const placeZone = str(place.data?.value);
  const zone = isTimeZone(own) ? own : isTimeZone(placeZone) ? placeZone : 'UTC';
  const given = str(trigger.options['date']);
  let when: number;
  if (isLocalDate(given)) when = instantAt(given, at, zone);
  else if (publishedAt === null) return null;
  else {
    const from = Date.parse(publishedAt);
    let date = dateOf(from, zone);
    when = instantAt(date, at, zone);
    if (when <= from) {
      date = addDays(date, 1);
      when = instantAt(date, at, zone);
    }
  }
  const day = new Intl.DateTimeFormat(prefs.dateLocale, { weekday: 'long', day: 'numeric', month: 'long', timeZone: zone }).format(when);
  const time = clockWords(prefs.dateLocale, prefs.hourCycle, format.list).time(at);
  const city = (zone.split('/').at(-1) ?? zone).replace(/_/g, ' ');
  const key = when <= now ? 'automation.schedule.onceRan' : publishedAt === null ? 'automation.schedule.onceDraft' : 'automation.schedule.onceLive';
  return (
    <p className="text-small text-text-secondary" data-testid="schedule-runs-once">
      {t(key, { date: day, time, zone: city })}
    </p>
  );
}

function WebhookAddress({ trigger, readOnly }: { trigger: Trigger; readOnly: boolean }) {
  const { t } = useApp();
  const api = useApi();
  const { workflowId } = useParams({ strict: false });
  const workflow = useToolQuery('workflows.get', workflowId ? { id: workflowId } : null).data;
  const saved = workflow?.inboundWebhooks.find((h) => h.triggerId === trigger.id)?.url ?? null;
  const [made, setMade] = useState<{ url: string; secret: string | null } | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const url = made?.url ?? saved;
  const rotate = async () => {
    if (!workflowId) return;
    setProblem(null);
    try {
      setMade(await api.call('workflows.inbound-webhooks.rotate', { workflowId, triggerId: trigger.id }));
      api.cache.invalidate('workflows.get');
    } catch (caught) {
      setProblem(caught instanceof ToolCallError ? caught.message : String(caught));
    }
  };
  return (
    <Section title={t('automation.trigger.webhook.title')} testId="webhook-address">
      {url ? (
        <div className="flex items-center gap-2">
          <Input aria-label={t('automation.trigger.webhook.url')} readOnly value={url} className="font-mono text-mono-small" data-testid="webhook-url" />
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label={copied ? t('automation.trigger.webhook.copied') : t('automation.trigger.webhook.copy')}
            onClick={() => void navigator.clipboard.writeText(url).then(() => setCopied(true))}
          >
            <Icon icon={Copy} size="sm" />
          </Button>
        </div>
      ) : (
        <p className="text-small text-text-secondary">{t('automation.trigger.webhook.notYet')}</p>
      )}
      {made?.secret ? <Notice tone="info" title={t('automation.trigger.webhook.secret')} description={made.secret} data-testid="webhook-secret" /> : null}
      <p className="text-caption text-text-muted">{t('automation.trigger.webhook.hint')}</p>
      {!readOnly && workflowId ? (
        <Button size="sm" variant="secondary" className="self-start" onClick={() => void rotate()} data-testid="webhook-rotate">
          <Icon icon={RefreshCw} size="sm" />
          {url ? t('automation.trigger.webhook.rotate') : t('automation.trigger.webhook.make')}
        </Button>
      ) : null}
      {problem ? <Notice tone="danger" title={t('automation.trigger.webhook.failed')} description={problem} /> : null}
    </Section>
  );
}

const PROPERTY_NAME = /^[A-Za-z0-9_][A-Za-z0-9 _-]{0,49}$/;

function useEventProperties(trigger: Trigger): string[] {
  const website = trigger.kind === 'website.event';
  const name = str(trigger.options['event']).trim();
  const seen = useToolQuery('sites.tracking.events.list', website ? { ...(name ? { name } : {}), limit: 100 } : null).data?.events;
  return useMemo(() => [...new Set((seen ?? []).flatMap((e) => Object.keys(e.properties ?? {})))].sort(), [seen]);
}

function TriggerFilters({ trigger, definition, onChange, readOnly }: { trigger: Trigger; definition: Definition | undefined; onChange: (filter: unknown, soon: boolean) => void; readOnly: boolean }) {
  const { t } = useApp();
  const own: Definition = { format: 1, triggers: [trigger], steps: [], settings: definition?.settings ?? {} };
  const base = useConditionFields(own, null, triggerRecordKind(trigger));
  const properties = useEventProperties(trigger);
  const website = trigger.kind === 'website.event';
  const fields = useMemo(
    () => (website ? [...base, ...properties.map((key) => ({ key: `trigger.properties.${key}`, label: key, hint: t('automation.trigger.eventProperty') }))] : base),
    [website, base, properties, t],
  );
  const shape = segmentsOf(trigger.filter);
  const [property, setProperty] = useState('');
  const propertyOk = PROPERTY_NAME.test(property.trim());
  const addProperty = () => {
    if (shape === null || !propertyOk) return;
    const condition = { field: `trigger.properties.${property.trim()}`, op: 'is' as const, value: '' };
    const [first, ...rest] = shape.segments;
    const segments = first === undefined ? [{ join: 'all' as const, conditions: [condition] }] : [{ ...first, conditions: [...first.conditions, condition] }, ...rest];
    onChange(filterOf({ ...shape, segments }), false);
    setProperty('');
  };
  const listId = useId();
  return (
    <Section title={t('automation.trigger.filters')} testId="trigger-filters">
      {shape === null ? (
        <p className="text-caption text-text-muted">{t('automation.panel.complexCondition')}</p>
      ) : (
        <>
          {shape.segments.length === 0 ? <p className="text-small text-text-secondary">{t(trigger.kind === 'schedule' ? 'automation.trigger.noFiltersSchedule' : 'automation.trigger.noFilters')}</p> : null}
          <SegmentsEditor value={shape} fields={fields} readOnly={readOnly} keep={false} onChange={(next) => onChange(filterOf(next), true)} />
          {website && !readOnly ? (
            <form
              className="flex flex-col gap-1"
              data-testid="event-property-filter"
              onSubmit={(e) => {
                e.preventDefault();
                addProperty();
              }}
            >
              <div className="flex gap-2">
                <Input aria-label={t('automation.trigger.propertyName')} placeholder={t('automation.trigger.propertyExample')} value={property} list={listId} onChange={(e) => setProperty(e.target.value)} aria-invalid={property !== '' && !propertyOk ? true : undefined} />
                <datalist id={listId}>
                  {properties.map((key) => (
                    <option key={key} value={key} />
                  ))}
                </datalist>
                <Button type="submit" size="sm" disabled={!propertyOk}>
                  <Icon icon={Plus} size="sm" />
                  {t('automation.trigger.addProperty')}
                </Button>
              </div>
            </form>
          ) : null}
        </>
      )}
    </Section>
  );
}

function keepsFilter(trigger: Trigger, pick: TriggerPick, spec: TriggerKind | undefined): boolean {
  if (pick.kind === trigger.kind) return true;
  const shape = segmentsOf(trigger.filter);
  if (shape === null) return false;
  const facts = new Set((spec?.facts ?? []).map((f) => f.name));
  const conditions = shape.segments.flatMap((s) => s.conditions);
  const testsFact = conditions.some((c) => c.field.startsWith('trigger.') || facts.has(c.field.split('.')[0] ?? ''));
  return !testsFact && triggerRecordKind(trigger) === triggerRecordKind({ ...trigger, kind: pick.kind, options: pick.options });
}

export function TriggerPanel({ trigger, kinds, onChange, onLeave, onDelete, onClose, refusal, problem, readOnly, definition, publishedAt = null }: TriggerPanelProps) {
  const { t, format } = useApp();
  const confirm = useConfirm();
  const [changing, setChanging] = useState(false);
  const [typed, setTyped] = useState(trigger.name ?? '');
  const shownName = typed.trim() === (trigger.name ?? '') ? typed : (trigger.name ?? '');
  const spec = kinds.find((k) => k.kind === trigger.kind);
  const choice = triggerChoiceOf(trigger);
  const name = choice ? t(choice.label) : (spec?.description ?? trigger.kind);
  const words: ProblemWords = (problem, sent) => {
    const key = /^options\.([^.]+)$/.exec(problem.path)?.[1];
    const option = key === undefined ? undefined : spec?.options.find((o) => o.name === key);
    if (key === undefined || !option) return null;
    const value = (sent['options'] as Record<string, unknown> | undefined)?.[key];
    const empty = value === undefined || value === null || value === '' || (Array.isArray(value) && value.length === 0);
    return { label: optionWords(key, t, trigger.kind), message: empty ? t(NEEDS[option.type] ?? 'automation.trigger.needs.choose') : problem.message };
  };
  if (changing && !readOnly) {
    return (
      <TriggerPicker
        kinds={kinds}
        onClose={() => setChanging(false)}
        onChoose={(pick) => {
          setChanging(false);
          const next: Trigger = { ...trigger, kind: pick.kind, options: pick.options, filter: keepsFilter(trigger, pick, spec) ? trigger.filter : null };
          const lostOption = Object.entries(trigger.options).some(([key, value]) => filled(value) && JSON.stringify(pick.options[key]) !== JSON.stringify(value));
          const lostFilter = next.filter === null && (segmentsOf(trigger.filter)?.segments.length ?? 1) > 0;
          if (!lostOption && !lostFilter) onChange(next);
          else void confirm.ask(changeQuestion(definition ?? { format: 1, triggers: [], steps: [], settings: {} }, t('automation.confirm.trigger.title'), [], t, format.list)).then((yes) => (yes ? onChange(next) : undefined));
        }}
      />
    );
  }
  return (
    <PanelFrame title={name} icon={triggerIcon(trigger)} onClose={onClose} testId="trigger-panel">
      {confirm.dialog}
      <div className="flex flex-col gap-3" onBlur={onLeave}>
        {refusal ? <RefusalNotice refusal={refusal} finish="automation.trigger.finish" words={words} /> : null}
        {!refusal && problem ? <Notice tone="warning" title={t('automation.panel.problem')} description={problem} /> : null}
        <Field label={t('automation.trigger.kind')}>
          {(id) => (
            <div className="flex items-center gap-2">
              <Input id={id} readOnly value={name} />
              {!readOnly ? (
                <Button size="sm" variant="secondary" onClick={() => setChanging(true)} data-testid="trigger-change">
                  {t('automation.trigger.change')}
                </Button>
              ) : null}
            </div>
          )}
        </Field>
        <Field label={t('automation.trigger.name')}>
          {(id) => (
            <Input
              id={id}
              value={shownName}
              placeholder={name}
              maxLength={100}
              readOnly={readOnly}
              data-testid="trigger-name"
              onChange={(e) => {
                setTyped(e.target.value);
                const next: Trigger = { ...trigger, name: e.target.value.trim() };
                if (next.name === '') delete next.name;
                onChange(next, true);
              }}
            />
          )}
        </Field>
        {spec?.options.map((option) => (
          <OptionField
            key={option.name}
            option={option}
            trigger={trigger}
            value={trigger.options[option.name]}
            readOnly={readOnly}
            onChange={(v, soon = true) => {
              const options = { ...trigger.options };
              if (v === undefined || v === '') delete options[option.name];
              else options[option.name] = v;
              if (option.name === 'pipelineId' && v !== trigger.options['pipelineId']) delete options['stageId'];
              onChange({ ...trigger, options }, soon);
            }}
          />
        ))}
        {trigger.kind === 'schedule' ? <RunsOnce trigger={trigger} definition={definition} publishedAt={publishedAt} /> : null}
        {trigger.kind === 'inbound-webhook' ? <WebhookAddress trigger={trigger} readOnly={readOnly} /> : null}
        {spec ? <TriggerFilters trigger={trigger} definition={definition} readOnly={readOnly} onChange={(filter, soon) => onChange({ ...trigger, filter }, soon)} /> : null}
      </div>
      {!readOnly && trigger.kind ? (
        <Button variant="danger" onClick={onDelete} className="self-start" data-testid="delete-trigger">
          <Icon icon={Trash2} size="sm" />
          {t('automation.trigger.delete')}
        </Button>
      ) : null}
    </PanelFrame>
  );
}
