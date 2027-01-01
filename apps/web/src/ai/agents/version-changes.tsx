// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Icon, Skeleton } from '@mados/ui';
import { ArrowRight } from 'lucide-react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadNotice } from '../../settings/access.tsx';
import { usePeople } from '../../shared/people.tsx';
import { toolWords } from '../common.tsx';
import { modelName } from '../models.ts';
import { USUAL_SILENCE, type AfterCall, type FlowStep, type FollowUps, type Goal, type LiveAgent, type OpenWindow, type TextAction, type Weekday } from '../types.ts';
import { languageName, modeOf, type Catalogue, type VoicePicker } from './catalogue.ts';
import { useAgentOptions } from './options.ts';
import { BACK_AFTER, useBackAfter, useContactFields, useOpportunityFields } from './sections.tsx';
import { useVoiceCatalogue } from './voice-mode.tsx';
import { useWholeList } from '../../shared/pages.tsx';

interface Change {
  path: string;
  before?: unknown;
  after?: unknown;
}

type Line = { path: string } & ({ removed: string[]; added: string[] } | { before: string | null; after: string });

const LABELS: Record<string, MessageKey> = {
  greeting: 'ai.builder.opening',
  'instructions.prompt': 'ai.agent.prompt',
  'instructions.goals': 'ai.agent.section.goals',
  'instructions.flow': 'ai.agent.section.steps',
  'instructions.flow.off': 'ai.agent.section.steps',
  'instructions.flow.start': 'ai.agent.flow.startAt',
  'instructions.flow.steps': 'ai.agent.section.steps',
  model: 'ai.builder.brain',
  thinking: 'ai.level.label',
  ownKeyId: 'settings.section.ai-own-keys',
  knowledgeBaseIds: 'ai.agent.section.knowledge',
  knowledgeOnly: 'ai.agent.versions.knowledgeOnly',
  tools: 'ai.agent.section.actions',
  calendarIds: 'ai.agent.reach.calendars',
  workflowIds: 'ai.agent.reach.workflows',
  textActions: 'ai.agent.text.title',
  settableFields: 'ai.agent.reach.settableFields',
  settableTags: 'ai.agent.reach.tags',
  visibleFields: 'ai.agent.reach.visibleFields',
  afterCall: 'ai.agent.section.afterCall',
  'afterCall.fields': 'ai.agent.after.save',
  'afterCall.workflowId': 'ai.agent.after.start',
  transfer: 'ai.agent.transfer.on',
  'transfer.userId': 'messaging.target.whichUser',
  'transfer.number': 'messaging.target.whichNumber',
  choices: 'ai.agent.versions.choices',
  'handoff.on': 'ai.agent.handoff.on',
  'handoff.userId': 'ai.agent.handoff.person',
  'handoff.agentIds': 'ai.agent.handoff.agents',
  'handoff.ticket': 'ai.agent.handoff.ticket',
  'handoff.ticket.assigneeId': 'ai.agent.handoff.ticketAssignee',
  workingHours: 'ai.agent.hours.use',
  'workingHours.timeZone': 'ai.agent.hours.timeZone',
  'workingHours.weekly': 'ai.agent.versions.hours',
  'workingHours.exceptions': 'ai.agent.versions.dates',
  outsideHours: 'ai.agent.hours.outside',
  backAfterMinutes: 'ai.agent.back',
  mode: 'ai.agent.mode',
  followUps: 'ai.agent.followUps.use',
  'followUps.after': 'ai.agent.versions.followUps',
  'followUps.max': 'ai.agent.followUps.max',
  'followUps.purpose': 'ai.agent.versions.followUpPurpose',
  'voice.on': 'ai.agent.voice.on',
  'voice.engine': 'ai.builder.mode',
  'voice.hearing': 'ai.agent.versions.listening',
  'voice.brain': 'ai.builder.brain',
  'voice.thinking': 'ai.level.label',
  'voice.talker': 'ai.agent.versions.talks',
  'voice.voiceId': 'ai.agent.versions.voice',
  'voice.elevenVoiceId': 'ai.agent.versions.voice',
  'voice.talkerVoiceId': 'ai.agent.versions.voice',
  'voice.languages': 'ai.builder.language',
  'voice.otherLanguages': 'ai.builder.alsoSpeaks',
  'voice.flow': 'ai.agent.steps.booking',
  'voice.interruptions': 'ai.agent.voice.interruptions',
  'voice.silenceOff': 'ai.agent.voice.silence',
  'voice.silence.seconds': 'ai.agent.voice.silenceSeconds',
  'voice.silence.prompt': 'ai.agent.voice.silencePrompt',
  'voice.recording': 'ai.agent.voice.recording',
  'voice.transcripts': 'ai.agent.voice.transcripts',
  'voice.aiNotice': 'ai.builder.aiNoticeOn',
  'voice.recordingNotice': 'ai.builder.recordingNoticeOn',
  'voice.maxMinutes': 'ai.agent.voice.maxMinutes',
  'voice.voicemail': 'ai.builder.voicemail',
  'voice.callsAnyTime': 'ai.builder.callHours',
  'voice.callOpening': 'ai.builder.callOpening',
  'voice.testDirection': 'ai.agent.versions.testCalls',
  'voice.roomFirst': 'ai.agent.versions.roomFirst',
};

