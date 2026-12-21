// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Network } from '@mados/code-runtime';
import type { LookupResult, SendResult } from '@mados/engine';
import type { SocialNetwork, SocialPayload } from '../providers.ts';
import type { Grant, Keeper, RefreshPolicy, Tokens } from './grants.ts';
import { Trouble, Unreached } from './http.ts';
import type { SignIn } from '@mados/networks';
import type { Stages } from './stages.ts';
import type { ImageVariants } from './variants.ts';

export function readToOf(posts: readonly { publishedAt: string }[], more: boolean): { readTo?: string } {
  if (!more) return {};
  let oldest = Number.POSITIVE_INFINITY;
  for (const p of posts) {
    const at = Date.parse(p.publishedAt);
    if (Number.isFinite(at) && at < oldest) oldest = at;
  }
  return { readTo: new Date(Number.isFinite(oldest) ? oldest : 8.64e15).toISOString() };
}

export const POST_PAGES = 5;

export interface PostsPage {
  items: Record<string, unknown>[];
  next: string | null;
}

export async function pagedPosts(
  read: (cursor: string | null) => Promise<PostsPage>,
  size: number,
  idOf: (item: Record<string, unknown>) => string | undefined,
  timeOf: (item: Record<string, unknown>) => number | undefined,
  since: string | undefined,
  pages = POST_PAGES,
): Promise<{ items: Record<string, unknown>[]; more: boolean }> {
  const items: Record<string, unknown>[] = [];
  const ids = new Set<string>();
  const until = since === undefined ? Number.NaN : Date.parse(since);
  let cursor: string | null = null;
  for (let page = 1; ; page++) {
    const got = await read(cursor);
    let added = 0;
    let oldest = Number.POSITIVE_INFINITY;
    for (const item of got.items) {
      const id = idOf(item);
      if (id !== undefined && ids.has(id)) continue;
      if (id !== undefined) ids.add(id);
      items.push(item);
      added++;
      const at = timeOf(item);
      if (at !== undefined && Number.isFinite(at) && at < oldest) oldest = at;
    }
    if (got.next === null) return { items, more: got.items.length >= size };
    if (page >= pages || added === 0 || !Number.isFinite(until) || oldest <= until) return { items, more: true };
    cursor = got.next;
  }
}

export function graphNext(body: Record<string, unknown>): string | null {
  const paging = body['paging'];
  if (paging === null || typeof paging !== 'object') return null;
  const { next, cursors } = paging as { next?: unknown; cursors?: unknown };
  const after = cursors !== null && typeof cursors === 'object' ? (cursors as { after?: unknown }).after : undefined;
  return typeof next === 'string' && typeof after === 'string' && after !== '' ? after : null;
}

export interface AppCredentials {
  clientId: string;
  clientSecret: string;
  comments?: boolean;
}

export interface AdapterDeps {
  network: Network;
  keeper: Keeper;
  signIn: SignIn;
  stages: Stages;
  now: () => number;
  variants?: ImageVariants;
}

export interface Access {
  grant: Grant;
  tokens: Tokens;
  renew(): Promise<Tokens>;
}

export interface Committed {
  result: SendResult;
  url?: string;
  processing?: boolean;
}

export interface CommitContext {
  mayWrite(): boolean;
  remember(state: Readonly<Record<string, unknown>>): Promise<void>;
}

export interface LiveNetwork<Staged = unknown> extends SocialNetwork {
  policy: RefreshPolicy;
  stage(access: Access, ref: string, payload: SocialPayload, signal: AbortSignal): Promise<Staged>;
  stageSeconds(payload: SocialPayload): number;
  commit(access: Access, ref: string, staged: Staged, payload: SocialPayload, context: CommitContext): Promise<Committed>;
  find(access: Access, ref: string, state: Readonly<Record<string, unknown>>, payload: SocialPayload | null, since: number): Promise<LookupResult | { providerId: string; url: string }>;
  comment?(access: Access, ref: string, postId: string, text: string): Promise<{ id: string }>;
}

export const RESTAGE = 'restage';

export function beforeWrite(error: unknown): SendResult {
  if (error instanceof Trouble) {
    switch (error.kind) {
      case 'revoked':
        return { status: 'refused', reason: error.message, code: 'revoked' };
      case 'throttled':
        return { status: 'throttled', ...(error.retryAfterSeconds === undefined ? {} : { retryAfterSeconds: error.retryAfterSeconds }) };
      case 'unavailable':
        return { status: 'unavailable', ...(error.retryAfterSeconds === undefined ? {} : { retryAfterSeconds: error.retryAfterSeconds }) };
      default:
        return { status: 'refused', reason: error.message, ...(error.code === undefined ? {} : { code: error.code }) };
    }
  }
  if (error instanceof Unreached) return { status: 'unavailable' };
  return { status: 'refused', reason: error instanceof Error ? error.message : String(error) };
}

export function afterWrite(error: unknown): SendResult {
  if (error instanceof Trouble) {
    if (error.kind === 'unavailable') return { status: 'uncertain' };
    return beforeWrite(error);
  }
  if (error instanceof Unreached) return error.before ? { status: 'not_written' } : { status: 'uncertain' };
  return { status: 'uncertain' };
}
