// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Toast } from '@mados/ui';
import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from 'react';
import { toppingUpFixes, walletStop } from '@mados/shared';
import { useRouter } from '@tanstack/react-router';
import { useApp } from '../app-context.tsx';
import { MayTopUp } from './scope.tsx';

export interface ToastMessage {
  message: string;
  tone?: 'neutral' | 'danger';
  reason?: string | undefined;
  actionLabel?: string;
  onAction?: () => void;
}

const ToastContext = createContext<((toast: ToastMessage | null) => void) | null>(null);

const SHOWN_MS = 10_000;
const CONFIRMED_MS = 4_000;
const ON_AGENCY = /paused on the agency's side/i;

export function ToastProvider({ children }: { children: ReactNode }) {
  const { t } = useApp();
  const [toast, setToast] = useState<(ToastMessage & { key: number; accountPays?: boolean }) | null>(null);
  const router = useRouter();
  const show = useCallback(
    (next: ToastMessage | null) => {
      let accountPays = false;
      if (next?.reason && next.onAction === undefined && toppingUpFixes(next.reason)) {
        const back = `${window.location.pathname}${window.location.search}`;
        const client = walletStop(next.reason) === 'client-wallet-empty';
        accountPays = !client;
        const subAccountId = /^\/s\/([^/]+)\//.exec(window.location.pathname)?.[1];
        next = {
          ...next,
          actionLabel: t('conversations.notSent.topUp'),
          onAction: () =>
            void (subAccountId ? router.navigate({ to: '/s/$subAccountId/wallet', params: { subAccountId }, search: { topUp: true, back, ...(client ? { clientWallet: true } : {}) } }) : router.navigate({ to: '/agency/wallet', search: { topUp: true, back } })),
        };
      }
      setToast(next ? { ...next, key: Date.now(), accountPays } : null);
    },
    [router, t],
  );

  useEffect(() => {
    if (!toast) return;
    const timer = window.setTimeout(() => setToast(null), toast.onAction || toast.tone === 'danger' ? SHOWN_MS : CONFIRMED_MS);
    return () => window.clearTimeout(timer);
  }, [toast]);

  const value = useMemo(() => show, [show]);
  const shown = ({ key, message, tone, actionLabel, onAction }: Pick<ToastMessage, 'message' | 'tone'> & { key: number; actionLabel?: string | undefined; onAction?: (() => void) | undefined }) => (
    <Toast
      key={key}
      data-testid="toast"
      message={message}
      tone={tone ?? 'neutral'}
      actionLabel={actionLabel}
      onAction={
        onAction
          ? () => {
              setToast(null);
              onAction();
            }
          : undefined
      }
      closeLabel={t('shell.close')}
      onClose={() => setToast(null)}
    />
  );
  return (
    <ToastContext.Provider value={value}>
      {children}
      {toast?.accountPays ? <MayTopUp>{(may) => (may === undefined ? null : shown(may ? { ...toast, message: ON_AGENCY.test(toast.message) ? t('conversations.notSent.walletEmpty') : toast.message } : { ...toast, onAction: undefined, actionLabel: undefined }))}</MayTopUp> : toast ? shown(toast) : null}
    </ToastContext.Provider>
  );
}

export function useToast(): (toast: ToastMessage | null) => void {
  const value = useContext(ToastContext);
  if (!value) throw new Error('useToast needs a ToastProvider above it');
  return value;
}
