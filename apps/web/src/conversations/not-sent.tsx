// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { isWalletStop, toppingUpFixes, walletCannotPay, walletStop } from '@mados/shared';
import { Button, Icon, Notice } from '@mados/ui';
import { Link, useRouterState } from '@tanstack/react-router';
import { RotateCcw } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useAllowed, useBoot } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import { errorOf } from '../api/tools.ts';
import { AccountScope, MayTopUp } from '../shell/scope.tsx';
import { useToast } from '../shell/toasts.tsx';
import { placeMessage } from './thread-read.ts';
import { CONVERSATION_READS, NOT_SENT } from './types.ts';

export function useHere(): string {
  return useRouterState({ select: (s) => s.location.href });
}

export function TopUpLink({ reason, back: backTo, testId = 'message-top-up' }: { reason: string | null | undefined; back?: string; testId?: string }) {
  const here = useHere();
  if (!reason || !toppingUpFixes(reason)) return null;
  const stop = isWalletStop(reason) ? reason : walletStop(reason);
  return <FundingAction payer={stop === 'client-wallet-empty' ? 'business' : 'account'} paused={stop === 'sending-paused'} back={backTo ?? here} testId={testId} />;
}

export function NotSentWords({ reason }: { reason: string }) {
  const { t } = useApp();
  const words = NOT_SENT[reason];
  if (!words) return null;
  if (reason !== 'wallet-empty') return t(words);
  return <MayTopUp>{(may) => (may === undefined ? null : t(may ? 'conversations.notSent.walletEmpty' : words))}</MayTopUp>;
}

export interface WalletSend {
  channel: string;
  from?: string;
}

const SENDER_READS = ['own-providers.list', 'email-domains.list'] as const;

function usePaidSends(sends: readonly WalletSend[]): boolean {
  const { allowed, failed } = useAllowed(SENDER_READS);
  const may = (tool: string) => allowed?.has(tool) === true;
  const emails = sends.some((s) => s.channel === 'email');
  const own = useToolQuery('own-providers.list', may('own-providers.list') ? {} : null);
  const domains = useToolQuery('email-domains.list', emails && may('email-domains.list') ? {} : null);
  if (allowed === undefined && !failed) return false;
  const providers = own.data?.providers.filter((p) => p.status !== 'disconnected');
  const paid = (s: WalletSend): boolean => {
    if (s.channel === 'sms' || s.channel === 'mms') return !(providers ?? []).some((p) => p.kind === 'phone');
    if (s.channel !== 'email' || !providers || !domains.data) return false;
    const senders = domains.data.domains.flatMap((d) => d.senders);
    const from = s.from?.toLowerCase() ?? '';
    const sender = from ? senders.find((x) => x.address.toLowerCase() === from) : senders.find((x) => x.isSubAccountDefault);
    if (from && !sender) return false;
    return !(sender?.domainId && providers.some((p) => p.kind === 'email' && p.domainIds.includes(sender.domainId ?? '')));
  };
  return sends.some(paid);
}

export function WalletSendNotice({ sends, className }: { sends: readonly WalletSend[]; className?: string }) {
  const { t } = useApp();
  if (!usePaidSends(sends)) return null;
  return <WalletNotice description={t('conversations.walletNotice.description')} {...(className ? { className } : {})} />;
}

export function WalletNotice({ description, className }: { description: string; className?: string }) {
  const { t } = useApp();
  const boot = useBoot();
  const here = useHere();
  const canRead = boot.data?.may.includes('wallet.get') === true;
  const wallet = useToolQuery('wallet.get', canRead ? {} : null);
  const why = canRead ? walletCannotPay(wallet.data) : null;
  if (why === null) return null;
  const onAgency = why === 'wallet_empty' && boot.data?.session.account.kind !== 'single-business';
  return (
    <Notice
      tone="warning"
      title={<NotSentWords reason={onAgency ? 'wallet-empty' : 'client-wallet-empty'} />}
      description={onAgency ? <MayTopUp>{(may) => (may === undefined ? null : may ? description : t('conversations.walletNotice.agencyPaused'))}</MayTopUp> : description}
      action={
        <div className="max-w-64">
          <FundingAction payer={why === 'client_wallet_empty' ? 'business' : 'account'} paused={false} back={here} testId="wallet-send-notice-top-up" />
        </div>
      }
      {...(className ? { className } : {})}
      data-testid="wallet-send-notice"
    />
  );
}

