// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Notice } from '@mados/ui';
import { addDays, dateOf, instantAt, isLocalDate } from '@mados/shared/local-time';
import { Copy, Plus, RefreshCw, Trash2 } from 'lucide-react';
import { useEffect, useId, useMemo, useState } from 'react';
import { useParams } from '@tanstack/react-router';
import { zoneCity } from '../../../shared/zone-picker.tsx';
import { useWorkflowZone } from '../merge-values.tsx';
import { useApi, useToolQuery } from '../../../api/api-context.tsx';
import { errorOf } from '../../../api/tools.ts';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { TriggerPicker, type TriggerPick } from '../picker-panel.tsx';
import { clockWords } from '../summaries.ts';
import { AGENT_TOOL, takesSupabaseRows, triggerChoiceOf, triggerIcon } from '../steps.ts';
import type { Definition, Trigger, TriggerKind } from '../types.ts';
import type { Held } from '../use-draft.ts';
import { filterOf, SegmentsEditor, segmentsOf, triggerRecordKind, useConditionFields } from './conditions.tsx';
import { SecretOnce } from '../../../account/parts.tsx';
import { CopyLine } from '../../../marketing/common.tsx';
import { changeQuestion, filled, useConfirm } from '../confirm.tsx';
import { Choice, Field, Section, str } from './fields.tsx';
import { PanelFrame, RefusalNotice, type ProblemWords } from './frame.tsx';
import { OptionField, optionWords, useArrived } from './trigger-options.tsx';

export interface TriggerPanelProps {
  trigger: Trigger;
  kinds: readonly TriggerKind[];
  onChange: (trigger: Trigger, soon?: boolean) => void;
  onLeave: () => void;
  onDelete: () => void;
  onClose: () => void;
  refusal: Held | null;
  problem: string | null;
  warning: string | null;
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
  const { zone } = useWorkflowZone(definition);
  const at = str(trigger.options['at']).slice(0, 5);
  if (trigger.options['every'] !== 'once' || !/^\d{2}:\d{2}$/.test(at)) return null;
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
  const day = new Intl.DateTimeFormat(format.dateLocale, { weekday: 'long', day: 'numeric', month: 'long', timeZone: zone }).format(when);
  const time = clockWords(format.dateLocale, prefs.hourCycle, format.list).time(at);
  const city = zoneCity(zone);
  const key = when <= now ? 'automation.schedule.onceRan' : publishedAt === null ? 'automation.schedule.onceDraft' : 'automation.schedule.onceLive';
  return (
    <p className="text-small text-text-secondary" data-testid="schedule-runs-once">
      {t(key, { date: day, time, zone: city })}
    </p>
  );
}

const SENDERS = ['anyone', 'header', 'signed'] as const;
const FIRST_HEADER = 'x-webhook-secret';

function WebhookSenders({ trigger, readOnly, onChange }: { trigger: Trigger; readOnly: boolean; onChange: (options: Record<string, unknown>, soon: boolean) => void }) {
  const { t } = useApp();
  const { secretHeader: header, ...rest } = trigger.options;
  const sender = rest['requireSignature'] === true ? 'signed' : header == null ? 'anyone' : 'header';
  return (
    <>
      <Choice
        label={t('automation.trigger.option.requireSignature')}
        value={sender}
        options={SENDERS}
        disabled={readOnly}
        words={(v) => t(`automation.trigger.sender.${v}`)}
        onChange={(v) => onChange({ ...rest, requireSignature: v === 'signed', ...(v === 'header' ? { secretHeader: FIRST_HEADER } : {}) }, false)}
      />
      {sender === 'header' ? (
        <Field label={t('automation.trigger.option.secretHeader')}>
          {(id) => <Input id={id} value={str(header)} readOnly={readOnly} className="font-mono text-mono-small" data-testid="trigger-option-secretHeader" onChange={(e) => onChange({ ...trigger.options, secretHeader: e.target.value.trim() }, true)} />}
        </Field>
      ) : null}
    </>
  );
}

const SUPABASE_ROW = `{
  "type": "INSERT",
  "table": "users",
  "record": {
    "id": 42,
    "email": "ada@example.com",
    "phone": "+14155550123"
  }
}`;

