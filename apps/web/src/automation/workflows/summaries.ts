// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { clockOptions, type HourCycle } from '../../i18n/format.ts';
import type { MessageKey, Translate } from '../../i18n/translator.ts';
import type { Step, Trigger, TriggerKind } from './types.ts';
import { plainKey } from '../../records/field-label.ts';
import { isDefaultPath } from './graph.ts';
import { triggerChoiceOf } from './steps.ts';

const text = (value: unknown): string => (typeof value === 'string' ? value : '');

const TITLE_SAYS_IT: ReadonlySet<string> = new Set(['memberships.certificates.issue', 'opportunities.move', 'opportunities.delete', 'opportunities.owner.set', 'records.links.add', 'records.links.between.remove', 'contacts.merge.apply', 'payments.documents.create', 'payments.documents.send']);
const short = (value: string, n = 48) => (value.length > n ? `${value.slice(0, n - 1)}…` : value);

export function branchWords(step: Step | undefined, branchId: string, t: Translate): string {
  const branches = step?.branches ?? [];
  const at = branches.findIndex((b) => b.id === branchId);
  const own = branches[at]?.name?.trim();
  if (own) return own;
  if (step && at >= 0 && isDefaultPath(step, at)) return t(step.kind === 'if-else' ? 'automation.panel.ifElse.none' : 'automation.panel.otherwise');
  const fixed = t(`automation.path.${branchId}` as MessageKey);
  if (fixed) return fixed;
  const words = branchId.replace(/[-_]+/g, ' ').trim();
  return words ? words.charAt(0).toUpperCase() + words.slice(1) : branchId;
}

const WEEK = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'] as const;

export interface ClockWords {
  time: (hhmm: string) => string;
  weekday: (index: number) => string;
  list: (values: readonly string[]) => string;
}

export function clockWords(locale: string, hourCycle: HourCycle, list: (values: readonly string[]) => string): ClockWords {
  const time = new Intl.DateTimeFormat(locale, { timeZone: 'UTC', ...clockOptions(hourCycle) });
  const day = new Intl.DateTimeFormat(locale, { weekday: 'long', timeZone: 'UTC' });
  return {
    time: (hhmm) => {
      const [h, m] = hhmm.split(':').map(Number);
      return h === undefined || m === undefined || Number.isNaN(h) || Number.isNaN(m) ? hhmm : time.format(Date.UTC(2024, 0, 1, h, m));
    },
    weekday: (index) => day.format(Date.UTC(2024, 0, 1 + index)),
    list,
  };
}

export function scheduleWords(options: Readonly<Record<string, unknown>>, t: Translate, clock: ClockWords): string {
  const every = text(options['every']);
  if (!['once', 'daily', 'weekly', 'monthly'].includes(every)) return '';
  const at = text(options['at']);
  if (!/^\d{1,2}:\d{2}/.test(at)) return t(`automation.trigger.every.${every}` as MessageKey);
  const time = clock.time(at.slice(0, 5));
  if (every === 'weekly') {
    const kept = Array.isArray(options['days']) ? options['days'].map((d) => String(d).slice(0, 3).toLowerCase()) : [];
    const days = WEEK.flatMap((d, i) => (kept.includes(d) ? [clock.weekday(i)] : []));
    return days.length ? t('automation.schedule.weekly', { days: clock.list(days), time }) : t('automation.schedule.weeklyNoDays', { time });
  }
  if (every === 'monthly') return t('automation.schedule.monthly', { day: typeof options['dayOfMonth'] === 'number' ? options['dayOfMonth'] : 1, time });
  return t(`automation.schedule.${every}` as MessageKey, { time });
}

export function stepSummary(step: Step, t: Translate): string {
  const own = ownSummary(step, t);
  const linked = step['target'] !== null && typeof step['target'] === 'object' ? (step['target'] as { linked?: { kind?: unknown } }).linked : undefined;
  if (step.kind === 'goto' || !linked) return own;
  const kind = typeof linked.kind === 'string' && ['contact', 'company', 'opportunity'].includes(linked.kind) ? t(`automation.trigger.value.${linked.kind}` as MessageKey) : '';
  const where = kind ? t('automation.summary.linkedKind', { kind }) : t('automation.summary.linked');
  return own ? `${where}: ${own}` : where;
}