const SWITCHES = ['ownKeyId', 'handoff.on', 'handoff.ticket', 'workingHours', 'followUps', 'afterCall', 'transfer', 'instructions.flow', 'voice.on', 'voice.flow', 'voice.recording', 'voice.transcripts', 'voice.roomFirst', 'knowledgeOnly'];
const VOICE_PARTS = ['hearing', 'brain', 'thinking', 'talker', 'voiceId', 'elevenVoiceId', 'talkerVoiceId'];

const isObject = (value: unknown): value is Record<string, unknown> => typeof value === 'object' && value !== null && !Array.isArray(value);
const isNothing = (value: unknown) => value == null || value === false || value === '' || (Array.isArray(value) && value.length === 0);

function lines(change: Change): Change[] {
  const { path, before, after } = change;
  if (path === 'voice.silence' && 'before' in change && 'after' in change) {
    const [was, is] = [before ?? USUAL_SILENCE, after ?? USUAL_SILENCE] as [typeof USUAL_SILENCE, typeof USUAL_SILENCE];
    return (['seconds', 'prompt'] as const).filter((key) => was[key] !== is[key]).map((key) => ({ path: `${path}.${key}`, before: was[key], after: is[key] }));
  }
  const [side, whole] = isObject(after) ? (['after', after] as const) : isObject(before) ? (['before', before] as const) : [null, null];
  if (side === null) return [change];
  const inside = side === 'after' ? Object.entries(whole).filter(([, value]) => !isNothing(value)) : [];
  return [change, ...inside.flatMap(([key, value]) => lines({ path: `${path}.${key}`, [side]: value }))];
}

function without(all: readonly string[], gone: readonly string[]): string[] {
  const left = [...all];
  for (const one of gone) if (left.includes(one)) left.splice(left.indexOf(one), 1);
  return left;
}

function around(before: string, after: string): [string, string] {
  if (Math.max(before.length, after.length) <= 300) return [before, after];
  const shortest = Math.min(before.length, after.length);
  let start = 0;
  while (start < shortest && before[start] === after[start]) start += 1;
  let end = 0;
  while (end < shortest - start && before.at(-1 - end) === after.at(-1 - end)) end += 1;
  const from = Math.max(0, start - 60);
  const cut = (text: string) => {
    const to = Math.min(text.length, text.length - end + 60, from + 400);
    return `${from > 0 ? '…' : ''}${text.slice(from, to)}${to < text.length ? '…' : ''}`;
  };
  return [cut(before), cut(after)];
}

