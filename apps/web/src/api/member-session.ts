// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Session } from './session.ts';

const KEY = (slug: string) => `madops.member.${slug}`;

export type MemberSession = Session;

function isMemberSession(value: unknown): value is MemberSession {
  if (typeof value !== 'object' || value === null) return false;
  const v = value as Record<string, unknown>;
  return typeof v['token'] === 'string' && typeof v['host'] === 'string' && typeof v['userId'] === 'string';
}

export function readMemberSession(slug: string): MemberSession | null {
  try {
    const saved = window.sessionStorage.getItem(KEY(slug));
    const value: unknown = saved ? JSON.parse(saved) : null;
    return isMemberSession(value) ? value : null;
  } catch {
    return null;
  }
}

export function writeMemberSession(slug: string, session: MemberSession | null): void {
  try {
    if (session) window.sessionStorage.setItem(KEY(slug), JSON.stringify(session));
    else window.sessionStorage.removeItem(KEY(slug));
  } catch {
  }
}

export async function devMemberSignIn(subAccount: string, contactId: string, name: string): Promise<MemberSession> {
  const response = await fetch(`/__dev/sign-in/token?${new URLSearchParams({ member: contactId, subAccount, surface: 'rest' }).toString()}`);
  const body = (await response.json()) as { token?: string; host?: string; error?: string };
  if (!response.ok || !body.token || !body.host) throw new Error(body.error ?? `The development sign-in answered ${response.status}`);
  return { token: body.token, host: body.host, userId: contactId, userName: name, subAccounts: [], via: 'dev' };
}
