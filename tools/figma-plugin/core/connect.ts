// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { MadopsError, read, type Place, type Transport } from './api.ts';

export interface SubAccount {
  id: string;
  name: string;
  paused: boolean;
}

export interface SubAccountPage {
  subAccounts: SubAccount[];
  cursor: string | null;
  count: number;
}

export type Reach =
  | { kind: 'one'; subAccount: SubAccount }
  | { kind: 'several'; page: SubAccountPage }
  | { kind: 'unnamed' };

const UPLOAD = 'media.files.upload';

interface Session {
  subAccountId: string | null;
  may: string[];
}

async function session(transport: Transport, place: Place): Promise<Session> {
  const data = (await read(transport, place, 'session.get', { tools: [UPLOAD] })) as (Partial<Session> & { principal?: unknown }) | null;
  if (typeof data?.principal !== 'object' || data.principal === null) throw new Error(`${place.address} did not answer as madOps does. Try again in a minute.`);
  return { subAccountId: data.subAccountId ?? null, may: data.may ?? [] };
}

export async function subAccounts(transport: Transport, place: Place, search: string, cursor: string | null = null): Promise<SubAccountPage> {
  const data = (await read(transport, place, 'clients.list', { limit: 100, ...(search.trim() ? { q: search.trim() } : {}), ...(cursor === null ? {} : { cursor }) })) as {
    clients: { id: string; name: string; pausedAt: string | null }[];
    cursor: string | null;
    count: number;
  };
  return { subAccounts: data.clients.map((c) => ({ id: c.id, name: c.name, paused: c.pausedAt !== null })), cursor: data.cursor || null, count: data.count };
}

async function named(transport: Transport, place: Place, id: string): Promise<SubAccount> {
  try {
    const data = (await read(transport, { ...place, subAccountId: id }, 'clients.get', { id })) as { name: string; pausedAt: string | null };
    return { id, name: data.name, paused: data.pausedAt !== null };
  } catch (error) {
    if (!(error instanceof MadopsError) || error.code !== 'forbidden') throw error;
    throw new Error('This API key can’t tell which Sub-account it works in. In madOps, make a key that can also view Sub-accounts, so you always see where files go.', { cause: error });
  }
}

export async function reachOf(transport: Transport, place: Place): Promise<Reach> {
  let own: string | null;
  try {
    own = (await session(transport, place)).subAccountId;
  } catch (error) {
    if (!place.subAccountId && error instanceof MadopsError && error.code === 'not_found') return { kind: 'unnamed' };
    throw error;
  }
  if (own !== null) return { kind: 'one', subAccount: await named(transport, place, own) };
  const page = await subAccounts(transport, place, '');
  const [only] = page.subAccounts;
  return only && page.count === 1 ? { kind: 'one', subAccount: only } : { kind: 'several', page };
}

export const subAccountIdIn = (text: string): string | undefined => /(?:^|\/s\/)([\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12})(?:$|[/?#])/i.exec(text.trim())?.[1]?.toLowerCase();

export async function checkUpload(transport: Transport, place: Place, name: string): Promise<void> {
  const { may } = await session(transport, place);
  if (!may.includes(UPLOAD)) throw new Error(`This API key can’t add files to ${name}. In madOps, make a key that can create in the media library.`);
}
