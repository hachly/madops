// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useRouterState } from '@tanstack/react-router';
import { useCallback, useEffect, useState, type ReactNode } from 'react';
import { ApiProvider, useSession } from '../api/api-context.tsx';
import { useAllowed, useBoot, useBootSession } from '../api/boot.ts';
import { isSingleBusiness, subAccountRef, type Session, type SubAccountRef } from '../api/session.ts';
import { useApp } from '../app-context.tsx';

export function AccountScope({ children }: { children: ReactNode }) {
  const { session } = useSession();
  if (!session) return null;
  return (
    <ApiProvider session={session} subAccountId={null}>
      {children}
    </ApiProvider>
  );
}

export function MayTopUp({ children }: { children: (may: boolean | undefined) => ReactNode }) {
  return <AccountScope><AskedTopUp>{children}</AskedTopUp></AccountScope>;
}

function AskedTopUp({ children }: { children: (may: boolean | undefined) => ReactNode }) {
  const { allowed, failed } = useAllowed(['wallet.topups.create']);
  return <>{children(failed ? false : allowed?.has('wallet.topups.create'))}</>;
}

export function useAccountStaff(): boolean | null {
  const boot = useBoot();
  if (boot.data) return boot.data.may.includes('clients.list');
  return boot.error?.code === 'forbidden' ? false : null;
}

const read = (key: string): string | null => {
  try {
    return window.localStorage.getItem(key);
  } catch {
    return null;
  }
};

const write = (key: string, value: string) => {
  try {
    window.localStorage.setItem(key, value);
  } catch {
  }
};

const recentKey = (userId: string) => `madops.recent.${userId}`;

export function readRecent(userId: string): string[] {
  try {
    const parsed: unknown = JSON.parse(read(recentKey(userId)) ?? '[]');
    return Array.isArray(parsed) ? parsed.filter((id): id is string => typeof id === 'string') : [];
  } catch {
    return [];
  }
}

export function touchRecent(userId: string, subAccountId: string): void {
  write(recentKey(userId), JSON.stringify([subAccountId, ...readRecent(userId).filter((id) => id !== subAccountId)].slice(0, 50)));
}

export function byRecent<T extends SubAccountRef>(userId: string, subAccounts: readonly T[]): T[] {
  const recent = readRecent(userId);
  const rank = (id: string) => {
    const at = recent.indexOf(id);
    return at === -1 ? Number.MAX_SAFE_INTEGER : at;
  };
  return [...subAccounts].sort((a, b) => rank(a.id) - rank(b.id) || a.name.localeCompare(b.name));
}

const menuKey = (userId: string) => `madops.menu.${userId}`;

export function useMenuCollapsed(userId: string | null, brandCollapsed: boolean): [boolean, (collapsed: boolean) => void] {
  const own = () => (userId ? read(menuKey(userId)) : null);
  const [choice, setChoice] = useState<string | null>(own);
  useEffect(() => setChoice(own()), [userId]);
  const set = useCallback(
    (collapsed: boolean) => {
      const value = collapsed ? 'collapsed' : 'open';
      if (userId) write(menuKey(userId), value);
      setChoice(value);
    },
    [userId],
  );
  return [choice === null ? brandCollapsed : choice === 'collapsed', set];
}

function SessionSync() {
  const { session, setSession } = useSession();
  const current = useBootSession(true);
  const fresh = current.data?.subAccounts;
  const account = current.data?.account;
  const brandName = current.data?.brand?.name;
  useEffect(() => {
    if (!fresh || !account || !session) return;
    const next = fresh.map(subAccountRef);
    const kept = { name: account.name, kind: account.kind };
    if (JSON.stringify(next) !== JSON.stringify(session.subAccounts) || session.account?.kind !== kept.kind || session.account.name !== kept.name || session.brand?.name !== brandName) {
      const updated: Session = { ...session, subAccounts: next, account: kept };
      if (brandName) updated.brand = { name: brandName };
      else delete updated.brand;
      setSession(updated);
    }
  }, [fresh, account, brandName, session, setSession]);
  return null;
}

export function StaffProbe({ onResult }: { onResult: (staff: boolean | null) => void }) {
  const staff = useAccountStaff();
  useEffect(() => onResult(staff), [staff, onResult]);
  return null;
}

export function BootRead({ syncSession = false }: { syncSession?: boolean }) {
  const pathname = useRouterState({ select: (state) => state.location.pathname });
  return syncSession ? <SessionSync key={pathname} /> : <ScopeBoot key={pathname} />;
}

function ScopeBoot() {
  useBoot(true);
  return null;
}

export function useStaff(): { staff: boolean | null; probe: ReactNode } {
  const [staff, setStaff] = useState<boolean | null>(null);
  return {
    staff,
    probe: (
      <AccountScope>
        <StaffProbe onResult={setStaff} />
      </AccountScope>
    ),
  };
}

export function AudienceSync() {
  const { session } = useSession();
  const { setVariant } = useApp();
  const single = isSingleBusiness(session);
  useEffect(() => setVariant(single ? 'single' : null), [single, setVariant]);
  return null;
}