function voiceNames(catalogue: Catalogue): Map<string, string> {
  const names = new Map<string, string>();
  const add = (picker: VoicePicker) => {
    for (const option of picker.options) {
      for (const [key, value] of Object.entries(option.set)) if (!names.has(`${key}=${value}`)) names.set(`${key}=${value}`, option.name);
      option.pickers?.forEach(add);
    }
  };
  for (const mode of catalogue.modes) mode.pickers.forEach(add);
  return names;
}

export function VersionChanges({ agent, from, to }: { agent: LiveAgent; from: number; to: number }) {
  const { t, format, prefs } = useApp();
  const backAfter = useBackAfter();
  const compared = useToolQuery('live-ai-agents.versions.list', { id: agent.id, compare: { from, to } });
  const calendars = useToolQuery('calendars.list', {});
  const workflows = useWholeList('workflows.list', 'workflows', {});
  const bases = useWholeList('knowledge-bases.list', 'knowledgeBases', {});
  const agents = useWholeList('live-ai-agents.list', 'agents', {});
  const { byId, namesLoading } = usePeople();
  const contactFields = useContactFields();
  const opportunityFields = useOpportunityFields();
  const options = useAgentOptions();
  const catalogue = useVoiceCatalogue(agent.id);
  if (compared.error && !compared.data) return <ReadNotice title={t('ai.readError')} error={compared.error} />;
  if (!compared.data || namesLoading || calendars.loading || workflows.loading || bases.loading || agents.loading || !options || !catalogue) return <Skeleton className="h-row w-full" />;

  const silent = compared.data.changes.some((c) => c.path === 'voice.silenceOff' && c.after === true);
  const changes = compared.data.changes.flatMap(lines).filter((c) => LABELS[c.path] && !(silent && c.path.startsWith('voice.silence.')));
  const modeMoved = changes.some((c) => c.path === 'voice.engine');
  const parts = voiceNames(catalogue);
  const on = (value: unknown) => t(value ? 'ai.grant.sendLimit.on' : 'ai.grant.sendLimit.off');
  const unlisted = t('ai.agent.versions.unlisted');
  const nameIn = (rows: readonly { id: string; name: string }[] | undefined, id: unknown) => rows?.find((row) => row.id === id)?.name ?? unlisted;
  const field = (key: unknown) => {
    const deal = opportunityFields.find((f) => f.key === key);
    return deal ? `${t('records.opportunity.one')}: ${deal.label}` : (contactFields.find((f) => f.key === key)?.label ?? unlisted);
  };
  const person = (id: unknown) => (typeof id === 'string' ? (byId(id)?.name ?? t('shared.person.someone')) : t('ai.none'));
  const windows = (list: OpenWindow[]) => (list.length ? format.list(list.map((w) => `${w.opens}–${w.closes}`)) : t('ai.agent.hours.closed'));
  const unit = (amount: number, name: string) => new Intl.NumberFormat(prefs.locale, { style: 'unit', unit: name, unitDisplay: 'long' }).format(amount);

  const stepsOf = (side: 'before' | 'after') => (changes.find((c) => c.path === 'instructions.flow.steps')?.[side] ?? agent.instructions.flow?.steps ?? []) as FlowStep[];
  const stepNumber = (steps: FlowStep[], id: unknown) => {
    const at = steps.findIndex((step) => step.id === id);
    return at < 0 ? unlisted : t('ai.agent.flow.stepNumber', { number: at + 1 });
  };
  const step = (steps: FlowStep[]) => (s: FlowStep, i: number) =>
    [
      t('ai.agent.flow.stepName', { number: i + 1, kind: t(`ai.agent.flow.kind.${s.kind}` as MessageKey) }),
      s.text,
      s.saveTo ? `${t('ai.agent.flow.saveTo')}: ${field(s.saveTo)}` : null,
      ...(s.branches ?? []).map((b) => `${t('ai.agent.flow.when')}: ${b.when} → ${stepNumber(steps, b.next)}`),
      s.next ? `${t('ai.agent.flow.next')}: ${stepNumber(steps, s.next)}` : null,
    ]
      .filter(Boolean)
      .join(' · ');
  const goal = (g: Goal) =>
    [
      g.kind === 'field' ? `${t('ai.agent.goal.field')}: ${field(g.field)}` : t(`ai.agent.goal.${g.kind}`),
      t(g.then === 'end' ? 'ai.agent.goal.thenEnd' : 'ai.agent.goal.thenContinue'),
      g.workflowId ? `${t('ai.agent.goal.workflow')}: ${nameIn(workflows.data?.workflows, g.workflowId)}` : null,
    ]
      .filter(Boolean)
      .join(' · ');

  const items = (path: string, list: readonly unknown[], side: 'before' | 'after'): string[] => {
    if (path === 'tools') return (list as string[]).map((tool) => toolWords(tool, t));
    if (path === 'calendarIds') return list.map((id) => nameIn(calendars.data?.calendars, id));
    if (path === 'workflowIds') return list.map((id) => nameIn(workflows.data?.workflows, id));
    if (path === 'knowledgeBaseIds') return list.map((id) => nameIn(bases.data?.knowledgeBases, id));
    if (path === 'handoff.agentIds') return list.map((id) => nameIn(agents.data?.agents, id));
    if (path === 'settableFields' || path === 'visibleFields') return list.map(field);
    if (path === 'afterCall.fields') return (list as AfterCall['fields']).map(({ key, hint }) => [key === 'name' ? t('ai.field.name') : field(key), hint].filter(Boolean).join(': '));
    if (path === 'instructions.goals') return (list as Goal[]).map(goal);
    if (path === 'instructions.flow.steps') return (list as FlowStep[]).map(step(stepsOf(side)));
    if (path === 'textActions') return (list as TextAction[]).map((a) => `${a.name}: ${a.message}`);
    if (path === 'choices') return (list as LiveAgent['choices']).map((c) => `${c.name}: ${c.options.join(', ')}`);
    if (path === 'workingHours.weekly') return (list as { day: Weekday; windows: OpenWindow[] }[]).map((d) => `${t(`ai.day.${d.day}`)} ${windows(d.windows)}`);
    if (path === 'workingHours.exceptions') return (list as { date: string; windows: OpenWindow[] }[]).map((d) => `${format.calendarDate(new Date(`${d.date}T00:00:00Z`))} ${windows(d.windows)}`);
    if (path === 'followUps.after') return (list as FollowUps['after']).map((a, i) => `${t('ai.agent.followUps.nth', { number: i + 1 })}: ${unit(a.amount, a.unit.slice(0, -1))}`);
    return list.map(String);
  };

  const words = (path: string, value: unknown, side: 'before' | 'after'): string => {
    const text = typeof value === 'string' ? value : '';
    if (path === 'instructions.flow.off' || path === 'voice.silenceOff') return on(!value);
    if (path === 'knowledgeOnly' && value == null) return t('ai.level.default');
    if (SWITCHES.includes(path)) return on(path === 'voice.roomFirst' ? value !== false : value);
    if (path === 'instructions.flow.start') return stepNumber(stepsOf(side), value);
    if (path === 'handoff.userId') return text ? person(value) : t('ai.agent.handoff.assigned');
    if (path === 'afterCall.workflowId') return text ? nameIn(workflows.data?.workflows, value) : t('ai.none');
    if (path === 'handoff.ticket.assigneeId' || path === 'transfer.userId') return person(value);
    if (path === 'model') return options.modelChoices.find((m) => m.id === value)?.name ?? modelName(text);
    if (path === 'thinking' || path === 'voice.thinking') return t(text ? (`ai.level.${text}` as MessageKey) : 'ai.level.default');
    if (path === 'outsideHours') return t(value === 'silent' ? 'ai.agent.hours.outsideSilent' : 'ai.agent.hours.outsideReply');
    if (path === 'backAfterMinutes') return backAfter(typeof value === 'number' ? value : BACK_AFTER);
    if (path === 'mode') return t(`ai.agent.mode.${text}` as MessageKey);
    if (path === 'followUps.purpose') return t(`ai.agent.reachOut.purpose.${text}` as MessageKey) || text.replace(/^informational:/, '').replaceAll('-', ' ');
    if (path === 'voice.interruptions') return t(value === 'finish-sentence' ? 'ai.agent.voice.interruptFinish' : 'ai.agent.voice.interruptAllow');
    if (path === 'voice.callsAnyTime') return t(value ? 'ai.builder.callHours.any' : 'ai.builder.callHours.day');
    if (path === 'voice.testDirection') return t(value === 'inbound' ? 'ai.agent.test.call.inbound' : 'ai.agent.test.call.outbound');
    if (path === 'voice.languages' || path === 'voice.otherLanguages') return Array.isArray(value) && value.length ? format.list(value.map((l) => languageName(String(l), format.dateLocale))) : t('ai.builder.alsoSpeaksNone');
    if (path === 'voice.engine') {
      const engine = text || catalogue.defaults.engine;
      const mode = modeOf(catalogue, engine);
      return [mode?.name, parts.get(`engine=${engine}`) ?? (mode?.id === 'realtime' ? modelName(engine) : null)].filter(Boolean).join(' · ');
    }
    const part = VOICE_PARTS.find((key) => path === `voice.${key}`);
    if (part) return text ? (parts.get(`${part}=${text}`) ?? (part === 'brain' || part === 'talker' ? modelName(text) : unlisted)) : t('ai.level.default');
    if (path === 'voice.aiNotice' || path === 'voice.recordingNotice') return text || on(false);
    return typeof value === 'number' ? format.number(value) : text || t('ai.none');
  };

  const shown = changes.flatMap(({ path, ...c }): Line[] => {
    if (modeMoved && !c.after && VOICE_PARTS.some((key) => path === `voice.${key}`)) return [];
    const joined = path === 'voice.languages' || path === 'voice.otherLanguages';
    if (!joined && (Array.isArray(c.before) || Array.isArray(c.after))) {
      const [before, after] = (['before', 'after'] as const).map((side) => items(path, Array.isArray(c[side]) ? c[side] : [], side)) as [string[], string[]];
      return [{ path, removed: without(before, after), added: without(after, before) }];
    }
    const [before, after] = around(words(path, c.before, 'before'), words(path, c.after, 'after'));
    return [{ path, before: 'before' in c && before !== after ? before : null, after }];
  });
  if (shown.length === 0) return <p className="text-small text-text-muted">{t('ai.agent.versions.noChanges')}</p>;
  return (
    <ul className="flex flex-col gap-2.5 rounded-md bg-surface-subtle p-3" data-testid="version-changes">
      {shown.map((line) => (
        <li key={line.path} className="flex flex-col gap-0.5 text-small wrap-anywhere">
          <span className="text-small-medium text-text">{t(LABELS[line.path] as MessageKey)}</span>
          {'added' in line ? (
            <>
              {line.removed.map((item, i) => (
                <span key={`-${i}`} className="text-text-muted">
                  {t('ai.agent.versions.removed', { item })}
                </span>
              ))}
              {line.added.map((item, i) => (
                <span key={`+${i}`} className="text-text-secondary">
                  {t('ai.agent.versions.added', { item })}
                </span>
              ))}
            </>
          ) : (
            <span className="flex flex-wrap items-center gap-x-1.5 whitespace-pre-line">
              {line.before !== null ? (
                <>
                  <span className="text-text-muted">{line.before}</span>
                  <Icon icon={ArrowRight} size="xs" className="shrink-0 text-text-muted rtl:-scale-x-100" />
                </>
              ) : null}
              <span className="text-text-secondary">{line.after}</span>
            </span>
          )}
        </li>
      ))}
    </ul>
  );
}
