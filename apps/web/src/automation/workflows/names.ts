// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { accountLabel } from '../../messaging/phone/types.ts';
import { allFields } from '../../records/values.tsx';
import { useLinearConnections } from '../../shared/linear-issue.tsx';
import { AGENTS, EMAIL_TEMPLATES, FORMS, PRODUCTS, QUIZZES, SURVEYS, TRIGGER_LINKS, type Listed } from '../../shared/listed-picker.tsx';
import { useWholeList } from '../../shared/pages.tsx';
import { usePeople } from '../../shared/people.tsx';
import { usePipelines } from '../../shared/pipeline-picker.tsx';
import { obj, str } from './forms/fields.tsx';
import { useKindConfig, useKindItems } from './forms/target.tsx';
import { TRIGGER_VALUES, triggerChoiceOf } from './steps.ts';
import { valueWords } from './summaries.ts';
import type { Trigger, TriggerKind } from './types.ts';

type Option = TriggerKind['options'][number];

export interface NamedItem {
  id: string;
  name: string;
}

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

const CHANNELS = ['sms', 'mms', 'email', 'call', 'whatsapp', 'facebook', 'instagram', 'telegram', 'tiktok', 'live-chat', 'social-comment'] as const;
const HEARD = CHANNELS.filter((channel) => channel !== 'mms' && channel !== 'call' && channel !== 'social-comment');

const PEOPLE: ReadonlySet<string> = new Set(['assigneeId', 'ownerId', 'userId']);

export function listedFor(name: string, kind: string): Listed<{ id: string }> | null {
  if (name === 'formId' && kind !== 'lead-form.submitted') return FORMS;
  if (name === 'surveyId') return SURVEYS;
  if (name === 'quizId') return QUIZZES;
  if (name === 'templateId' && kind.startsWith('email.')) return EMAIL_TEMPLATES;
  if (name === 'productId') return PRODUCTS;
  if (name === 'linkId') return TRIGGER_LINKS;
  if (name === 'agentId') return AGENTS;
  return null;
}

function useListedItems(of: Listed<{ id: string }> | null, only: string | undefined): readonly NamedItem[] | undefined {
  const idOf = (row: unknown) => of?.id(row as { id: string }) ?? '';
  const list = useWholeList((of?.list ?? 'workflows.list') as 'workflows.list', (of?.rows ?? 'workflows') as 'workflows', of ? of.input : null, only === undefined ? undefined : { ids: only ? [only] : [], idsOf: (row) => [idOf(row)] });
  const items = of ? list.rows.flatMap((row) => (idOf(row) ? [{ id: idOf(row), name: of.name(row) }] : [])) : [];
  return list.complete || items.some((i) => i.id === only) ? items : undefined;
}

