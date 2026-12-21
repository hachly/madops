// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Checkbox, Combobox, Input, Label, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch } from '@mados/ui';
import { useEffect, useId, useState, type ReactNode } from 'react';
import { useToolQuery } from '../../../api/api-context.tsx';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey, Translate } from '../../../i18n/translator.ts';
import { plainKey } from '../../../records/field-label.ts';
import { companyKind, contactKind, opportunityKind } from '../../../records/kinds.ts';
import { allFields } from '../../../records/values.tsx';
import { PersonPicker } from '../../../shared/people.tsx';
import { PipelinePicker, StagePicker } from '../../../shared/pipeline-picker.tsx';
import { TagPicker } from '../../../shared/tag-picker.tsx';
import type { Trigger, TriggerKind } from '../types.ts';
import { Field, obj, str } from './fields.tsx';
import { useNewPipeline } from './create-in-place.tsx';

type Option = TriggerKind['options'][number];

const VALUES: Readonly<Record<string, readonly string[]>> = {
  'ticket-status': ['open', 'waiting', 'solved', 'closed'],
  'ticket-priority': ['low', 'normal', 'high', 'urgent'],
  'sla-target': ['response', 'resolution'],
  'booking-item': ['appointment', 'service', 'rental'],
  'call-type': ['human', 'ai'],
  'handoff-outcome': ['person', 'waiting', 'agent', 'ticket'],
  direction: ['inbound', 'outbound'],
  'call-outcome': ['answered', 'missed', 'voicemail', 'busy', 'failed', 'blocked'],
  'opportunity-status': ['open', 'won', 'lost', 'abandoned'],
  'record-kind': ['contact', 'company', 'opportunity'],
  side: ['from', 'to'],
  'subscription-change': ['created', 'ended', 'unpaid', 'recovered', 'moved'],
  'email-event': ['delivered', 'bounced', 'complained'],
  'invoice-change': ['sent', 'partly-paid', 'overdue', 'voided', 'viewed'],
  'estimate-change': ['sent', 'viewed', 'accepted', 'declined'],
  'score-crossing': ['above', 'below'],
  'prospect-source': ['manual', 'provider'],
};
const CHANNELS = ['sms', 'mms', 'email', 'call', 'whatsapp', 'facebook', 'instagram', 'telegram', 'tiktok', 'live-chat', 'social-comment'] as const;
const SCHEDULES = ['once', 'daily', 'weekly', 'monthly'] as const;
const WEEKDAYS = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'] as const;
const MATCHES = ['contains', 'exact', 'starts-with', 'not-contains'] as const;
const ANY = '\u0000any';
const OPPORTUNITY_LOGGED: Readonly<Record<string, string>> = {
  name: 'name',
  pipelineId: 'pipelineId',
  stageId: 'stageId',
  status: 'status',
  value: 'amountMicros',
  expectedCloseDate: 'expectedCloseDate',
  closedOn: 'closedOn',
  lostReason: 'lostReason',
  source: 'source',
  probability: 'probability',
};

