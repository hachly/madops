// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback, useSyncExternalStore } from 'react';
import { ReadCache, type Api } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import { newOperationId, ToolCallError, errorOf } from '../api/tools.ts';
import type { Turn } from './types.ts';

export interface Ask {
  operationId: string;
  input: ToolInput<'assistant.messages.send'>;
}

export interface Talk {
  key: string;
  chatId: string | null;
  turns: Turn[] | null;
  asking: Ask | null;
  retry: Ask | null;
  problem: { message: string; reason?: string | undefined } | null;
  stopping: boolean;
  settling: number;
  landed: number;
}

interface Talks {
  open: string | null;
  all: readonly Talk[];
}

const TALKS = ReadCache.key('assistant.talks', {});
const NONE: Talks = { open: null, all: [] };
const SETTLE_MS = 30_000;
const READS = ['assistant.chats.list', 'needs-attention.list'] as const;

const read = (cache: ReadCache): Talks => cache.get<Talks>(TALKS)?.data ?? NONE;
const find = (cache: ReadCache, key: string) => read(cache).all.find((talk) => talk.key === key);
const pause = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));
const said = (caught: unknown) => {
  const error = errorOf(caught);
  return { message: error.message, reason: error.body.reason };
};
const LOCAL = 'ask-';
const localId = (ask: Ask) => `${LOCAL}${ask.operationId}`;

export const unanswered = (turns: readonly Turn[]): string[] => turns.flatMap((turn) => (turn.id.startsWith(LOCAL) ? [turn.id.slice(LOCAL.length)] : [])).slice(-20);

export function useOpenTalk(cache: ReadCache): Talk | null {
  const subscribe = useCallback((notify: () => void) => cache.subscribe(TALKS, notify), [cache]);
  const talks = useSyncExternalStore(subscribe, () => cache.get<Talks>(TALKS)?.data);
  return talks?.all.find((talk) => talk.key === talks.open) ?? null;
}

export function changeTalk(cache: ReadCache, key: string, change: (talk: Talk) => Partial<Talk>): void {
  const talks = read(cache);
  cache.set(TALKS, { ...talks, all: talks.all.map((talk) => (talk.key === key ? { ...talk, ...change(talk) } : talk)) });
}

export function openTalk(cache: ReadCache, chatId: string | null): void {
  const talks = read(cache);
  const kept = talks.all.filter((talk) => talk.asking !== null || talk.retry !== null);
  const known = chatId === null ? undefined : talks.all.find((talk) => talk.chatId === chatId);
  const talk = known ?? { key: newOperationId(), chatId, turns: chatId === null ? [] : null, asking: null, retry: null, problem: null, stopping: false, settling: 0, landed: 0 };
  cache.set(TALKS, { open: talk.key, all: [...kept.filter((one) => one.key !== talk.key), talk] });
}

export async function refresh(api: Api, key: string): Promise<Turn[]> {
  const talk = find(api.cache, key);
  if (!talk?.chatId) return [];
  if (talk.turns === null) changeTalk(api.cache, key, () => ({ problem: null }));
  try {
    const { messages } = await api.call('assistant.chats.get', { id: talk.chatId });
    changeTalk(api.cache, key, (now) => (now.turns === null || (now.landed === talk.landed && !now.asking && !now.retry) ? { turns: messages } : {}));
    return messages;
  } catch (caught) {
    const gone = caught instanceof ToolCallError && caught.code === 'not_found';
    changeTalk(api.cache, key, (now) => (now.turns !== null ? {} : gone ? { chatId: null, turns: [], problem: said(caught) } : { problem: said(caught) }));
    throw caught;
  }
}

export async function ask(api: Api, key: string, sent: Ask, cutOff: string): Promise<void> {
  const { cache } = api;
  const unsure = unanswered(find(cache, key)?.turns ?? []).length > 0;
  const mine: Turn = { id: localId(sent), role: 'user', status: 'done', text: sent.input.text ?? '', spoken: false, previews: [], steps: [] };
  changeTalk(cache, key, (talk) => ({ asking: sent, retry: null, problem: null, stopping: false, turns: [...(talk.turns ?? []).filter((turn) => turn.id !== mine.id), mine] }));
  for (let wait = 1_000; ; wait = Math.min(wait * 1.5, 5_000)) {
    try {
      const { data } = await api.change('assistant.messages.send', sent.input, { operationId: sent.operationId });
      const { chat, asked, message } = data;
      const grounded = message.toolCalls.some((call) => call.tool === 'ai.web.search' && call.ok && call.result !== null && typeof call.result === 'object' && 'groundedAnswerId' in call.result);
      changeTalk(cache, key, (talk) => ({
        chatId: chat.id,
        asking: null,
        stopping: false,
        settling: 0,
        landed: talk.landed + 1,
        turns: [
          ...(talk.turns ?? []).filter((turn) => turn.id !== mine.id),
          { ...mine, id: asked.id, text: asked.text, spoken: asked.spoken },
          { id: message.id, role: 'assistant', status: message.status, text: message.text, refusal: message.refusal, spoken: false, previews: message.previews, steps: message.steps },
        ],
      }));
      if (unsure || grounded) {
        refresh(api, key).catch(() => {
          if (grounded) changeTalk(cache, key, (talk) => ({ turns: (talk.turns ?? []).map((turn) => (turn.id === message.id ? { ...turn, groundedAnswers: [null] } : turn)) }));
        });
      }
      if (message.toolCalls.some((call) => call.ok && call.entryId)) cache.changedLive();
      else cache.invalidate(...READS);
      return;
    } catch (caught) {
      const body = caught instanceof ToolCallError ? caught.body : null;
      if (body?.code === 'operation_in_progress' && !body.stoppedOutside) {
        await pause(wait);
        continue;
      }
      const over = body?.stoppedOutside !== undefined;
      changeTalk(cache, key, () => ({ asking: null, stopping: false, retry: over ? null : sent, problem: over ? { message: cutOff } : said(caught) }));
      if (over) refresh(api, key).catch(() => undefined);
      return;
    }
  }
}

export async function stop(api: Api, key: string, stopped: string): Promise<void> {
  const { cache } = api;
  const talk = find(cache, key);
  const working = talk?.turns?.find((turn) => turn.status === 'working');
  const operationId = talk?.asking?.operationId;
  changeTalk(cache, key, () => ({ stopping: true }));
  try {
    while (operationId !== undefined && find(cache, key)?.asking?.operationId === operationId) {
      try {
        await api.change('assistant.messages.stop', { id: operationId });
        return;
      } catch (caught) {
        if (!(caught instanceof ToolCallError && (caught.code === 'not_found' || caught.code === 'network'))) throw caught;
        await pause(500);
      }
    }
    if (operationId !== undefined || !working) return;
    await api.change('assistant.messages.stop', { id: working.id });
    changeTalk(cache, key, (now) => ({
      stopping: false,
      settling: Date.now() + SETTLE_MS,
      turns: (now.turns ?? []).map((turn) => (turn.id === working.id ? { ...turn, status: 'stopped', text: turn.text || stopped } : turn)),
    }));
  } catch (caught) {
    changeTalk(cache, key, () => ({ stopping: false, problem: said(caught) }));
  }
}
