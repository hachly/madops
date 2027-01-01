// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Label, Popover, PopoverContent, PopoverTrigger } from '@mados/ui';
import { CircleDollarSign } from 'lucide-react';
import { useRef, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { useCustomerWords } from '../i18n/customer-words.ts';
import { useSubAccountCurrency } from '../money/payments/commerce-data.ts';
import { NoWayToBePaid, useWaysToBePaid } from '../money/payments/no-way-to-be-paid.tsx';
import { PAYMENT_READS } from '../money/payments/types.ts';
import { errorOf } from '../api/tools.ts';
import { mayShow, useMay } from '../shared/may.tsx';
import { MoneyInput } from '../shared/money-input.tsx';

export interface PaymentLink {
  name: string | null;
  url: string;
}

const ASKS = ['payments.invoices.create', 'payments.invoices.send'] as const;

function AskForPayment({ contactId, onPick }: { contactId: string; onPick: (link: PaymentLink) => void }) {
  const { t } = useApp();
  const forCustomers = useCustomerWords();
  const api = useApi();
  const { currency, error: unread } = useSubAccountCurrency();
  const { none } = useWaysToBePaid();
  const [amount, setAmount] = useState<number | null>(null);
  const [what, setWhat] = useState('');
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const draft = useRef<string>(undefined);
  const ask = async () => {
    if (!amount || !currency || busy) return;
    const name = what.trim() || forCustomers('conversations.composer.askWhatDefault');
    const lines = [{ description: name, unitAmount: { amountMicros: amount, currency }, quantity: 1 }];
    setBusy(true);
    setProblem(null);
    try {
      const made = draft.current ? await api.call('payments.invoices.update', { id: draft.current, lines }) : await api.call('payments.invoices.create', { contactId, lines });
      draft.current = made.id;
      const sent = await api.call('payments.invoices.send', { ids: [made.id], channels: [] });
      onPick({ name, url: sent.invoices[0]?.invoice.payUrl ?? made.payUrl });
    } catch (caught) {
      setProblem(errorOf(caught).message);
    } finally {
      setBusy(false);
      api.cache.invalidate(...PAYMENT_READS);
    }
  };
  if (none) return <NoWayToBePaid />;
  return (
    <form
      className="flex flex-col gap-2"
      onSubmit={(e) => {
        e.preventDefault();
        void ask();
      }}
      data-testid="payment-ask"
    >
      <Label htmlFor="payment-ask-amount">{t('conversations.composer.askAmount')}</Label>
      <MoneyInput id="payment-ask-amount" value={amount} onChange={setAmount} {...(currency ? { currency } : {})} />
      <Label htmlFor="payment-ask-what">{t('conversations.composer.askWhat')}</Label>
      <Input id="payment-ask-what" value={what} maxLength={200} onChange={(e) => setWhat(e.target.value)} />
      {problem ?? unread ? <p role="alert" className="text-small text-danger" data-testid="payment-ask-problem">{problem ?? unread?.message}</p> : null}
      <Button variant="primary" type="submit" disabled={!amount || !currency || busy} data-testid="payment-ask-insert">
        {t('conversations.composer.askInsert')}
      </Button>
    </form>
  );
}

export function PaymentLinkPicker({ contactId, className, onPick }: { contactId: string; className: string; onPick: (link: PaymentLink) => void }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  const list = useToolQuery('payments.links.list', { limit: 200 });
  const { may, probe } = useMay(ASKS, { failedIsNone: true });
  if (!list.data) return null;
  const links = list.data.links.filter((l) => l.active);
  const asks = ASKS.every((tool) => mayShow(may, tool));
  const pick = (link: PaymentLink) => {
    setOpen(false);
    onPick(link);
  };
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button size="icon-sm" variant="ghost" className={className} aria-label={t('conversations.composer.paymentLink')} title={t('conversations.composer.paymentLink')} data-testid="payment-link-open">
          <Icon icon={CircleDollarSign} size="sm" />
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="flex max-h-96 flex-col gap-3" aria-label={t('conversations.composer.paymentLink')} onCloseAutoFocus={(e) => e.preventDefault()} data-testid="payment-link-menu">
        {probe}
        {asks ? <AskForPayment contactId={contactId} onPick={pick} /> : null}
        {links.length > 0 ? (
          <div className="-mx-2 flex flex-col">
            {links.map((link) => (
              <Button key={link.id} variant="ghost" className="h-auto flex-col items-start gap-0.5 px-2 py-1.5" onClick={() => pick(link)} data-testid="payment-link-option">
                <span className="text-body-medium">{link.name ?? t('conversations.composer.paymentLinkUnnamed')}</span>
                <span className="line-clamp-1 max-w-full text-caption text-text-muted">{link.url}</span>
              </Button>
            ))}
          </div>
        ) : asks || may === undefined ? null : (
          <p className="text-small text-text-muted">{t('conversations.composer.noPaymentLinks')}</p>
        )}
      </PopoverContent>
    </Popover>
  );
}
