// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Icon, Input, Notice, Skeleton, Switch, Table, TableBody, TableCell, TableHead, TableHeader } from '@mados/ui';
import { Check, ListChecks, Pencil, Plus, Trash2, X } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsList, SettingsSection } from '../../settings/section.tsx';
import { PRIORITIES, type Priority } from '../../conversations/types.ts';
import { ZonePicker } from '../../shared/zone-picker.tsx';

export interface Outcome {
  id: string;
  name: string;
  deletedAt: string | null;
}

const OUTCOME_READS = ['call-outcomes.list'] as const;

function OutcomeRow({ outcome, readOnly }: { outcome: Outcome; readOnly: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState(outcome.name);
  const save = async () => {
    if (!name.trim() || name.trim() === outcome.name) return setEditing(false);
    const done = await change({ tool: 'call-outcomes.update', input: { id: outcome.id, name: name.trim() }, done: () => t('messaging.outcomes.renamed'), refresh: OUTCOME_READS });
    if (done.ok) setEditing(false);
  };
  return (
    <li className="flex min-h-row items-center gap-2 px-4 py-2" data-testid="call-outcome">
      {editing ? (
        <>
          <Input
            autoFocus
            aria-label={t('messaging.outcomes.name')}
            value={name}
            onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') void save();
              if (e.key === 'Escape') setEditing(false);
            }}
          />
          <Button size="icon-sm" variant="ghost" aria-label={t('records.save')} onClick={() => void save()}>
            <Icon icon={Check} size="sm" />
          </Button>
          <Button size="icon-sm" variant="ghost" aria-label={t('records.cancel')} onClick={() => setEditing(false)}>
            <Icon icon={X} size="sm" />
          </Button>
        </>
      ) : (
        <>
          <span className="min-w-0 flex-1 truncate text-body text-text">{outcome.name}</span>
          <Button size="icon-sm" variant="ghost" aria-label={t('messaging.outcomes.rename')} disabled={readOnly} onClick={() => setEditing(true)}>
            <Icon icon={Pencil} size="sm" />
          </Button>
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label={t('messaging.outcomes.delete')}
            disabled={readOnly}
            onClick={() => void change({ tool: 'call-outcomes.delete', input: { id: outcome.id }, done: () => t('messaging.outcomes.deleted', { name: outcome.name }), refresh: OUTCOME_READS })}
          >
            <Icon icon={Trash2} size="sm" />
          </Button>
        </>
      )}
    </li>
  );
}

export function CallOutcomesSection() {
  const { t } = useApp();
  const { refused } = useSettingsAccess();
  const { change } = useSettingsChange();
  const list = useToolQuery('call-outcomes.list', {});
  const [name, setName] = useState('');
  const readOnly = refused !== null;
  const outcomes = list.data?.outcomes ?? [];
  const add = async () => {
    const done = await change({ tool: 'call-outcomes.create', input: { name: name.trim() }, done: (o) => t('messaging.outcomes.added', { name: o.name }), refresh: OUTCOME_READS });
    if (done.ok) setName('');
  };
  return (
    <SettingsSection width="form" data-testid="settings-call-outcomes">
      <SectionHeader title={t('settings.section.call-outcomes')} />
      <ReadOnlyNotice />
      {list.error ? <ReadError error={list.error} onRetry={() => void list.refresh()} /> : null}
      <SettingsList
        toolbar={
          <>
            <Input
              id="outcome-name"
              className="w-full sm:w-72"
              aria-label={t('messaging.outcomes.name')}
              placeholder={t('messaging.outcomes.placeholder')}
              value={name}
              disabled={readOnly}
              onChange={(e) => setName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && name.trim()) void add();
              }}
              data-testid="outcome-name"
            />
            <Button variant="primary" disabled={readOnly || !name.trim()} onClick={() => void add()} data-testid="outcome-add">
              <Icon icon={Plus} size="sm" />
              {t('messaging.outcomes.add')}
            </Button>
          </>
        }
      >
        {list.loading ? (
          <Skeleton className="m-4 h-16" />
        ) : outcomes.length === 0 ? (
          <EmptyState icon={ListChecks} title={t('messaging.outcomes.none')} />
        ) : (
          <ul className="flex flex-col divide-y divide-border" aria-label={t('settings.section.call-outcomes')}>
            {outcomes.map((o) => (
              <OutcomeRow key={`${o.id}-${o.name}`} outcome={o} readOnly={readOnly} />
            ))}
          </ul>
        )}
      </SettingsList>
    </SettingsSection>
  );
}

