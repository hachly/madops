// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { failedAfterWrite, type LookupResult, type SendProvider, type SendResult } from '@mados/engine';
import { TwilioError, type TwilioClient } from './client.ts';
import { NotWritten, Unanswered } from './http.ts';
import { ASKED_AGAIN } from './paths.ts';
import { sha256, type Store } from './store.ts';

export interface MessagesOptions {
  client: TwilioClient;
  store: Store;
  hookBase: string;
}

interface MessageJson {
  sid?: unknown;
  body?: unknown;
  date_created?: unknown;
}

const E164 = /^\+[1-9]\d{6,14}$/;
export const SENDER_REF = /^sender-name:[0-9a-f-]{36}$/;

const CLOCK_SKEW_MS = 5_000;
const TRY_WINDOW_MS = 2 * 60_000;
const PAGE_SIZE = 50;

const THROTTLED = new Set(['20429', '14107', '30022']);

export function sendOutcome(error: unknown): SendResult {
  if (error instanceof NotWritten) return { status: 'not_written' };
  if (error instanceof Unanswered) return { status: 'uncertain' };
  if (error instanceof TwilioError) {
    if (error.status === 429 || (error.code !== null && THROTTLED.has(error.code))) return { status: 'throttled', ...(error.retryAfterSeconds === undefined ? {} : { retryAfterSeconds: error.retryAfterSeconds }) };
    if (failedAfterWrite({ status: error.status })) return { status: 'uncertain' };
    return { status: 'refused', reason: error.message, ...(error.code === null ? {} : { code: error.code }) };
  }
  return { status: 'uncertain' };
}

export function messagesProvider(options: MessagesOptions): SendProvider {
  const { client, store } = options;
  const base = options.hookBase.replace(/\/+$/, '');
  return {
    retryWithoutReceipt: true,
    async send(request, sendOptions) {
      const from = request.from ?? request.account ?? '';
      const named = request.account !== undefined && SENDER_REF.test(request.account) ? await store.senderName(request.account) : null;
      if (request.account !== undefined && SENDER_REF.test(request.account) && (named === null || named.name !== from)) return { status: 'refused', reason: `Not sent: the sender name ${from} is not held in our carrier account, so it cannot text.` };
      if (named === null && !E164.test(from)) return { status: 'refused', reason: 'Not sent: a text goes from one of our numbers, and none was named.' };
      if (!E164.test(request.to)) return { status: 'refused', reason: `Not sent: ${request.to} is not a phone number in international form.` };
      const held = named !== null ? { accountSid: named.accountSid, numberSid: named.sid } : await store.number(from);
      if (held === null || held.numberSid === null) return { status: 'refused', reason: `Not sent: ${from} is not held in our carrier account, so it cannot text.` };
      const links: string[] = [];
      for (const file of request.media ?? []) {
        if (file.url !== undefined && /^https:\/\//.test(file.url)) links.push(file.url);
        if (file.contentBase64 === '') continue;
        links.push(`${base}/twilio/media/${await store.putMedia(file.contentType, Buffer.from(file.contentBase64, 'base64'))}`);
      }
      await store.recordSend({ ref: request.ref, accountSid: held.accountSid, from, to: request.to, bodySha256: sha256(request.body) });
      let answer: unknown;
      try {
        answer = await client.call({
          method: 'POST',
          path: `/2010-04-01/Accounts/${held.accountSid}/Messages.json`,
          form: {
            ...(named === null ? {} : { MessagingServiceSid: named.serviceSid }),
            From: from,
            To: request.to,
            Body: request.body,
            MediaUrl: links,
            StatusCallback: `${named === null ? `${base}/twilio/messages/status` : `${base}/twilio/messages/status?sender=${encodeURIComponent(named.ref)}`}${ASKED_AGAIN}`,
          },
          beforeWrite: sendOptions.mayWrite,
          timeoutMs: sendOptions.timeoutMs,
        });
      } catch (error) {
        return sendOutcome(error);
      }
      const sid = (answer as MessageJson | null)?.sid;
      if (typeof sid !== 'string' || sid === '') return { status: 'uncertain' };
      await store.sent(request.ref, sid).catch(() => undefined);
      return { status: 'sent', providerId: sid };
    },
    async lookup(ref): Promise<LookupResult> {
      const send = await store.send(ref);
      if (send === null) return false;
      if (send.providerId !== null) return { providerId: send.providerId };
      let page: { messages?: unknown; next_page_uri?: unknown } | null;
      try {
        page = (await client.call({ method: 'GET', path: `/2010-04-01/Accounts/${send.accountSid}/Messages.json`, query: { From: send.from, To: send.to, PageSize: PAGE_SIZE } })) as typeof page;
      } catch {
        return null;
      }
      const recorded = send.createdAt.getTime();
      if (!Array.isArray(page?.messages)) return { unknown: true };
      let incomplete = page.next_page_uri === undefined ? page.messages.length >= PAGE_SIZE : page.next_page_uri !== null;
      const same: { sid: string; at: number }[] = [];
      for (const m of page.messages as (MessageJson | null)[]) {
        const at = typeof m?.date_created === 'string' ? Date.parse(m.date_created) : Number.NaN;
        if (!Number.isFinite(at)) {
          incomplete = true;
          continue;
        }
        if (at < recorded - 1_000 - CLOCK_SKEW_MS || at > recorded + TRY_WINDOW_MS) continue;
        if (typeof m?.sid !== 'string' || m.sid === '' || typeof m.body !== 'string') {
          incomplete = true;
          continue;
        }
        if (sha256(m.body) === send.bodySha256) same.push({ sid: m.sid, at });
      }
      let others: Set<string>;
      try {
        others = await store.sidsOfOthers(same.map((m) => m.sid), ref);
      } catch {
        return null;
      }
      const mine = same.filter((m) => !others.has(m.sid));
      const found = mine.find((m) => m.at >= Math.floor(recorded / 1000) * 1000);
      if (found !== undefined) {
        await store.sent(ref, found.sid).catch(() => undefined);
        return { providerId: found.sid };
      }
      if (incomplete || mine.length > 0) return { unknown: true };
      return false;
    },
  };
}