export function useNamed(name: string, kind: string, options: Record<string, unknown>, only?: string): readonly NamedItem[] | null | undefined {
  const listed = listedFor(name, kind);
  const listedItems = useListedItems(listed, only);
  const webinars = useWholeList('sites.projects.list', 'projects', name === 'webinarId' ? { type: 'webinar' } : null);
  const calendars = useToolQuery('calendars.list', name === 'calendarId' ? {} : null).data?.calendars;
  const lists = useToolQuery('records.smart-lists.list', name === 'smartListId' ? { kind: 'contact' } : null).data?.smartLists;
  const channel = str(options['channel']);
  const social = name === 'channelAccountId' && kind === 'social-post.failed';
  const socials = useToolQuery('social-accounts.list', social ? {} : null).data?.accounts;
  const accounts = useToolQuery('channel-accounts.list', name === 'channelAccountId' && !social && kind !== 'lead-form.submitted' ? (channel ? { channel } : {}) : null).data?.channelAccounts;
  const offers = useToolQuery('memberships.offers.list', name === 'offerId' ? {} : null).data?.offers;
  const courses = useToolQuery('memberships.courses.list', name === 'courseId' || name === 'moduleId' || name === 'lessonId' ? {} : null).data?.courses;
  const labels = useToolQuery('records.link-labels.list', name === 'labelId' ? {} : null).data?.labels;
  const apps = useToolQuery('apps.list', name === 'appId' ? {} : null).data;
  const groups = useToolQuery('memberships.communities.list', name === 'groupId' || name === 'channelId' ? {} : null).data?.communities;
  const programs = useToolQuery('affiliate-programs.list', name === 'programId' && kind.startsWith('affiliate.') ? {} : null).data?.programs;
  const certificates = useToolQuery('memberships.certificates.templates.list', name === 'templateId' && kind === 'certificate.issued' ? {} : null).data?.templates;
  const badges = useToolQuery('memberships.badges.list', name === 'badgeId' ? {} : null).data?.badges;
  const sources = useToolQuery('review-sources.list', name === 'sourceId' && kind === 'review.received' ? {} : null).data?.sources;
  const adAccounts = useToolQuery('ad-accounts.list', name === 'channelAccountId' && kind === 'lead-form.submitted' ? {} : null).data?.adAccounts;
  const documents = useToolQuery('payments.documents.templates.list', name === 'templateId' && kind.startsWith('document.') ? {} : null).data?.templates;
  const menus = useWholeList('ivr.list', 'menus', name === 'ivrId' ? {} : null);
  const pipelines = usePipelines([], name === 'pipelineId' || name === 'stageId');
  const people = usePeople(PEOPLE.has(name) ? 'all' : 'none');
  if (listed) return listedItems;
  if (name === 'webinarId') return webinars.complete ? webinars.rows : undefined;
  if (name === 'calendarId') return calendars;
  if (name === 'smartListId') return lists;
  if (name === 'channelAccountId' && kind === 'lead-form.submitted') return adAccounts?.map((a) => ({ id: a.id, name: `${a.name} (${a.networkLabel})` }));
  if (name === 'templateId' && kind.startsWith('document.')) return documents?.map((d) => ({ id: d.id, name: d.title }));
  if (name === 'ivrId') return menus.complete ? menus.rows : undefined;
  if (social) return socials?.map((a) => ({ id: a.id, name: `${a.name} (${a.networkLabel})` }));
  if (name === 'channelAccountId') return accounts?.map((a) => ({ id: a.id, name: accountLabel(a) }));
  if (name === 'offerId') return offers;
  if (name === 'courseId') return courses;
  if (name === 'moduleId' || name === 'lessonId') return courses && courseParts(courses, name === 'moduleId' ? 'module' : 'lesson', str(options['courseId']));
  if (name === 'labelId') return labels;
  if (name === 'appId') return apps && appsOf(apps);
  if (name === 'channelId') {
    const groupId = str(options['groupId']);
    return groups?.filter((g) => !groupId || g.id === groupId).flatMap((g) => g.channels.filter((c) => c.kind === 'private').map((c) => ({ id: c.id, name: `${g.name}: ${c.name}` })));
  }
  if (name === 'groupId') return groups;
  if (name === 'templateId' && kind === 'certificate.issued') return certificates;
  if (name === 'badgeId') return badges;
  if (name === 'programId' && kind.startsWith('affiliate.')) return programs;
  if (name === 'sourceId' && kind === 'review.received') return sources?.map((src) => ({ id: src.id, name: src.name ? `${src.siteLabel}: ${src.name}` : src.siteLabel }));
  if (name === 'pipelineId') return pipelines.read ? pipelines.pipelines : undefined;
  if (name === 'stageId') return pipelines.read ? pipelines.pipelines.flatMap((p) => p.stages.map((s) => ({ id: s.id, name: `${p.name}: ${s.name}` }))) : undefined;
  if (PEOPLE.has(name)) return people.namesRead ? people.people : undefined;
  return null;
}

function courseParts(courses: readonly { id: string; name: string; modules: readonly { id: string; name: string; lessons: readonly { id: string; name: string }[] }[] }[], part: 'module' | 'lesson', courseId: string): NamedItem[] {
  return courses
    .filter((c) => !courseId || c.id === courseId)
    .flatMap((c) => c.modules.flatMap((m) => (part === 'module' ? [{ id: m.id, name: `${c.name}: ${m.name}` }] : m.lessons.map((l) => ({ id: l.id, name: `${c.name}: ${l.name}` })))));
}

function appsOf(data: unknown): NamedItem[] {
  const list = obj(data)['apps'];
  if (!Array.isArray(list)) return [];
  return list.flatMap((a) => {
    const app = obj(a);
    return typeof app['id'] === 'string' ? [{ id: app['id'], name: str(app['name']) || app['id'] }] : [];
  });
}

function useConnectedNames(option: Option | undefined, trigger: Trigger | undefined): readonly NamedItem[] | null | undefined {
  const projects = trigger?.kind === 'sentry.issue' && option?.name === 'project';
  const teams = trigger?.kind === 'linear.status-changed' && option?.name === 'team';
  const tasks = trigger?.kind === 'asana.task-completed' && option?.name === 'project';
  const asana = useToolQuery('asana.connections.list', tasks ? {} : null).data?.connections;
  const sentry = useToolQuery('sentry.connections.list', projects ? {} : null).data?.connections;
  const linear = useLinearConnections(teams);
  if (!projects && !teams && !tasks) return null;
  const matched = projects ? sentry : asana;
  if (teams ? !linear.ready : !matched) return undefined;
  const names = teams ? linear.connections.flatMap((c) => c.teams) : (matched ?? []).filter((c) => c.status !== 'disconnected').flatMap((c) => c.projects);
  return [...new Set(names)].sort().map((name) => ({ id: name, name }));
}