function ownSummary(step: Step, t: Translate): string {
  switch (step.kind) {
    case 'send':
      return short(text(step['subject']) || text(step['body'])) || t('automation.summary.noMessage');
    case 'wait': {
      const wait = step['for'] as { amount?: number; unit?: string } | undefined;
      if (wait?.amount !== undefined && wait.unit) return t('automation.summary.waitFor', { amount: wait.amount, unit: t(`automation.unit.${wait.unit}${wait.amount === 1 ? '.one' : ''}` as MessageKey) });
      return t('automation.summary.waitUntil');
    }
    case 'tags': {
      const tags = Array.isArray(step['tags']) ? (step['tags'] as unknown[]).map(text).filter(Boolean) : [];
      return tags.length ? short(tags.join(', ')) : t('automation.summary.noTags');
    }
    case 'note':
      return short(text(step['body'])) || t('automation.summary.empty');
    case 'manual-action':
      return step['action'] === 'call' ? '' : short(text(step['message'])) || t('automation.summary.noMessage');
    case 'task':
    case 'notify':
      return short(text(step['title'])) || t('automation.summary.empty');
    case 'if-else':
    case 'split':
    case 'router':
    case 'ab-test':
      return t('automation.summary.branches', { count: step.branches?.length ?? 0 });
    case 'goal': {
      const condition = step['condition'] as { tag?: string; event?: string } | undefined;
      return condition?.tag ? t('automation.summary.goalTag', { tag: condition.tag }) : condition?.event ?? t('automation.summary.empty');
    }
    case 'goto':
      return text(step['target']) ? t('automation.summary.goto', { step: text(step['target']) }) : t('automation.summary.empty');
    case 'webhook':
      return short(`${text(step['method'])} ${text(step['url'])}`.trim()) || t('automation.summary.empty');
    case 'code': {
      const hosts = Array.isArray(step['allowHosts']) ? (step['allowHosts'] as unknown[]).map(text).filter(Boolean) : [];
      return hosts.length ? t('automation.summary.codeHosts', { hosts: short(hosts.join(', '), 36) }) : '';
    }
    case 'tool': {
      const input = (step['input'] ?? {}) as Record<string, unknown>;
      if (TITLE_SAYS_IT.has(text(step['tool']))) return '';
      if (step['tool'] === 'slack.messages.post' && typeof input['text'] === 'string' && input['text'] !== '') return short(`${typeof input['channel'] === 'string' ? `${input['channel']} ` : ''}${input['text']}`);
      if (step['tool'] === 'contacts.dnd.set') return t(input['on'] === false ? 'automation.summary.dndOff' : 'automation.summary.dndOn');
      if (step['tool'] === 'contacts.engagement-score.modify') {
        const points = typeof input['points'] === 'number' ? input['points'] : 0;
        if (input['action'] === 'set') return t('automation.summary.scoreSet', { points });
        return t(input['action'] === 'subtract' ? 'automation.summary.scoreSubtracted' : 'automation.summary.scoreAdded', { points });
      }
      if (step['tool'] === 'records.notes.create' && typeof input['body'] === 'string' && input['body'] !== '') return short(input['body']);
      if (step['tool'] === 'opportunities.followers.add' || step['tool'] === 'opportunities.followers.remove') {
        const count = Array.isArray(input['userIds']) ? input['userIds'].length : 0;
        return t(step['tool'] === 'opportunities.followers.add' ? 'automation.summary.followersAdded' : 'automation.summary.followersRemoved', { count });
      }
      if (step['tool'] === 'opportunities.update') return typeof input['name'] === 'string' ? short(input['name']) : '';
      if (step['tool'] === 'opportunities.status.set') return typeof input['status'] === 'string' && ['open', 'won', 'lost', 'abandoned'].includes(input['status']) ? t(`records.opportunity.status.${input['status']}` as MessageKey) : t('automation.summary.empty');
      if (step['tool'] === 'conversations.comments.contact.add' && typeof input['body'] === 'string' && input['body'] !== '') return short(input['body']);
      if (step['tool'] === 'live-ai-agents.contact-switch.set') return t(input['on'] === true ? 'automation.summary.aiRepliesOn' : 'automation.summary.aiRepliesOff');
      if (step['tool'] === 'ad-conversions.send') return typeof input['name'] === 'string' && input['name'] !== '' ? short(input['name']) : t('automation.summary.empty');
      if (step['tool'] === 'custom-values.update') return typeof input['value'] === 'string' && input['value'] !== '' ? short(input['value']) : t('automation.summary.clearsValue');
      if (step['tool'] === 'memberships.points.adjust' && typeof input['points'] === 'number') return t(input['points'] < 0 ? 'automation.summary.pointsTaken' : 'automation.summary.pointsGiven', { count: Math.abs(input['points']) });
      return text(step['tool']) || t('automation.summary.empty');
    }
    case 'find-opportunity':
      return text(step['status']) && step['status'] !== 'any' ? t(`records.opportunity.status.${text(step['status'])}` as MessageKey) : t('automation.summary.anyOpportunity');
    case 'conversation':
      return text(step['action']) ? t(`automation.conversation.${text(step['action'])}` as MessageKey) : '';
    case 'log-call':
      return t(step['direction'] === 'inbound' ? 'automation.logCall.inbound' : 'automation.logCall.outbound');
    case 'drip': {
      const every = step['every'] as { amount?: number; unit?: string } | undefined;
      const size = typeof step['batchSize'] === 'number' ? step['batchSize'] : 0;
      if (!size || every?.amount === undefined || !every.unit) return t('automation.summary.empty');
      return t('automation.summary.drip', { size, amount: every.amount, unit: t(`automation.unit.${every.unit}${every.amount === 1 ? '.one' : ''}` as MessageKey) });
    }
    case 'opportunity':
      return step['action'] === 'remove' ? '' : short(text(step['opportunityName']));
    case 'affiliate': {
      if (step['action'] !== 'update') return '';
      const changes = [step['status'] === 'paused' ? t('automation.summary.affiliatePauses') : step['status'] === 'active' ? t('automation.summary.affiliateResumes') : '', text(step['coupon']) ? t('automation.panel.more.coupon') : '', text(step['payoutEmail']) ? t('automation.panel.more.payoutEmail') : ''].filter(Boolean);
      return changes.length ? short(changes.join(', ')) : t('automation.summary.empty');
    }
    case 'appointment-status':
      return text(step['status']) ? t(`money.report.value.status.${text(step['status'])}` as MessageKey) || text(step['status']) : t('automation.summary.empty');
    case 'update': {
      const changes = Array.isArray(step['changes']) ? (step['changes'] as { field?: string }[]) : [];
      return short(changes.map((c) => (c.field ? plainKey(c.field) : '')).filter(Boolean).join(', ')) || t('automation.summary.empty');
    }
    default:
      return '';
  }
}