type FundingProps = { back: string; testId: string };

function FundingAction({ payer, paused, back, testId }: FundingProps & { payer: 'account' | 'business'; paused: boolean }) {
  const { t } = useApp();
  const api = useApi();
  const boot = useBoot();
  const canRead = boot.data?.may.includes('wallet.get') === true;
  const wallet = useToolQuery('wallet.get', payer === 'business' && canRead ? {} : null);
  const { allowed, failed } = useAllowed(payer === 'business' && canRead ? ['wallet.client-topups.create'] : null);
  if (payer === 'account') return <AccountScope><AccountFunding businessId={api.subAccountId} paused={paused} back={back} testId={testId} /></AccountScope>;
  if (wallet.data?.subAccountWallet && allowed?.has('wallet.client-topups.create')) {
    return (
      <Button asChild size="sm" variant="secondary">
        <Link to="/s/$subAccountId/wallet" params={{ subAccountId: api.subAccountId }} search={{ topUp: true, clientWallet: true, back }} data-testid={testId}>
          {t('conversations.notSent.topUp')}
        </Link>
      </Button>
    );
  }
  if (boot.loading || (canRead && (wallet.loading || (!allowed && !failed)))) return null;
  return <span className="text-small" data-testid={testId + '-guidance'}>{t('conversations.notSent.askBusiness')}</span>;
}

function AccountFunding({ back, testId, businessId, paused }: FundingProps & { businessId: string; paused: boolean }) {
  const { t } = useApp();
  const boot = useBoot();
  const canRead = boot.data?.may.includes('wallet.get');
  const { allowed, failed } = useAllowed(canRead ? ['wallet.topups.create'] : null);
  const canTopUp = allowed?.has('wallet.topups.create') === true;
  const billing = useToolQuery('billing.get', canTopUp ? {} : null);
  if (boot.loading || (canRead && !allowed && !failed) || (canTopUp && billing.loading)) return null;
  if (billing.data?.enabled === false) {
    return <span className="text-small" data-testid={testId + '-guidance'}>{t('wallet.topUp.unavailable')}</span>;
  }
  if (!canTopUp || !billing.data) {
    return <span className="text-small" data-testid={testId + '-guidance'}>{t('conversations.notSent.contactAgency')}</span>;
  }
  return (
    <Button asChild size="sm" variant="secondary">
      {boot.data?.may.includes('clients.list') && (!paused || boot.data.session.account.kind === 'single-business') ? (
        <Link to="/s/$subAccountId/wallet" params={{ subAccountId: businessId }} search={{ topUp: true, back }} data-testid={testId}>{t('conversations.notSent.topUp')}</Link>
      ) : (
        <Link to="/agency/wallet" search={{ topUp: true, back }} data-testid={testId}>{t('conversations.notSent.topUp')}</Link>
      )}
    </Button>
  );
}

export function SendAgainButton({ messageId, testId = 'message-send-again' }: { messageId: string; testId?: string }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const send = async () => {
    setBusy(true);
    try {
      const { data } = await api.change('conversations.messages.retry', { id: messageId });
      placeMessage(api, data);
      api.cache.invalidate(...CONVERSATION_READS, 'email-logs.list', 'email-logs.get');
      toast({ message: data.status === 'blocked' ? t('conversations.notSent.stillNotSent') : t('conversations.notSent.sentAgain') });
    } catch (caught) {
      const error = errorOf(caught);
      toast({ message: error.message, tone: 'danger', reason: error.body.reason });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Button size="sm" variant="secondary" disabled={busy} onClick={() => void send()} data-testid={testId}>
      <Icon icon={RotateCcw} size="sm" />
      {t('conversations.notSent.sendAgain')}
    </Button>
  );
}
