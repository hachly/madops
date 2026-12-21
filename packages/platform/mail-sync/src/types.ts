// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { SenderAuthentication } from '@mados/shared';
import type { Bounce, OutgoingMail } from './mime.ts';

export const BACKFILL_DAYS = 30;

export const DAY_MS = 86_400_000;

export interface SyncedMail {
  id: string;
  folder: 'inbox' | 'sent';
  from: string;
  to: string[];
  cc?: string[];
  bcc?: string[];
  authentication?: SenderAuthentication;
  bounce?: Bounce;
  automated?: boolean;
  subject: string;
  text: string;
  html?: string | null;
  at: string;
  threadId?: string;
  messageId?: string;
  inReplyTo?: string;
  references?: string[];
  ours?: string;
}

export interface Grant {
  access: string;
  expiresInSeconds: number;
  refresh: string | null;
  scopes: string[];
  idToken: string | null;
}

export interface Who {
  address: string;
  userId: string;
}

export interface Watch {
  id: string | null;
  until: number;
  clientState: string | null;
}

export interface Pulled {
  mail: (Omit<SyncedMail, 'ours'> & { matches: string[] })[];
  cursor: string;
  more: boolean;
  backlog: number;
}

export interface Answers {
  providerId: string;
  threadId?: string | undefined;
  messageId?: string | undefined;
  references?: readonly string[] | undefined;
}

export type Outgoing = OutgoingMail & { ref: string; answers?: Answers | undefined };

export type SendOutcome =
  | { status: 'sent'; providerId: string }
  | { status: 'refused'; reason: string; code?: string }
  | { status: 'uncertain' }
  | { status: 'not_written' }
  | { status: 'throttled'; retryAfterSeconds?: number };

export interface MailProvider {
  readonly name: 'gmail' | 'outlook';
  authorizeUrl(input: { state: string; redirectUri: string }): string;
  exchange(code: string, now: number): Promise<Grant>;
  refresh(refreshToken: string, now: number): Promise<Grant>;
  identify(access: string, grant: Grant, now: number): Promise<Who>;
  allows(scopes: readonly string[]): { read: boolean; send: boolean };
  watch(access: string, current: { id: string | null; until: number | null }, now: number): Promise<Watch>;
  unwatch(access: string, watchId: string | null, now: number): Promise<void>;
  revoke(refreshToken: string, now: number): Promise<void>;
  pull(access: string, cursor: string | null, now: number, backfillFrom: number): Promise<Pulled>;
  probe(access: string, cursor: string | null, now: number): Promise<boolean>;
  send(access: string, mail: Outgoing, hooks: { record(match: string): Promise<void>; discard(match: string): Promise<void>; mayWrite(): boolean }, now: number): Promise<SendOutcome>;
  find?(access: string, messageId: string, now: number): Promise<string | null>;
}
