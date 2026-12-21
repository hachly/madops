// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Session, SubAccountRef } from './session.ts';

const BASE = '/__dev/sign-in';

export interface DevUser {
  id: string;
  name: string;
  subAccounts: SubAccountRef[];
}

interface World {
  subAccounts: { id: string; name: string; accountId: string }[];
  users: { id: string; name: string; accountId: string; reaches: string[] }[];
}

export const localDemo = import.meta.env.MODE === 'demo' && window.location.hostname === '127.0.0.1';
export const devSignInAvailable = import.meta.env.DEV || localDemo;

export async function devUsers(): Promise<DevUser[]> {
  const response = await fetch(`${BASE}/world`);
  if (!response.ok) throw new Error(`The development sign-in answered ${response.status}`);
  const world = (await response.json()) as World;
  return world.users.map((user) => ({
    id: user.id,
    name: user.name,
    subAccounts: world.subAccounts.filter((sub) => sub.accountId === user.accountId && user.reaches.includes(sub.name)).map(({ id, name }) => ({ id, name })),
  }));
}

export async function devSignIn(user: DevUser): Promise<Session> {
  const response = await fetch(`${BASE}/token?${new URLSearchParams({ as: user.name, surface: 'rest' }).toString()}`);
  const body = (await response.json()) as { token?: string; host?: string; error?: string };
  if (!response.ok || !body.token || !body.host) throw new Error(body.error ?? `The development sign-in answered ${response.status}`);
  return { token: body.token, host: body.host, userId: user.id, userName: user.name, subAccounts: user.subAccounts, via: 'dev' };
}

export async function renewDevSession(session: Session): Promise<Session | null> {
  try {
    return await devSignIn({ id: session.userId, name: session.userName, subAccounts: session.subAccounts });
  } catch {
    return null;
  }
}
