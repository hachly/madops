// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, cn } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { Wallet } from 'lucide-react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { useMay } from '../shared/may.tsx';
import { AccountScope } from './scope.tsx';

const WALLET = ['wallet.get'] as const;

export function WalletBalance({ subAccountId }: { subAccountId: string | null }) {
  const atAccount = useMay(WALLET);
  const here = useMay(WALLET);
  const account = atAccount.may?.has('wallet.get') ?? false;
  return (
    <>
      <AccountScope>{atAccount.probe}</AccountScope>
      {atAccount.may !== undefined && !account ? here.probe : null}
      {account ? (
        <AccountScope>
          <Balance subAccountId={subAccountId} />
        </AccountScope>
      ) : here.may?.has('wallet.get') ? (
        <Balance subAccountId={subAccountId} />
      ) : null}
    </>
  );
}

function Balance({ subAccountId }: { subAccountId: string | null }) {
  const { t, format } = useApp();
  const read = useToolQuery('wallet.get', {});
  const own = read.data?.subAccountWallet ?? null;
  const shown = read.data?.account ? { amount: read.data.account.balance, paused: read.data.account.paused, level: read.data.account.alertLevel } : own ? { amount: own.available, paused: own.paused, level: own.alertLevel } : null;
  if (!shown) return null;
  const low = shown.paused || (shown.level != null && shown.amount.amountMicros < shown.level.amountMicros);
  const amount = format.micros(shown.amount.amountMicros, shown.amount.currency);
  return (
    <Button asChild variant="ghost" className={cn('gap-1.5 rounded-full border px-3', low ? 'border-danger bg-danger-soft text-danger hover:bg-danger-soft' : 'border-accent-border bg-accent-soft text-text-accent hover:bg-selected hover:text-text-accent max-sm:border-transparent max-sm:bg-transparent max-sm:text-text-secondary')}>
      {subAccountId ? (
        <Link to="/s/$subAccountId/wallet" params={{ subAccountId }} aria-label={t('shell.wallet.label', { amount })} data-testid="top-bar-wallet" data-low={low ? 'true' : undefined}>
          <Icon icon={Wallet} size="sm" />
          <span className="hidden font-mono font-semibold sm:inline">{amount}</span>
        </Link>
      ) : (
        <Link to="/agency/wallet" aria-label={t('shell.wallet.label', { amount })} data-testid="top-bar-wallet" data-low={low ? 'true' : undefined}>
          <Icon icon={Wallet} size="sm" />
          <span className="hidden font-mono font-semibold sm:inline">{amount}</span>
        </Link>
      )}
    </Button>
  );
}