export function useDateFields(kind: string | null): readonly NamedItem[] | undefined {
  const { t } = useApp();
  const config = useKindConfig(kind);
  const custom = useToolQuery('custom-fields.list', kind ? { kind } : null).data?.fields;
  if (!config || !custom) return undefined;
  return allFields(config, custom).flatMap((ref) => (ref.field.type !== 'date' ? [] : [{ id: ref.field.key, name: ref.source === 'standard' ? t(ref.field.label) : ref.field.name }]));
}

export function useOptionItems(option: Option | undefined, trigger: Trigger | undefined, only?: string): readonly NamedItem[] | null | undefined {
  const { t } = useApp();
  const type = option?.type ?? '';
  const fieldKind = str(trigger?.options['kind']) || 'contact';
  const named = useNamed(type === 'id' ? (option?.name ?? '') : '', trigger?.kind ?? '', trigger?.options ?? {}, only);
  const connected = useConnectedNames(option, trigger);
  const recordKinds = useKindItems(str(trigger?.options[option?.name ?? '']), type === 'record-kind');
  const fieldsOf = useKindConfig(type === 'field' ? fieldKind : null);
  const custom = useToolQuery('custom-fields.list', type === 'field' ? { kind: fieldKind } : null).data?.fields;
  const dates = useDateFields(type === 'date-field' ? fieldKind : null);
  const statuses = useToolQuery('calendars.statuses.list', type === 'appointment-status' ? {} : null).data?.statuses;
  const words = (values: readonly string[] | undefined) => values?.map((v) => ({ id: v, name: valueWords(v, t) }));
  if (connected !== null) return connected;
  if (type === 'id') return named;
  if (type === 'record-kind') return recordKinds;
  if (type === 'channel') return (trigger?.kind === 'message.received' ? HEARD : CHANNELS).map((c) => ({ id: c, name: t(`conversations.channel.${c}` as MessageKey) }));
  if (type === 'date-field') return dates;
  if (type === 'appointment-status') return words(statuses?.map((s) => s.name).filter((n) => n !== 'held' && n !== 'cancelled'));
  if (type === 'field') {
    return (
      custom &&
      (fieldsOf ? allFields(fieldsOf, custom) : []).flatMap((ref) => {
        const name = ref.source === 'standard' ? t(ref.field.label) : ref.field.name;
        if (fieldKind !== 'opportunity' || ref.source === 'custom') return [{ id: ref.field.key, name }];
        const logged = OPPORTUNITY_LOGGED[ref.field.key];
        return logged === undefined ? [] : [{ id: logged, name }];
      })
    );
  }
  return words(TRIGGER_VALUES[type]) ?? null;
}

export function useTriggerWords(trigger: Trigger | undefined, kinds: readonly TriggerKind[]): { base: string; value: string } {
  const { t } = useApp();
  const spec = kinds.find((k) => k.kind === trigger?.kind);
  const choice = trigger && triggerChoiceOf(trigger);
  const first = spec?.options.find((o) => o.required) ?? spec?.options[0];
  const option = first && first.type !== 'schedule' && !(choice?.options && first.name in choice.options) ? first : undefined;
  const held = option ? str(trigger?.options[option.name]) : '';
  const items = useOptionItems(option, trigger, held);
  if (!trigger?.kind) return { base: t('automation.trigger.choose'), value: '' };
  const own = trigger.name?.trim();
  if (own) return { base: own, value: '' };
  const base = choice ? t(choice.label) : (spec?.description ?? t('automation.canvas.trigger'));
  const named = !held || items === undefined ? '' : items === null ? (option?.type === 'id' ? '' : held) : (items.find((i) => i.id === held)?.name ?? t('automation.trigger.gone'));
  const said = (spec?.options ?? []).flatMap((o) => {
    const chosen = str(trigger.options[o.name]);
    if (!chosen || (choice?.options && o.name in choice.options)) return [];
    if (o.type !== 'side' && o.type in TRIGGER_VALUES) return [valueWords(chosen, t)];
    return o === option && named ? [named] : [];
  });
  return { base, value: said.join(', ') };
}

export function useTriggerTitle(trigger: Trigger | undefined, kinds: readonly TriggerKind[]): string {
  const { base, value } = useTriggerWords(trigger, kinds);
  return value ? `${base}: ${value}` : base;
}
