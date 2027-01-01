// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface SubAccountRef {
  id: string;
  name: string;
  otherBrand?: boolean;
}

export function subAccountRef({ id, name, otherBrand }: SubAccountRef): SubAccountRef {
  return { id, name, otherBrand: otherBrand === true };
}

export interface Session {
  token: string;
  host: string;
  userId: string;
  userName: string;
  subAccounts: SubAccountRef[];
  account?: { name: string; kind: 'agency' | 'single-business' };
  brand?: { name: string };
  via: 'dev' | 'oidc';
  operator?: true;
  refresh?: Refresh;
}

export function sameSessionUser(current: Session | null, original: Session): current is Session {
  return current !== null && current.userId === original.userId && current.host === original.host &&
    current.via === original.via && current.operator === original.operator;
}

export interface Refresh {
  token: string;
  endpoint: string;
  clientId: string;
}

function isRefresh(value: unknown): value is Refresh {
  if (typeof value !== 'object' || value === null) return false;
  const v = value as Record<string, unknown>;
  return typeof v['token'] === 'string' && typeof v['endpoint'] === 'string' && typeof v['clientId'] === 'string';
}

export const SESSION_KEY = 'madops.session';

function isSession(value: unknown): value is Session {
  if (typeof value !== 'object' || value === null) return false;
  const v = value as Record<string, unknown>;
  return (
    typeof v['token'] === 'string' &&
    typeof v['host'] === 'string' &&
    typeof v['userId'] === 'string' &&
    typeof v['userName'] === 'string' &&
    Array.isArray(v['subAccounts']) &&
    (v['via'] === 'dev' || v['via'] === 'oidc') &&
    (v['refresh'] === undefined || isRefresh(v['refresh']))
  );
}

function framed(): boolean {
  try {
    return window.self !== window.top;
  } catch {
    return true;
  }
}

export function readSession(): Session | null {
  if (framed()) return null;
  try {
    const old = window.sessionStorage.getItem(SESSION_KEY);
    if (old !== null) {
      window.sessionStorage.removeItem(SESSION_KEY);
      if (window.localStorage.getItem(SESSION_KEY) === null) window.localStorage.setItem(SESSION_KEY, old);
    }
    const saved = window.localStorage.getItem(SESSION_KEY);
    const parsed: unknown = saved ? JSON.parse(saved) : null;
    return isSession(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

const REPLACED_KEY = 'madops.session.replaced';
const tag = (token: string): string => token.slice(-16);

function replacedTokens(): string[] {
  try {
    const value: unknown = JSON.parse(window.localStorage.getItem(REPLACED_KEY) ?? '[]');
    return Array.isArray(value) ? value.filter((t): t is string => typeof t === 'string') : [];
  } catch {
    return [];
  }
}

export function writeSession(session: Session | null): Session | null {
  if (framed()) return session;
  let kept = session;
  try {
    const saved = session === null ? null : readSession();
    if (session !== null && saved !== null && saved.token !== session.token) {
      const replaced = replacedTokens();
      if (saved.userId === session.userId && saved.host === session.host && replaced.includes(tag(session.token))) {
        const newer: Session = { ...session, token: saved.token };
        if (saved.refresh === undefined) delete newer.refresh;
        else newer.refresh = saved.refresh;
        kept = newer;
      } else {
        window.localStorage.setItem(REPLACED_KEY, JSON.stringify([tag(saved.token), ...replaced].slice(0, 8)));
      }
    }
    if (kept) window.localStorage.setItem(SESSION_KEY, JSON.stringify(kept));
    else {
      window.localStorage.removeItem(SESSION_KEY);
      window.localStorage.removeItem(REPLACED_KEY);
    }
  } catch {
  }
  return kept;
}

const DISCONNECTED_KEY = 'madops.session.disconnected';
const NOTE_MS = 60_000;

export interface Disconnected {
  host: string;
  domains: string[];
}

export function noteDisconnected(what: Disconnected): void {
  if (what.domains.length === 0) return;
  try {
    window.sessionStorage.setItem(DISCONNECTED_KEY, JSON.stringify({ ...what, at: Date.now() }));
  } catch {
  }
}

export function justDisconnected(): Disconnected | null {
  try {
    const saved = JSON.parse(window.sessionStorage.getItem(DISCONNECTED_KEY) ?? 'null') as (Disconnected & { at: number }) | null;
    return saved !== null && Date.now() - saved.at < NOTE_MS ? saved : null;
  } catch {
    return null;
  }
}

export const isSingleBusiness = (session: Session | null): boolean => session?.account?.kind === 'single-business';