function Labelled({ label, value, testId }: { label: string; value: string; testId: string }) {
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <span className="text-caption text-text-muted">{label}</span>
      <CopyLine value={value} testId={testId} />
    </div>
  );
}

function Arrival({ waiting, arrived }: { waiting: boolean; arrived: boolean }) {
  const { t } = useApp();
  return (
    <>
      {waiting ? <p className="text-small text-text-secondary" data-testid="webhook-waiting">{t('automation.trigger.webhook.waiting')}</p> : null}
      {arrived ? <p className="text-small text-text-secondary" data-testid="webhook-arrived">{t('automation.trigger.webhook.arrived')}</p> : null}
    </>
  );
}

function HeaderWebhook({ trigger, readOnly }: { trigger: Trigger; readOnly: boolean }) {
  const { t } = useApp();
  const { workflowId, hook, made, url, waiting, arrived, problem, rotate } = useWebhookAddress(trigger, readOnly);
  const supabase = takesSupabaseRows(trigger);
  const steps = [
    ...(supabase ? [{ words: t('automation.trigger.supabase.open') }, { words: t('automation.trigger.supabase.table') }] : []),
    { words: t(supabase ? 'automation.trigger.supabase.url' : 'automation.trigger.webhook.sendTo'), parts: url ? <Labelled label={t('automation.trigger.webhook.url')} value={url} testId="webhook-url" /> : null },
    {
      words: t(supabase ? 'automation.trigger.supabase.header' : 'automation.trigger.webhook.sendHeader'),
      parts: (
        <>
          <Labelled label={t('automation.trigger.option.secretHeader')} value={made?.header ?? str(trigger.options['secretHeader'])} testId="webhook-header" />
          {made?.secret ? <SecretOnce title={t('automation.trigger.webhook.headerValue')} value={made.secret} testId="webhook-secret" /> : <p className="text-small text-text-secondary">{t('automation.trigger.webhook.valueShown')}</p>}
        </>
      ),
    },
  ];
  return (
    <Section title={t(supabase ? 'automation.trigger.supabase.title' : 'automation.trigger.webhook.title')} testId="webhook-address">
      {url ? (
        <ol className="flex list-none flex-col gap-3">
          {steps.map((step, i) => (
            <li key={step.words} className="flex min-w-0 flex-col gap-2 text-small text-text">
              <span>{`${i + 1}. ${step.words}`}</span>
              {step.parts}
            </li>
          ))}
        </ol>
      ) : (
        <p className="text-small text-text-secondary">{t(hook ? 'automation.trigger.webhook.makeFirst' : 'automation.trigger.webhook.notYet')}</p>
      )}
      <Arrival waiting={waiting} arrived={arrived} />
      {!readOnly && workflowId && (hook || made) ? (
        <Button size="sm" variant={url ? 'secondary' : 'primary'} className="self-start" onClick={() => void rotate()} data-testid="webhook-rotate">
          <Icon icon={RefreshCw} size="sm" />
          {t(url ? 'automation.trigger.webhook.rotate' : 'automation.trigger.webhook.make')}
        </Button>
      ) : null}
      {problem ? <Notice tone="danger" title={t('automation.trigger.webhook.failed')} description={problem} /> : null}
      {supabase ? (
        <div className="flex flex-col gap-1">
          <p className="text-small text-text-secondary">{t('automation.trigger.supabase.sample')}</p>
          <pre dir="ltr" className="overflow-x-auto rounded-md border border-border bg-surface-subtle p-2 font-mono text-mono-small text-text">{SUPABASE_ROW}</pre>
        </div>
      ) : null}
    </Section>
  );
}