function filterFields(filter: unknown, out: string[] = []): string[] {
  if (!filter || typeof filter !== 'object') return out;
  const f = filter as { field?: unknown; all?: unknown; any?: unknown };
  if (typeof f.field === 'string' && !out.includes(f.field)) out.push(f.field);
  for (const part of [f.all, f.any]) if (Array.isArray(part)) for (const p of part) filterFields(p, out);
  return out;
}

export function filterSummary(filter: unknown, t: Translate): string {
  const fields = filterFields(filter);
  if (fields.length === 0) return '';
  return t('automation.canvas.filtersOn', { fields: short(fields.map((f) => plainKey(f.replace(/^trigger\./, ''))).join(', '), 36) });
}

export function triggerTitle(trigger: Trigger, kinds: readonly TriggerKind[], t: Translate): string {
  if (!trigger.kind) return t('automation.trigger.choose');
  const own = trigger.name?.trim();
  if (own) return own;
  const spec = kinds.find((k) => k.kind === trigger.kind);
  const choice = triggerChoiceOf(trigger);
  const first = spec?.options.find((o) => o.required) ?? spec?.options[0];
  const value = first && first.type !== 'schedule' && !(choice?.options && first.name in choice.options) ? trigger.options[first.name] : undefined;
  const base = choice ? t(choice.label) : (spec?.description ?? t('automation.canvas.trigger'));
  return typeof value === 'string' && value ? `${base}: ${value}` : base;
}
