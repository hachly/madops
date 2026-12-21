// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch } from '@mados/ui';
import { Gauge, Plus, Trash2 } from 'lucide-react';
import { useEffect, useState, type ReactNode } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import type { ToolInput, ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { CalendarPicker } from '../shared/calendar-picker.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from './access.tsx';
import { SettingsSection } from './section.tsx';

type SavedRule = ToolOutput<'contacts.engagement-score.rules.get'>['rules'][number];
type RuleInput = ToolInput<'contacts.engagement-score.rules.set'>['rules'][number];
type ScoreEvent = SavedRule['event'];
type MessageChannel = NonNullable<SavedRule['channel']>;

const EVENTS: readonly ScoreEvent[] = ['email-opened', 'email-clicked', 'form-submitted', 'appointment-booked', 'page-visited', 'payment-received', 'message-received'];
const CHANNELS: readonly MessageChannel[] = ['sms', 'email', 'whatsapp', 'facebook', 'instagram', 'telegram', 'tiktok', 'live-chat'];
const NARROWED_BY: Readonly<Record<ScoreEvent, 'formId' | 'calendarId' | 'templateId' | 'path' | 'channel' | null>> = {
  'email-opened': null,
  'email-clicked': 'templateId',
  'form-submitted': 'formId',
  'appointment-booked': 'calendarId',
  'page-visited': 'path',
  'payment-received': null,
  'message-received': 'channel',
};
const ANY = '\u0000any';

interface Draft {
  key: string;
  id?: string;
  event: ScoreEvent;
  points: string;
  narrow: string;
  capped: boolean;
  capPoints: string;
  capDays: string;
}

let drafted = 0;
const nextKey = () => `rule-${++drafted}`;

function draftOf(rule: SavedRule): Draft {
  const by = NARROWED_BY[rule.event];
  return {
    key: rule.id,
    id: rule.id,
    event: rule.event,
    points: String(rule.points),
    narrow: by === null ? '' : (rule[by] ?? ''),
    capped: rule.cap !== null,
    capPoints: rule.cap ? String(rule.cap.points) : '',
    capDays: rule.cap?.days ? String(rule.cap.days) : '',
  };
}

const numberOf = (text: string): number => (/^-?\d+$/.test(text.trim()) ? Number(text.trim()) : (text as unknown as number));

function inputOf(draft: Draft): RuleInput {
  const by = NARROWED_BY[draft.event];
  const narrow = draft.narrow.trim();
  return {
    ...(draft.id === undefined ? {} : { id: draft.id }),
    event: draft.event,
    points: numberOf(draft.points),
    ...(by !== null && narrow !== '' ? { [by]: by === 'channel' ? (narrow as MessageChannel) : narrow } : {}),
    cap: draft.capped ? { points: numberOf(draft.capPoints), days: draft.capDays.trim() === '' ? null : numberOf(draft.capDays) } : null,
  };
}

export function EngagementScoreSection() {
  const { t } = useApp();
  const query = useToolQuery('contacts.engagement-score.rules.get', {});
  const { refused } = useSettingsAccess();
  const { change } = useSettingsChange();
  const saved = query.data?.rules;
  const savedKey = JSON.stringify(saved ?? null);
  const [draft, setDraft] = useState<Draft[] | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const readOnly = refused !== null;

  useEffect(() => {
    if (saved) setDraft(saved.map(draftOf));
  }, [savedKey]);

  const changed = draft !== null && saved !== undefined && JSON.stringify(draft.map(inputOf)) !== JSON.stringify(saved.map(draftOf).map(inputOf));
  const update = (key: string, next: Partial<Draft>) => setDraft((all) => (all ? all.map((d) => (d.key === key ? { ...d, ...next } : d)) : all));
  const add = () => setDraft((all) => [...(all ?? []), { key: nextKey(), event: 'email-opened', points: '1', narrow: '', capped: false, capPoints: '', capDays: '' }]);
  const remove = (key: string) => setDraft((all) => (all ? all.filter((d) => d.key !== key) : all));

  const save = async () => {
    if (!draft) return;
    setBusy(true);
    setError(null);
    await change({
      tool: 'contacts.engagement-score.rules.set',
      input: { rules: draft.map(inputOf) },
      manage: true,
      done: () => t('settings.engagementScore.saved'),
      refresh: ['contacts.engagement-score.rules.get'],
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
  };

  const shown = draft?.flatMap((_, i) => [`rules.${i}.points`, `rules.${i}.cap.points`, `rules.${i}.cap.days`]) ?? [];
  const beyond = error?.beyond(...shown) ?? null;
  const addButton = (
    <Button variant="secondary" size="sm" disabled={readOnly || draft === null} onClick={add} data-testid="score-rule-add">
      <Plus aria-hidden />
      {t('settings.engagementScore.addRule')}
    </Button>
  );

  return (
    <SettingsSection width="form" data-testid="settings-engagement-score">
      <SectionHeader
        title={t('settings.section.engagement-score')}
        actions={
          <>
            {addButton}
            <Button variant="primary" size="sm" disabled={readOnly || !changed || busy} onClick={() => void save()} data-testid="score-rules-save">
              {t('crm.save')}
            </Button>
          </>
        }
      />
      <ReadOnlyNotice />
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      {beyond ? <Notice tone="danger" title={t('settings.refusedTitle')} description={beyond} /> : null}
      {draft === null ? (
        query.error ? null : <Skeleton className="h-32 w-full" />
      ) : draft.length === 0 ? (
        <EmptyState icon={Gauge} title={t('settings.engagementScore.empty.title')} action={addButton} data-testid="score-rules-empty" />
      ) : (
        <ol className="flex flex-col gap-3" aria-label={t('settings.engagementScore.rules')}>
          {draft.map((rule, i) => (
            <RuleRow key={rule.key} rule={rule} index={i} readOnly={readOnly} error={error} onChange={(next) => update(rule.key, next)} onRemove={() => remove(rule.key)} />
          ))}
        </ol>
      )}
    </SettingsSection>
  );
}

function RuleRow({ rule, index, readOnly, error, onChange, onRemove }: { rule: Draft; index: number; readOnly: boolean; error: ToolCallError | null; onChange: (next: Partial<Draft>) => void; onRemove: () => void }) {
  const { t } = useApp();
  const id = (part: string) => `score-rule-${rule.key}-${part}`;
  const by = NARROWED_BY[rule.event];
  const fieldError = (path: string) => error?.fieldMessage(`rules.${index}.${path}`) ?? null;
  return (
    <li className="flex flex-col gap-4 rounded-md border border-border bg-surface p-4" data-testid="score-rule">
      <div className="flex items-center justify-between gap-2">
        <span className="text-body-medium text-text">{t('settings.engagementScore.rule', { n: index + 1 })}</span>
        <Button variant="ghost" size="sm" disabled={readOnly} onClick={onRemove} aria-label={t('settings.engagementScore.remove', { n: index + 1 })} data-testid="score-rule-remove">
          <Trash2 aria-hidden />
        </Button>
      </div>
      <div className="grid gap-4 sm:grid-cols-2">
        <Labelled id={id('event')} label={t('settings.engagementScore.event')}>
          <Select value={rule.event} disabled={readOnly} onValueChange={(value) => onChange({ event: value as ScoreEvent, narrow: '' })}>
            <SelectTrigger id={id('event')} data-testid="score-rule-event">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {EVENTS.map((event) => (
                <SelectItem key={event} value={event}>
                  {t(`settings.engagementScore.event.${event}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Labelled>
        {by === null ? null : (
          <Labelled id={id('narrow')} label={t(`settings.engagementScore.narrow.${by}` as MessageKey)} error={fieldError(by)}>
            <Narrower id={id('narrow')} by={by} value={rule.narrow} readOnly={readOnly} onChange={(narrow) => onChange({ narrow })} />
          </Labelled>
        )}
        <Labelled id={id('points')} label={t('settings.engagementScore.points')} error={fieldError('points')}>
          <Input id={id('points')} inputMode="numeric" value={rule.points} disabled={readOnly} onChange={(e) => onChange({ points: e.target.value.replace(/[^0-9-]/g, '').slice(0, 6) })} data-testid="score-rule-points" />
        </Labelled>
      </div>
      <div className="flex flex-col gap-3">
        <label className="flex items-center gap-3 text-body text-text" htmlFor={id('capped')}>
          <Switch id={id('capped')} checked={rule.capped} disabled={readOnly} onCheckedChange={(on) => onChange({ capped: on, ...(on && rule.capPoints === '' ? { capPoints: '10' } : {}) })} data-testid="score-rule-capped" />
          {t('settings.engagementScore.cap')}
        </label>
        {rule.capped ? (
          <div className="grid gap-4 sm:grid-cols-2">
            <Labelled id={id('cap-points')} label={t('settings.engagementScore.capPoints')} error={fieldError('cap.points')}>
              <Input id={id('cap-points')} inputMode="numeric" value={rule.capPoints} disabled={readOnly} onChange={(e) => onChange({ capPoints: e.target.value.replace(/[^0-9]/g, '').slice(0, 7) })} data-testid="score-rule-cap-points" />
            </Labelled>
            <Labelled id={id('cap-days')} label={t('settings.engagementScore.capDays')} error={fieldError('cap.days')}>
              <Input id={id('cap-days')} inputMode="numeric" placeholder={t('settings.engagementScore.capDaysHint')} value={rule.capDays} disabled={readOnly} onChange={(e) => onChange({ capDays: e.target.value.replace(/[^0-9]/g, '').slice(0, 4) })} data-testid="score-rule-cap-days" />
            </Labelled>
          </div>
        ) : null}
      </div>
    </li>
  );
}

function Labelled({ id, label, error, children }: { id: string; label: string; error?: string | null; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-2">
      <label htmlFor={id} className="text-body-medium text-text">
        {label}
      </label>
      {children}
      {error ? (
        <p role="alert" className="text-small text-danger">
          {error}
        </p>
      ) : null}
    </div>
  );
}

function Narrower({ id, by, value, readOnly, onChange }: { id: string; by: 'formId' | 'calendarId' | 'templateId' | 'path' | 'channel'; value: string; readOnly: boolean; onChange: (value: string) => void }) {
  const { t } = useApp();
  const forms = useToolQuery('sites.projects.list', by === 'formId' ? { type: 'form', limit: 200 } : null).data?.projects;
  const templates = useToolQuery('email-templates.list', by === 'templateId' ? { limit: 200 } : null).data?.templates;
  if (by === 'path') {
    return <Input id={id} value={value} placeholder={t('settings.engagementScore.pathExample')} disabled={readOnly} onChange={(e) => onChange(e.target.value.slice(0, 500))} data-testid="score-rule-path" />;
  }
  if (by === 'calendarId') {
    return <CalendarPicker id={id} label={t('settings.engagementScore.narrow.calendarId')} value={value || null} clearable placeholder={t('settings.engagementScore.any')} disabled={readOnly} onChange={(calendarId) => onChange(calendarId ?? '')} />;
  }
  const items =
    by === 'formId'
      ? (forms ?? []).flatMap((p) => (p.formId === null ? [] : [{ id: p.formId, name: p.name }]))
      : by === 'templateId'
        ? (templates ?? []).map((tpl) => ({ id: tpl.id, name: tpl.name }))
        : CHANNELS.map((c) => ({ id: c, name: t(`conversations.channel.${c}` as MessageKey) }));
  const known = value === '' || items.some((i) => i.id === value);
  return (
    <Select value={value || ANY} disabled={readOnly} onValueChange={(v) => onChange(v === ANY ? '' : v)}>
      <SelectTrigger id={id} data-testid="score-rule-narrow">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value={ANY}>{t('settings.engagementScore.any')}</SelectItem>
        {known ? null : <SelectItem value={value}>{t('settings.engagementScore.gone')}</SelectItem>}
        {items.map((item) => (
          <SelectItem key={item.id} value={item.id}>
            {item.name}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