type Day = 'mon' | 'tue' | 'wed' | 'thu' | 'fri' | 'sat' | 'sun';
const DAYS: readonly Day[] = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];

interface Window {
  opens: string;
  closes: string;
}

interface SlaPolicy {
  conversationResponseMinutes: number | null;
  conversationDueSoonMinutes: number | null;
  conversationChannelMinutes: Partial<Record<string, number>>;
  countAutomation: boolean;
  countAi: boolean;
  tickets: { priority: Priority; responseMinutes: number; resolutionMinutes: number | null }[];
  hours: { timeZone: string; weekly: { day: Day; windows: Window[] }[]; exceptions: { date: string; windows: Window[] }[] };
  warnMinutes: number;
}

const minutesOf = (text: string): number | null => {
  const n = Number.parseInt(text, 10);
  return Number.isFinite(n) && n > 0 ? n : null;
};
const text = (n: number | null | undefined) => (n === null || n === undefined ? '' : String(n));
const SLA_CHANNELS = ['sms', 'email', 'whatsapp', 'live-chat', 'facebook', 'instagram'] as const;

function SlaForm({ policy, readOnly }: { policy: SlaPolicy; readOnly: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [conversation, setConversation] = useState(text(policy.conversationResponseMinutes));
  const [warn, setWarn] = useState(text(policy.warnMinutes));
  const [dueSoon, setDueSoon] = useState(text(policy.conversationDueSoonMinutes));
  const [byChannel, setByChannel] = useState<Record<string, string>>(() => Object.fromEntries(SLA_CHANNELS.map((c) => [c, text(policy.conversationChannelMinutes[c])])));
  const [countAutomation, setCountAutomation] = useState(policy.countAutomation);
  const [countAi, setCountAi] = useState(policy.countAi);
  const [targets, setTargets] = useState<Record<Priority, { response: string; resolution: string }>>(() =>
    Object.fromEntries(PRIORITIES.map((p) => {
      const found = policy.tickets.find((x) => x.priority === p);
      return [p, { response: text(found?.responseMinutes), resolution: text(found?.resolutionMinutes) }];
    })) as Record<Priority, { response: string; resolution: string }>,
  );
  const [zone, setZone] = useState(policy.hours.timeZone);
  const [week, setWeek] = useState<Record<Day, Window | null>>(() =>
    Object.fromEntries(DAYS.map((d) => [d, policy.hours.weekly.find((w) => w.day === d)?.windows[0] ?? null])) as Record<Day, Window | null>,
  );
  const [problem, setProblem] = useState<string | null>(null);
  const snapshot = JSON.stringify([conversation, warn, dueSoon, byChannel, countAutomation, countAi, targets, zone, week]);
  const [opened] = useState(snapshot);

  const save = async () => {
    setProblem(null);
    const tickets = PRIORITIES.flatMap((priority) => {
      const response = minutesOf(targets[priority].response);
      return response === null ? [] : [{ priority, responseMinutes: response, resolutionMinutes: minutesOf(targets[priority].resolution) }];
    });
    const weekly = DAYS.flatMap((day) => {
      const w = week[day];
      if (!w) return [];
      const rest = policy.hours.weekly.find((x) => x.day === day)?.windows.slice(1) ?? [];
      return [{ day, windows: [w, ...rest] }];
    });
    await change({
      tool: 'sla-policies.set',
      input: {
        conversationResponseMinutes: minutesOf(conversation),
        conversationDueSoonMinutes: minutesOf(dueSoon),
        conversationChannelMinutes: Object.fromEntries(SLA_CHANNELS.flatMap((c) => {
          const m = minutesOf(byChannel[c] ?? '');
          return m === null ? [] : [[c, m]];
        })),
        countAutomation,
        countAi,
        tickets,
        warnMinutes: minutesOf(warn) ?? 15,
        hours: { timeZone: zone, weekly, exceptions: policy.hours.exceptions },
      },
      done: () => t('messaging.sla.saved'),
      refresh: ['sla-policies.get', 'tickets.list', 'tickets.get'],
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    });
  };

  return (
    <SettingsCard
      title={t('messaging.sla.targets')}
      description={t('messaging.sla.minutesHint')}
      data-testid="sla-form"
      footer={
        <Button variant="primary" disabled={readOnly || snapshot === opened} onClick={() => void save()} data-testid="sla-save">
          {t('records.save')}
        </Button>
      }
    >
      <SettingsCardBody>
        {problem ? <Notice tone="danger" className="sm:col-span-2" title={t('messaging.sla.refused')} description={problem} data-testid="sla-problem" /> : null}
        <SettingsField label={t('messaging.sla.conversationResponse')} htmlFor="sla-conversation">
          <Input id="sla-conversation" type="number" min={1} className="w-full sm:w-40" value={conversation} disabled={readOnly} onChange={(e) => setConversation(e.target.value)} data-testid="sla-conversation" />
        </SettingsField>
        <SettingsField label={t('messaging.sla.dueSoon')} htmlFor="sla-due-soon">
          <Input id="sla-due-soon" type="number" min={1} className="w-full sm:w-40" value={dueSoon} disabled={readOnly} onChange={(e) => setDueSoon(e.target.value)} data-testid="sla-due-soon" />
        </SettingsField>
        <SettingsField label={t('messaging.sla.countAutomation')} htmlFor="sla-count-automation">
          <Switch id="sla-count-automation" checked={countAutomation} disabled={readOnly} onCheckedChange={setCountAutomation} data-testid="sla-count-automation" />
        </SettingsField>
        <SettingsField label={t('messaging.sla.countAi')} htmlFor="sla-count-ai">
          <Switch id="sla-count-ai" checked={countAi} disabled={readOnly} onCheckedChange={setCountAi} data-testid="sla-count-ai" />
        </SettingsField>
        <div className="flex flex-col gap-2 sm:col-span-2" data-testid="sla-channels">
          <span className="text-small text-text-secondary">{t('messaging.sla.byChannel')}</span>
          <div className="grid grid-cols-2 gap-2 sm:grid-cols-3">
            {SLA_CHANNELS.map((c) => (
              <label key={c} className="flex flex-col gap-1 text-small text-text-muted">
                {t(`conversations.channel.${c}` as MessageKey)}
                <Input type="number" min={1} value={byChannel[c] ?? ''} disabled={readOnly} placeholder={conversation} onChange={(e) => setByChannel({ ...byChannel, [c]: e.target.value })} data-testid={`sla-channel-${c}`} />
              </label>
            ))}
          </div>
        </div>
        <SettingsField label={t('messaging.sla.warn')} htmlFor="sla-warn">
          <Input id="sla-warn" type="number" min={1} className="w-full sm:w-40" value={warn} disabled={readOnly} onChange={(e) => setWarn(e.target.value)} />
        </SettingsField>
      </SettingsCardBody>
      <Table aria-label={t('messaging.sla.byPriority')}>
        <TableHeader>
          <tr>
            <TableHead className="ps-6">{t('conversations.ticket.priority')}</TableHead>
            <TableHead>{t('messaging.sla.response')}</TableHead>
            <TableHead className="pe-6">{t('messaging.sla.resolution')}</TableHead>
          </tr>
        </TableHeader>
        <TableBody>
          {PRIORITIES.map((p) => (
            <tr key={p}>
              <TableCell className="ps-6">{t(`conversations.ticket.priority.${p}` as MessageKey)}</TableCell>
              <TableCell>
                <Input
                  type="number"
                  min={1}
                  className="w-28"
                  aria-label={t('messaging.sla.responseFor', { priority: t(`conversations.ticket.priority.${p}` as MessageKey) })}
                  value={targets[p].response}
                  disabled={readOnly}
                  onChange={(e) => setTargets({ ...targets, [p]: { ...targets[p], response: e.target.value } })}
                  data-testid={`sla-response-${p}`}
                />
              </TableCell>
              <TableCell className="pe-6">
                <Input
                  type="number"
                  min={1}
                  className="w-28"
                  aria-label={t('messaging.sla.resolutionFor', { priority: t(`conversations.ticket.priority.${p}` as MessageKey) })}
                  value={targets[p].resolution}
                  disabled={readOnly}
                  onChange={(e) => setTargets({ ...targets, [p]: { ...targets[p], resolution: e.target.value } })}
                />
              </TableCell>
            </tr>
          ))}
        </TableBody>
      </Table>
      <div className="flex flex-col gap-4 border-t border-border px-6 py-5">
        <h4 className="text-body-medium text-text">{t('messaging.sla.hours')}</h4>
        <SettingsField label={t('messaging.sla.timeZone')} htmlFor="sla-zone">
          <ZonePicker id="sla-zone" className="w-full sm:w-64" value={zone} disabled={readOnly} onChange={setZone} label={t('messaging.sla.timeZone')} testId="sla-zone" />
        </SettingsField>
        <div className="flex flex-col gap-2">
          {DAYS.map((day) => {
            const w = week[day];
            return (
              <div key={day} className="flex min-h-control flex-wrap items-center gap-3" data-testid={`sla-day-${day}`}>
                <label className="flex w-36 items-center gap-2 text-body text-text">
                  <Switch checked={w !== null} disabled={readOnly} onCheckedChange={(on) => setWeek({ ...week, [day]: on ? { opens: '09:00', closes: '17:00' } : null })} />
                  {t(`messaging.sla.day.${day}` as MessageKey)}
                </label>
                {w ? (
                  <>
                    <Input type="time" className="w-36" aria-label={t('messaging.sla.opens')} value={w.opens} disabled={readOnly} onChange={(e) => setWeek({ ...week, [day]: { ...w, opens: e.target.value } })} />
                    <span className="text-small text-text-muted">{t('messaging.sla.to')}</span>
                    <Input
                      type="time"
                      className="w-36"
                      aria-label={t('messaging.sla.closes')}
                      value={w.closes === '24:00' ? '23:59' : w.closes}
                      disabled={readOnly}
                      onChange={(e) => setWeek({ ...week, [day]: { ...w, closes: e.target.value === '23:59' ? '24:00' : e.target.value } })}
                    />
                  </>
                ) : (
                  <span className="text-small text-text-muted">{t('messaging.sla.closed')}</span>
                )}
              </div>
            );
          })}
        </div>
      </div>
    </SettingsCard>
  );
}

export function TicketSlaSection() {
  const { t } = useApp();
  const { refused } = useSettingsAccess();
  const read = useToolQuery('sla-policies.get', {});
  const version = read.data ? JSON.stringify(read.data) : '';
  return (
    <SettingsSection width="form" data-testid="settings-ticket-sla">
      <SectionHeader title={t('settings.section.ticket-sla')} />
      <ReadOnlyNotice />
      {read.error ? <ReadError error={read.error} onRetry={() => void read.refresh()} /> : null}
      {read.data ? <SlaForm key={version} policy={read.data} readOnly={refused !== null} /> : read.error ? null : <Skeleton className="h-40 w-full" />}
    </SettingsSection>
  );
}