function useWebhookAddress(trigger: Trigger, readOnly: boolean) {
  const api = useApi();
  const { workflowId } = useParams({ strict: false });
  const workflow = useToolQuery('workflows.get', workflowId ? { id: workflowId } : null).data;
  const hook = workflow?.inboundWebhooks.find((h) => h.triggerId === trigger.id);
  const [made, setMade] = useState<{ url: string; secret: string | null; header: string | null } | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const url = made?.url ?? hook?.url ?? null;
  const arrived = useArrived(trigger).length > 0;
  const waiting = url !== null && !arrived && !readOnly;
  useEffect(() => {
    if (!waiting) return undefined;
    const timer = window.setInterval(() => api.cache.invalidate('workflows.get'), 3000);
    return () => window.clearInterval(timer);
  }, [waiting, api]);
  const rotate = async () => {
    if (!workflowId) return;
    setProblem(null);
    try {
      setMade(await api.call('workflows.inbound-webhooks.rotate', { workflowId, triggerId: trigger.id }));
      api.cache.invalidate('workflows.get');
      api.cache.invalidate('workflows.validate');
    } catch (caught) {
      setProblem(errorOf(caught).message);
    }
  };
  return { workflowId, hook, made, url, waiting, arrived, problem, rotate };
}

function WebhookAddress({ trigger, readOnly }: { trigger: Trigger; readOnly: boolean }) {
  const { t } = useApp();
  const { workflowId, made, url, waiting, arrived, problem, rotate } = useWebhookAddress(trigger, readOnly);
  const [copied, setCopied] = useState(false);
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
      <Arrival waiting={waiting} arrived={arrived} />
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

export function TriggerPanel({ trigger, kinds, onChange, onLeave, onDelete, onClose, refusal, problem, warning, readOnly, definition, publishedAt = null }: TriggerPanelProps) {
  const { t, format } = useApp();
  const confirm = useConfirm();
  const [changing, setChanging] = useState(false);
  const [typed, setTyped] = useState(trigger.name ?? '');
  const shownName = typed.trim() === (trigger.name ?? '') ? typed : (trigger.name ?? '');
  const spec = kinds.find((k) => k.kind === trigger.kind);
  const choice = triggerChoiceOf(trigger);
  const header = trigger.options['secretHeader'] != null;
  const name = choice ? t(choice.label) : (spec?.description ?? trigger.kind);
  const words: ProblemWords = (problem, sent) => {
    const key = /^options\.([^.]+)$/.exec(problem.path)?.[1];
    const option = key === undefined ? undefined : spec?.options.find((o) => o.name === key);
    if (key === undefined || !option) return null;
    const value = (sent['options'] as Record<string, unknown> | undefined)?.[key];
    const empty = value === undefined || value === null || value === '' || (Array.isArray(value) && value.length === 0);
    const needs = trigger.kind === 'schedule' && key === 'smartListId' ? 'automation.trigger.needs.who' : NEEDS[option.type];
    return { label: optionWords(key, t, trigger.kind), message: empty ? t(needs ?? 'automation.trigger.needs.choose') : problem.message };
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
        {!refusal && !problem && warning ? <Notice title={t('automation.editor.warnings')} description={warning} data-testid="trigger-warning" /> : null}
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
        {trigger.kind === AGENT_TOOL ? null : (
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
        )}
        {header ? <HeaderWebhook trigger={trigger} readOnly={readOnly} /> : trigger.kind === 'inbound-webhook' ? <WebhookAddress trigger={trigger} readOnly={readOnly} /> : null}
        {spec?.options.filter((option) => option.name !== 'secretHeader').map((option) => option.name === 'requireSignature' ? (
          <WebhookSenders key={option.name} trigger={trigger} readOnly={readOnly} onChange={(options, soon) => onChange({ ...trigger, options }, soon)} />
        ) : (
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
              if (option.name === 'channelAccountId' && trigger.kind === 'lead-form.submitted' && v !== trigger.options['channelAccountId']) delete options['formId'];
              if (option.name === 'kind' && v !== trigger.options['kind']) delete options['field'];
              onChange({ ...trigger, options }, soon);
            }}
          />
        ))}
        {trigger.kind === 'schedule' ? <RunsOnce trigger={trigger} definition={definition} publishedAt={publishedAt} /> : null}
        {spec && trigger.kind !== AGENT_TOOL ? <TriggerFilters trigger={trigger} definition={definition} readOnly={readOnly} onChange={(filter, soon) => onChange({ ...trigger, filter }, soon)} /> : null}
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
