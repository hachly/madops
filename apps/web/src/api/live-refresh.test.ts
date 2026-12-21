// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { liveRefresh } from './live-refresh.ts';
import { ReadCache } from './read-cache.ts';

const notice = (...kinds: string[]) => ({
  changes: kinds.map(kind => ({ kind, id: 'one', version: 2, tombstone: false })),
  many: [],
});

function watch(cache: ReadCache, name: string) {
  const key = ReadCache.key(name, {});
  cache.set(key, []);
  const read = vi.fn(() => cache.set(key, []));
  cache.subscribe(key, () => {
    if (!cache.get(key)?.at) read();
  });
  return read;
}

beforeEach(() => { vi.useFakeTimers({ now: 10_000 }); });
afterEach(() => { vi.useRealTimers(); });

describe('live refresh', () => {
  it('coalesces related changes and skips fresh reads in the following full update', () => {
    const cache = new ReadCache();
    const refresh = liveRefresh(cache, () => false);
    const contacts = watch(cache, 'contacts.list');
    const company = watch(cache, 'companies.get');
    const other = watch(cache, 'session.boot');
    const onLive = vi.fn();
    cache.onLive(onLive);
    refresh.changed(null);
    refresh.changed(notice('contact'));
    refresh.changed(notice('contact'));
    refresh.changed({ changes: [], many: ['company'] });
    vi.advanceTimersByTime(199);
    expect(contacts).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(1);
    expect(contacts).toHaveBeenCalledTimes(2);
    expect(company).toHaveBeenCalledTimes(2);
    expect(other).toHaveBeenCalledTimes(1);
    expect(onLive).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(800);
    expect(contacts).toHaveBeenCalledTimes(2);
    expect(company).toHaveBeenCalledTimes(2);
    expect(other).toHaveBeenCalledTimes(2);
    expect(onLive).toHaveBeenCalledTimes(2);
  });

  it('refreshes an earlier record again if a later change has unknown dependencies', () => {
    const cache = new ReadCache();
    const refresh = liveRefresh(cache, () => false);
    const contacts = watch(cache, 'contacts.get');
    refresh.changed(null);
    vi.advanceTimersByTime(500);
    refresh.changed(notice('contact'));
    expect(contacts).toHaveBeenCalledTimes(2);
    refresh.changed(null);
    vi.advanceTimersByTime(500);
    expect(contacts).toHaveBeenCalledTimes(3);
  });

  it('never starts an extra conversation open or interrupts an ongoing list read', async () => {
    const cache = new ReadCache();
    const refresh = liveRefresh(cache, () => false);
    const open = watch(cache, 'conversations.get');
    const messages = watch(cache, 'conversations.messages.list');
    const list = watch(cache, 'conversations.list');
    refresh.changed(null);
    const loading = cache.load(ReadCache.key('conversations.list', {}), () => Promise.resolve([]));
    refresh.changed(notice('email', 'message'));
    vi.advanceTimersByTime(200);
    expect(open).toHaveBeenCalledTimes(1);
    expect(messages).toHaveBeenCalledTimes(2);
    expect(list).toHaveBeenCalledTimes(1);
    expect(await loading).toBe(true);
    vi.advanceTimersByTime(800);
    expect(list).toHaveBeenCalledTimes(2);
    expect(open).toHaveBeenCalledTimes(2);
  });

  it('keeps menu and session reads during inbox edits but rechecks on a permission change, removal or reconnect', () => {
    const cache = new ReadCache();
    const refresh = liveRefresh(cache, () => false);
    const boot = watch(cache, 'session.boot');
    const menu = watch(cache, 'menu.layout.get');
    const unread = watch(cache, 'conversations.list');
    const attention = watch(cache, 'needs-attention.list');
    refresh.changed(notice('contact', 'message', 'conversation'));
    expect(unread).toHaveBeenCalledTimes(1);
    expect(attention).toHaveBeenCalledTimes(1);
    refresh.changed(notice('draft'));
    refresh.changed(notice('email', 'message'));
    vi.advanceTimersByTime(1_000);
    expect(boot).not.toHaveBeenCalled();
    expect(menu).not.toHaveBeenCalled();
    refresh.changed(notice('message'));
    refresh.changed(notice('role'));
    vi.advanceTimersByTime(1_000);
    expect(boot).toHaveBeenCalledTimes(1);
    refresh.changed({ changes: [{ kind: 'contact', id: 'one', version: 3, tombstone: true }], many: [] });
    vi.advanceTimersByTime(1_000);
    expect(boot).toHaveBeenCalledTimes(2);
    refresh.changed(null);
    vi.advanceTimersByTime(1_000);
    expect(menu).toHaveBeenCalledTimes(3);
  });

  it('holds work while hidden, catches up once and cancels both timers on exit', () => {
    const cache = new ReadCache();
    let hidden = false;
    const refresh = liveRefresh(cache, () => hidden);
    const tasks = watch(cache, 'tasks.list');
    refresh.changed(null);
    refresh.changed(notice('task'));
    hidden = true;
    refresh.shown();
    refresh.changed(notice('task'));
    vi.advanceTimersByTime(2_000);
    expect(tasks).toHaveBeenCalledTimes(1);
    hidden = false;
    refresh.shown();
    refresh.shown();
    expect(tasks).toHaveBeenCalledTimes(2);
    refresh.changed(notice('task'));
    refresh.stop();
    vi.advanceTimersByTime(2_000);
    expect(tasks).toHaveBeenCalledTimes(2);
  });
});