function NamedSelect({ id, label, value, items, onChange, readOnly, required }: { id: string; label: string; value: string; items: readonly { id: string; name: string }[]; onChange: (v: string | undefined) => void; readOnly: boolean; required: boolean }) {
  const { t } = useApp();
  const known = items.some((i) => i.id === value);
  return (
    <Select value={value || (required ? '' : ANY)} disabled={readOnly} onValueChange={(v) => onChange(v === ANY ? undefined : v)}>
      <SelectTrigger id={id} aria-label={label}>
        <SelectValue placeholder={t('automation.trigger.pick')} />
      </SelectTrigger>
      <SelectContent>
        {required ? null : <SelectItem value={ANY}>{t('automation.trigger.any')}</SelectItem>}
        {value && !known ? <SelectItem value={value}>{t('automation.trigger.gone')}</SelectItem> : null}
        {items.map((i) => (
          <SelectItem key={i.id} value={i.id}>
            {i.name}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

function useNamed(name: string, kind: string, options: Record<string, unknown>): { id: string; name: string }[] | null {
  const site = name === 'formId' && kind !== 'lead-form.submitted' ? 'form' : name === 'surveyId' ? 'survey' : name === 'quizId' ? 'quiz' : null;
  const projects = useToolQuery('sites.projects.list', site ? { type: site, limit: 200 } : null).data?.projects;
  const calendars = useToolQuery('calendars.list', name === 'calendarId' ? {} : null).data?.calendars;
  const emails = useToolQuery('email-templates.list', name === 'templateId' && kind.startsWith('email.') ? { limit: 200 } : null).data?.templates;
  const products = useToolQuery('payments.products.list', name === 'productId' ? { limit: 200 } : null).data?.products;
  const lists = useToolQuery('records.smart-lists.list', name === 'smartListId' ? { kind: 'contact' } : null).data?.smartLists;
  const channel = str(options['channel']);
  const accounts = useToolQuery('channel-accounts.list', name === 'channelAccountId' && kind !== 'lead-form.submitted' ? (channel ? { channel } : {}) : null).data?.channelAccounts;
  const links = useToolQuery('links.list', name === 'linkId' ? { kind: 'trigger', limit: 200 } : null).data?.links;
  const offers = useToolQuery('memberships.offers.list', name === 'offerId' ? {} : null).data?.offers;
  const courses = useToolQuery('memberships.courses.list', name === 'courseId' || name === 'moduleId' || name === 'lessonId' ? {} : null).data?.courses;
  const labels = useToolQuery('records.link-labels.list', name === 'labelId' ? {} : null).data?.labels;
  const agents = useToolQuery('live-ai-agents.list', name === 'agentId' ? { limit: 200 } : null).data?.agents;
  const apps = useToolQuery('apps.list', name === 'appId' ? {} : null).data;
  const groups = useToolQuery('memberships.communities.list', name === 'groupId' || name === 'channelId' ? {} : null).data?.communities;
  const programs = useToolQuery('affiliate-programs.list', name === 'programId' && kind.startsWith('affiliate.') ? {} : null).data?.programs;
  const certificates = useToolQuery('memberships.certificates.templates.list', name === 'templateId' && kind === 'certificate.issued' ? {} : null).data?.templates;
  const badges = useToolQuery('memberships.badges.list', name === 'badgeId' ? {} : null).data?.badges;
  const sources = useToolQuery('review-sources.list', name === 'sourceId' && kind === 'review.received' ? {} : null).data?.sources;
  const adAccounts = useToolQuery('ad-accounts.list', name === 'channelAccountId' && kind === 'lead-form.submitted' ? {} : null).data?.adAccounts;
  const documents = useToolQuery('payments.documents.templates.list', name === 'templateId' && kind.startsWith('document.') ? {} : null).data?.templates;
  const menus = useToolQuery('ivr.list', name === 'ivrId' ? { limit: 100 } : null).data?.menus;
  if (site) return (projects ?? []).flatMap((p) => (p.formId === null ? [] : [{ id: p.formId, name: p.name }]));
  if (name === 'calendarId') return calendars ?? [];
  if (name === 'templateId' && kind.startsWith('email.')) return emails ?? [];
  if (name === 'productId') return products ?? [];
  if (name === 'smartListId') return lists ?? [];
  if (name === 'channelAccountId' && kind === 'lead-form.submitted') return (adAccounts ?? []).map((a) => ({ id: a.id, name: `${a.name} (${a.networkLabel})` }));
  if (name === 'templateId' && kind.startsWith('document.')) return (documents ?? []).map((d) => ({ id: d.id, name: d.title }));
  if (name === 'ivrId') return menus ?? [];
  if (name === 'channelAccountId') return (accounts ?? []).map((a) => ({ id: a.id, name: a.address ? `${a.displayName ?? a.name} (${a.address})` : (a.displayName ?? a.name) }));
  if (name === 'linkId') return links ?? [];
  if (name === 'offerId') return offers ?? [];
  if (name === 'courseId') return courses ?? [];
  if (name === 'moduleId' || name === 'lessonId') return courseParts(courses ?? [], name === 'moduleId' ? 'module' : 'lesson', str(options['courseId']));
  if (name === 'labelId') return labels ?? [];
  if (name === 'agentId') return agents ?? [];
  if (name === 'appId') return appsOf(apps);
  if (name === 'channelId') {
    const groupId = str(options['groupId']);
    return (groups ?? []).filter((g) => !groupId || g.id === groupId).flatMap((g) => g.channels.filter((c) => c.kind === 'private').map((c) => ({ id: c.id, name: `${g.name}: ${c.name}` })));
  }
  if (name === 'groupId') return groups ?? [];
  if (name === 'templateId' && kind === 'certificate.issued') return certificates ?? [];
  if (name === 'badgeId') return badges ?? [];
  if (name === 'programId' && kind.startsWith('affiliate.')) return programs ?? [];
  if (name === 'sourceId' && kind === 'review.received') return (sources ?? []).map((src) => ({ id: src.id, name: src.name ? `${src.siteLabel}: ${src.name}` : src.siteLabel }));
  return null;
}

function courseParts(courses: readonly { id: string; name: string; modules: readonly { id: string; name: string; lessons: readonly { id: string; name: string }[] }[] }[], part: 'module' | 'lesson', courseId: string): { id: string; name: string }[] {
  return courses
    .filter((c) => !courseId || c.id === courseId)
    .flatMap((c) => c.modules.flatMap((m) => (part === 'module' ? [{ id: m.id, name: `${c.name}: ${m.name}` }] : m.lessons.map((l) => ({ id: l.id, name: `${c.name}: ${l.name}` })))));
}

function appsOf(data: unknown): { id: string; name: string }[] {
  const list = obj(data)['apps'];
  if (!Array.isArray(list)) return [];
  return list.flatMap((a) => {
    const app = obj(a);
    return typeof app['id'] === 'string' ? [{ id: app['id'], name: str(app['name']) || app['id'] }] : [];
  });
}

function useDateFields(on: boolean) {
  const { t } = useApp();
  const custom = useToolQuery('custom-fields.list', on ? { kind: 'contact' } : null).data?.fields ?? [];
  return [{ id: 'dateOfBirth', name: t('automation.panel.wait.birthday') }, ...custom.filter((f) => f.type === 'date').map((f) => ({ id: f.key, name: f.name }))];
}

export const optionWords = (name: string, t: Translate, kind = ''): string =>
  (kind ? t(`automation.trigger.option.${kind}.${name}` as MessageKey) : '') || t(`automation.trigger.option.${name}` as MessageKey) || plainKey(name);

const MAPPING_WORDS = {
  email: { label: 'automation.trigger.mapping.email', example: 'automation.trigger.mapping.emailExample' },
  phone: { label: 'automation.trigger.mapping.phone', example: 'automation.trigger.mapping.phoneExample' },
} as const satisfies Record<'email' | 'phone', Record<'label' | 'example', MessageKey>>;

export function OptionField({ option, trigger, value, onChange, readOnly }: { option: Option; trigger: Trigger; value: unknown; onChange: (v: unknown, soon?: boolean) => void; readOnly: boolean }) {
  const { t } = useApp();
  const fieldId = useId();
  const newPipeline = useNewPipeline((v) => onChange(v, false));
  const website = trigger.kind === 'website.event' && (option.name === 'event' || option.name === 'url');
  const words = website ? t(`automation.trigger.option.website.${option.name}` as MessageKey) : optionWords(option.name, t, trigger.kind);
  const seenNames = useToolQuery('sites.tracking.events.list', website && option.name === 'event' ? { limit: 100 } : null).data?.events;
  const required = option.required || (trigger.kind === 'schedule' && option.name === 'date');
  const label = `${words}${required ? ' *' : ''}`;
  const text = str(value);
  const set = (v: unknown) => onChange(v, false);
  const named = useNamed(option.type === 'id' ? option.name : '', trigger.kind, trigger.options);
  const dates = useDateFields(option.type === 'date-field');
  const fieldKind = str(trigger.options['kind']) === 'opportunity' ? 'opportunity' : str(trigger.options['kind']) === 'company' ? 'company' : 'contact';
  const custom = useToolQuery('custom-fields.list', option.type === 'field' ? { kind: fieldKind } : null).data?.fields;
  const statuses = useToolQuery('calendars.statuses.list', option.type === 'appointment-status' ? {} : null).data?.statuses;

  if (trigger.kind === 'website.event' && option.name === 'includeUnverified') {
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
  if (option.type === 'id' && named !== null) {
    return row((id) =>
      named.length > 12 ? (
        <Combobox
          id={id}
          options={named.map((n) => ({ id: n.id, label: n.name }))}
          value={text || null}
          {...(text && !named.some((n) => n.id === text) ? { valueLabel: t('automation.trigger.gone') } : {})}
          disabled={readOnly}
          onValueChange={(v) => set(v ?? undefined)}
          text={{ label: words, placeholder: t('automation.trigger.pick'), search: t('automation.trigger.pickSearch'), empty: t('automation.trigger.pickNone', { thing: words }), ...(option.required ? {} : { clear: t('automation.trigger.clear') }) }}
        />
      ) : (
        <NamedSelect id={id} label={words} value={text} items={named} readOnly={readOnly} required={option.required} onChange={set} />
      ),
    );
  }
  const fixed = option.type === 'appointment-status' ? (statuses ?? []).map((s) => s.name).filter((n) => n !== 'held') : VALUES[option.type];
  if (fixed) {
    return row((id) => (
      <NamedSelect id={id} label={words} value={text} required={option.required} readOnly={readOnly} onChange={set} items={fixed.map((v) => ({ id: v, name: t(`automation.trigger.value.${v}` as MessageKey) || plainKey(v) }))} />
    ));
  }
  if (option.type === 'channel') return row((id) => <NamedSelect id={id} label={words} value={text} required={option.required} readOnly={readOnly} onChange={set} items={CHANNELS.map((c) => ({ id: c, name: t(`conversations.channel.${c}` as MessageKey) }))} />);
  if (option.type === 'schedule') return row((id) => <NamedSelect id={id} label={words} value={text} required readOnly={readOnly} onChange={set} items={SCHEDULES.map((s) => ({ id: s, name: t(`automation.trigger.every.${s}` as MessageKey) }))} />);
  if (option.type === 'date') {
    if (trigger.kind === 'schedule' && trigger.options['every'] !== 'once') return null;
    return row((id) => <Input id={id} type="date" value={text} required={required} readOnly={readOnly} data-testid={`trigger-option-${option.name}`} onChange={(e) => set(e.target.value === '' ? undefined : e.target.value)} />);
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
  if (option.type === 'date-field') return row((id) => <NamedSelect id={id} label={words} value={text} required={option.required} readOnly={readOnly} onChange={set} items={dates} />);
  if (option.type === 'field') {
    const fields = allFields(fieldKind === 'opportunity' ? opportunityKind([]) : fieldKind === 'company' ? companyKind : contactKind, custom ?? []).flatMap((ref) => {
      const label = ref.source === 'standard' ? t(ref.field.label) : ref.field.name;
      if (fieldKind !== 'opportunity' || ref.source === 'custom') return [{ id: ref.field.key, label }];
      const logged = OPPORTUNITY_LOGGED[ref.field.key];
      return logged === undefined ? [] : [{ id: logged, label }];
    });
    return row((id) => (
      <Combobox
        id={id}
        options={fields}
        value={text || null}
        valueLabel={text}
        disabled={readOnly}
        onValueChange={(v) => set(v ?? undefined)}
        text={{ label: words, placeholder: t('automation.panel.cond.pickField'), search: t('automation.panel.cond.searchFields'), empty: t('automation.panel.cond.noFields') }}
      />
    ));
  }
  if (option.type === 'mapping') {
    const mapping = obj(value);
    const write = (field: 'email' | 'phone', path: string) => {
      const next: Record<string, unknown> = { ...mapping, [field]: path.trim() };
      if (path.trim() === '') delete next[field];
      onChange(next, true);
    };
    return (
      <fieldset className="flex flex-col gap-2" data-testid="webhook-mapping">
        <legend className="text-small-medium text-text">{label}</legend>
        <div className="flex flex-col gap-2">
          {(['email', 'phone'] as const).map((field) => (
            <Field key={field} label={t(MAPPING_WORDS[field].label)}>
              {(id) => <Input id={id} value={str(mapping[field])} placeholder={t(MAPPING_WORDS[field].example)} readOnly={readOnly} onChange={(e) => write(field, e.target.value)} />}
            </Field>
          ))}
        </div>
      </fieldset>
    );
  }
  if (option.type === 'list') {
    const list = Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : [];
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
        {(id) => <Input id={id} value={text} placeholder={t('automation.trigger.anyLeadFormShort')} readOnly={readOnly} data-testid="trigger-option-formId" onChange={(e) => onChange(e.target.value.trim() === '' ? undefined : e.target.value.trim())} />}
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
