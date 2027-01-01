// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { TOOL_TITLES } from '../api/tools.generated.ts';
import type { MessageKey, Translate } from '../i18n/translator.ts';
import { plainKey } from './plain-key.ts';

const OTHER_ACTIONS: Readonly<Record<string, MessageKey>> = {
  'ad-accounts.access-taken-back': 'activity.action.adAccountLost',
  'ads.answer-found': 'activity.action.adAnswerFound',
  'ads.answer-lost': 'activity.action.adAnswerLost',
  'approvals.request': 'activity.action.askApproval',
  'conversations.erasure.scrubbed': 'activity.action.messagesErased',
  'conversations.trash.purged': 'activity.action.conversationPurged',
  'email.erasure.scrubbed': 'activity.action.emailsErased',
  'review-sources.access-taken-back': 'activity.action.reviewSourceLost',
  'wallet.auto-recharge.stopped': 'activity.action.autoTopUpStopped',
  'wallet.balance.expired': 'activity.action.walletExpired',
  'wallet.balance.expiring': 'activity.action.walletExpiring',
  'wallet.balance.low': 'activity.action.walletLow',
  'wallet.balance.recovered': 'activity.action.walletRecovered',
  'wallet.promotional.expired': 'activity.action.promotionalExpired',
  'wallet.refused': 'activity.action.walletRefused',
  'wallet.topup.not-taken': 'activity.action.topUpNotTaken',
};

export function actionWords(action: string, t: Translate): string {
  const other = OTHER_ACTIONS[action];
  return TOOL_TITLES[action] ?? (other ? t(other) : undefined) ?? plainKey(action.replace(/[._-]+/g, ' '));
}

const PAST: Readonly<Record<string, string>> = { 'Set up': 'set up', Set: 'set', Send: 'sent', Put: 'put', Make: 'made', Build: 'built', Give: 'given', Take: 'taken', Write: 'written', Read: 'read', Run: 'run', Get: 'got', Buy: 'bought', Pay: 'paid', Leave: 'left', Find: 'found', Choose: 'chosen', Show: 'shown', Hide: 'hidden', Forget: 'forgotten', Withdraw: 'withdrawn', Undo: 'undone', Tell: 'told', Fulfil: 'fulfilled', Tag: 'tagged', Untag: 'untagged', Log: 'logged', Submit: 'submitted', Enrol: 'enrolled', Cancel: 'cancelled', Stop: 'stopped' };
const PLURAL = (noun: string) => (/[^aeiou]y$/.test(noun) ? `${noun.slice(0, -1)}ies` : noun.endsWith('s') ? noun : `${noun}s`);

export function doneWords(action: string, t: Translate, count: number, record?: { singular: string; plural: string }): string {
  const title = actionWords(action, t);
  const [, verb, noun] = /^(Set up|[A-Z][a-z]+) an? ((?:(?!(?:to|on|of|for|from|in|with|as) )[\w-]+ ?){1,3})$/.exec(title) ?? [];
  if (!verb || !noun) return count === 1 ? title : `${title} × ${count}`;
  const past = PAST[verb] ?? (verb.endsWith('e') ? `${verb}d` : /[^aeiou]y$/.test(verb) ? `${verb.slice(0, -1)}ied` : `${verb}ed`).toLowerCase();
  const one = record?.singular ?? noun;
  return count === 1 ? `${one.charAt(0).toUpperCase()}${one.slice(1)} ${past}` : `${count} ${record?.plural ?? PLURAL(noun)} ${past}`;
}

export const saysAmount = (sentence: string, amount: string): boolean => sentence.replace(/“[^”]*”/gu, '').includes(amount);
