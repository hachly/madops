// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterEach, describe, expect, it, vi } from 'vitest';
import { cacheFor, clearCaches, ReadCache } from './read-cache.ts';
import type { Session } from './session.ts';

const session: Session = { userId: 'one', userName: 'One', host: 'first.example', token: 'one', via: 'dev', subAccounts: [] };
const contacts = ReadCache.key('contacts.list', { limit: 20 });

afterEach(clearCaches);

describe('read cache', () => {
  it('keeps unchanged rows and nested fields when a message window advances', () => {
    const cache = new ReadCache();
    const key = ReadCache.key('conversations.messages.list', { conversationId: 't', limit: 3 });
    const row = (id: string, status = 'sent') => ({ id, status, reactions: [{ emoji: '👍' }] });
    const first = [row('a'), row('b'), row('c')];
    const next = [row('b'), row('c', 'read'), row('d')];
    cache.set(key, { messages: first });
    cache.set(key, { messages: next });
    const saved = cache.get<{ messages: typeof next }>(key)?.data.messages;
    expect(saved).toEqual(next);
    expect(saved?.[0]).toBe(first[1]);
    expect(saved?.[1]).not.toBe(first[2]);
    expect(saved?.[1]?.reactions).toBe(first[2]?.reactions);
  });

  it('retains positional matching when an array has duplicate or missing IDs', () => {
    const a = { id: 'a' };
    const b = { id: 'b' };
    for (const extra of [{ id: 'a' }, { id: 'b' }, {}]) {
      for (const [prev, next] of [
        [[a, b, extra], [{ ...b }, { ...a }]],
        [[a, b], [{ ...b }, { ...a }, extra]],
      ] as const) {
        const cache = new ReadCache();
        cache.set(contacts, prev);
        cache.set(contacts, next);
        const saved = cache.get<readonly unknown[]>(contacts)?.data;
        expect(saved).toEqual(next);
        expect(saved?.[0]).not.toBe(b);
        expect(saved?.[1]).not.toBe(a);
      }
    }
  });

  it('shares an early read and publishes its answer once', async () => {
    const cache = new ReadCache();
    const started = vi.fn(() => Promise.resolve(['one']));
    const changed = vi.fn();
    const first = cache.load(contacts, started, true);
    const off = cache.subscribe(contacts, changed);
    const second = cache.load(contacts, started);
    expect(await Promise.all([first, second])).toEqual([true, true]);
    expect(started).toHaveBeenCalledTimes(1);
    expect(changed).toHaveBeenCalledTimes(1);
    expect(cache.get(contacts)?.data).toEqual(['one']);
    off();
    expect(cache.observed(contacts)).toBe(false);
  });

  it('cannot replace an updated page with an older answer, even after another read finishes', async () => {
    const cache = new ReadCache();
    const { promise, resolve } = Promise.withResolvers<number>();
    const older = cache.load(contacts, () => promise);
    cache.invalidate('contacts.list');
    expect(await cache.load(contacts, () => Promise.resolve(2))).toBe(true);
    resolve(1);
    expect(await older).toBe(false);
    expect(cache.get(contacts)?.data).toBe(2);
  });

  it('keeps an acknowledged save when a prepared detail read finishes late', async () => {
    const cache = new ReadCache();
    const key = ReadCache.key('contacts.get', { id: 'one' });
    const stale = Promise.withResolvers<{ version: number }>();
    cache.prepare(key, () => stale.promise);
    const joined = cache.load(key, () => Promise.reject(new Error('expected a shared read')));
    cache.set(key, { version: 2 }, { supersedeRead: true });
    stale.resolve({ version: 1 });
    expect(await joined).toBe(false);
    expect(cache.get(key)?.data).toEqual({ version: 2 });
  });

  it('keeps a pending list read when a local change updates one of its rows', async () => {
    const cache = new ReadCache();
    const pending = Promise.withResolvers<string[]>();
    const fresh = cache.load(contacts, () => pending.promise);
    cache.set(contacts, ['one']);
    pending.resolve(['one', 'two']);
    expect(await fresh).toBe(true);
    expect(cache.get(contacts)?.data).toEqual(['one', 'two']);
  });

  it('leaves a failed speculative read for a normal request to retry', async () => {
    const cache = new ReadCache();
    const fail = () => Promise.reject(new Error('offline'));
    expect(await cache.load(contacts, fail, true)).toBe(false);
    expect(cache.get(contacts)).toBeUndefined();
    await expect(cache.load(contacts, fail)).rejects.toThrow('offline');
    expect(await cache.load(contacts, () => Promise.resolve(3))).toBe(true);
  });

  it('keeps live subscriptions, inbox state and recent rows as lists grow', () => {
    const cache = new ReadCache();
    const inbox = ReadCache.key('conversations.screen', {});
    const key = (id: number) => ReadCache.key('contacts.get', { id });
    cache.set(inbox, { unread: true });
    cache.seed(key(0), 0);
    const off = cache.subscribe(key(0), () => undefined);
    for (let i = 1; i <= 500; i++) cache.seed(key(i), i);
    expect(cache.get(key(1))).toBeUndefined();
    expect(cache.get(key(0))?.data).toBe(0);
    expect(cache.get(key(500))?.data).toBe(500);
    expect(cache.get(inbox)?.data).toEqual({ unread: true });
    off();
    cache.seed(key(501), 501);
    expect(cache.get(key(0))).toBeUndefined();
  });

  it('ignores email delivery for independent readers and refreshes when an interested reader joins', () => {
    const cache = new ReadCache();
    const key = ReadCache.key('calendars.bookings.list', { pages: 'all' });
    cache.seed(key, []);
    const changed = vi.fn();
    cache.subscribe(key, changed, { independentOfEmailDelivery: true });
    cache.changedLive('email-and-message');
    expect(changed).not.toHaveBeenCalled();
    cache.subscribe(key, () => undefined);
    cache.changedLive('email-and-message');
    expect(changed).toHaveBeenCalledTimes(1);
    expect(cache.get(key)?.at).toBe(0);
  });

  it('isolates account, workspace, user, operator and host scopes across session changes', () => {
    const cache = cacheFor(session, 'A');
    cache.set(contacts, ['one']);
    expect(cacheFor({ ...session, token: 'renewed' }, 'A')).toBe(cache);
    expect(cacheFor(session, 'B').get(contacts)).toBeUndefined();
    expect(cacheFor(session, null).get(contacts)).toBeUndefined();
    for (const next of [{ ...session, userId: 'two' }, { ...session, operator: true as const }, { ...session, host: 'second.example' }]) {
      cacheFor(session, 'A').set(contacts, ['one']);
      expect(cacheFor(next, 'A').get(contacts)).toBeUndefined();
      expect(cacheFor(session, 'A').get(contacts)).toBeUndefined();
    }
    cacheFor(session, 'A').set(contacts, ['one']);
    clearCaches();
    expect(cacheFor(session, 'A').get(contacts)).toBeUndefined();
  });
});
