// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Dialog, DialogContent, FieldRow, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { useNavigate } from '@tanstack/react-router';
import { CreditCard, FilePlus2, FileText, HandCoins, Repeat, Trash2, WalletCards } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { useAct, useIntent, useMoney } from '../common.tsx';
import { useSellingCurrency } from './commerce-data.ts';
import { CardLinkDialog } from './card-link-dialog.tsx';
import { ConfirmDialog } from './list-parts.tsx';
import { AddSubscriptionDialog, useCardLabel, usePaidWords } from './subscription-panel.tsx';
import { PAYMENT_READS } from './types.ts';

type Open = 'card' | 'charge' | 'subscription' | 'cards' | null;

export function ContactPaymentActions({ contactId, subAccountId, may }: { contactId: string; subAccountId: string; may: ReadonlySet<string> }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const [open, setOpen] = useState<Open>(null);
  const close = () => setOpen(null);
  const addCard = may.has('payments.card-links.create') ? () => setOpen('card') : null;
  const action = (id: Exclude<Open, null>, icon: typeof CreditCard, label: string) => (
    <Button size="sm" variant="ghost" className="justify-start" onClick={() => setOpen(id)} data-testid={`contact-pay-${id}`}>
      <Icon icon={icon} size="sm" />
      {label}
    </Button>
  );
  return (
    <Card title={t('money.contactPay.title')} data-testid="contact-payment-actions">
      <div className="flex flex-wrap gap-1 p-2">
        {addCard ? action('card', CreditCard, t('money.contactPay.addCard')) : null}
        {may.has('payments.cards.charge') && may.has('payments.cards.list') ? action('charge', HandCoins, t('money.contactPay.charge')) : null}
        {may.has('payments.subscriptions.create') ? action('subscription', Repeat, t('money.contactPay.subscription')) : null}
        {may.has('payments.invoices.create') ? (
          <Button size="sm" variant="ghost" className="justify-start" onClick={() => void navigate({ to: '/s/$subAccountId/payments/invoices/$invoiceId', params: { subAccountId, invoiceId: 'new' }, search: { contactId } })} data-testid="contact-pay-invoice">
            <Icon icon={FileText} size="sm" />
            {t('money.contactPay.invoice')}
          </Button>
        ) : null}
        {may.has('payments.cards.list') ? action('cards', WalletCards, t('money.contactPay.methods')) : null}
        {may.has('payments.estimates.create') ? (
          <Button size="sm" variant="ghost" className="justify-start" onClick={() => void navigate({ to: '/s/$subAccountId/payments/estimates/$estimateId', params: { subAccountId, estimateId: 'new' }, search: { contactId } })} data-testid="contact-pay-estimate">
            <Icon icon={FilePlus2} size="sm" />
            {t('money.contactPay.estimate')}
          </Button>
        ) : null}
      </div>
      <CardLinkDialog open={open === 'card'} contactId={contactId} onClose={close} />
      <ChargeDialog open={open === 'charge'} contactId={contactId} onClose={close} onAddCard={addCard} />
      <CardsDialog canRemove={may.has('payments.cards.remove')} open={open === 'cards'} contactId={contactId} onClose={close} onAddCard={addCard} />
      <AddSubscriptionDialog open={open === 'subscription'} contactId={contactId} onClose={close} />
    </Card>
  );
}

function ChargeDialog({ open, contactId, onClose, onAddCard }: { open: boolean; contactId: string; onClose: () => void; onAddCard: (() => void) | null }) {
  const { t } = useApp();
  const act = useAct();
  const intent = useIntent();
  const money = useMoney();
  const paidWords = usePaidWords();
  const cardLabel = useCardLabel();
  const currency = useSellingCurrency();
  const cards = useToolQuery('payments.cards.list', open ? { contactId } : null);
  const saved = (cards.data?.cards ?? []).filter((c) => c.removedAt === null);
  const [cardId, setCardId] = useState('');
  const [amount, setAmount] = useState<number | null>(null);
  const [description, setDescription] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);
  const chosen = saved.find((c) => c.id === cardId) ?? saved[0];
  const close = () => {
    setCardId('');
    setAmount(null);
    setDescription('');
    setError(null);
    setConfirming(false);
    onClose();
  };
  const charge = async () => {
    if (!chosen || amount === null || !currency) return;
    setBusy(true);
    setError(null);
    const done = await act({
      tool: 'payments.cards.charge',
      input: { paymentMethodId: chosen.id, amount: { amountMicros: amount, currency }, ...(description.trim() ? { description: description.trim() } : {}) },
      intent,
      done: (p) => paidWords(p, t('money.contactPay.charged', { amount: money(p.amount) })),
      refresh: PAYMENT_READS,
      undoable: false,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
    setConfirming(false);
    if (done) close();
  };
  return (
    <>
      <Dialog open={open && !confirming} onOpenChange={(next) => (next ? null : close())}>
        <DialogContent title={t('money.contactPay.charge')} closeLabel={t('shell.close')} data-testid="charge-dialog">
          <form
            className="flex flex-col gap-3"
            onSubmit={(e) => {
              e.preventDefault();
              setConfirming(true);
            }}
          >
            {error && error.body.fields === undefined ? <Notice tone="danger" title={t('money.contactPay.notCharged')} description={error.message} /> : null}
            {currency === null ? <Notice tone="warning" title={t('money.productPage.noCurrency')} description={t('money.productPage.noCurrencyDescription')} /> : null}
            <FieldRow label={t('money.subscriptionPanel.card')} htmlFor="charge-card" error={error?.fieldMessage('paymentMethodId') ?? null}>
              {!cards.data ? (
                <Skeleton className="h-control w-full" />
              ) : saved.length === 0 ? (
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-body text-text-muted">{t('money.subscriptionPanel.noSavedCard')}</span>
                  {onAddCard ? (
                    <Button size="sm" onClick={onAddCard}>
                      {t('money.contactPay.addCard')}
                    </Button>
                  ) : null}
                </div>
              ) : (
                <Select value={chosen?.id ?? ''} onValueChange={setCardId}>
                  <SelectTrigger id="charge-card" data-testid="charge-card">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {saved.map((c) => (
                      <SelectItem key={c.id} value={c.id}>
                        {cardLabel(c)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              )}
            </FieldRow>
            <FieldRow label={t('money.refund.amount')} htmlFor="charge-amount" error={error?.fieldMessage('amount') ?? null}>
              {currency ? <MoneyInput id="charge-amount" value={amount} onChange={setAmount} currency={currency} /> : <Input id="charge-amount" disabled />}
            </FieldRow>
            <FieldRow label={t('money.contactPay.what')} htmlFor="charge-description">
              <Input id="charge-description" value={description} onChange={(e) => setDescription(e.target.value)} />
            </FieldRow>
            <div className="flex justify-end gap-2 pt-2">
              <Button variant="ghost" onClick={close}>
                {t('records.cancel')}
              </Button>
              <Button variant="primary" type="submit" disabled={!chosen || amount === null || amount <= 0 || !currency} data-testid="charge-submit">
                {t('money.contactPay.charge')}
              </Button>
            </div>
          </form>
        </DialogContent>
      </Dialog>
      <ConfirmDialog
        open={open && confirming}
        title={t('money.contactPay.confirmTitle', { amount: amount !== null && currency ? money({ amountMicros: amount, currency }) : '' })}
        description={chosen ? t('money.contactPay.confirmDescription', { card: cardLabel(chosen) }) : ''}
        confirm={t('money.contactPay.chargeNow')}
        keep={t('money.contactPay.back')}
        tone="primary"
        busy={busy}
        onConfirm={() => void charge()}
        onClose={() => setConfirming(false)}
        testId="charge-confirm"
      />
    </>
  );
}

function CardsDialog({ open, contactId, onClose, onAddCard, canRemove }: { canRemove: boolean; open: boolean; contactId: string; onClose: () => void; onAddCard: (() => void) | null }) {
  const { t, format } = useApp();
  const act = useAct();
  const cardLabel = useCardLabel();
  const cards = useToolQuery('payments.cards.list', open ? { contactId, alsoKept: true } : null);
  const saved = (cards.data?.cards ?? []).filter((c) => c.removedAt === null);
  const [removing, setRemoving] = useState<(typeof saved)[number] | null>(null);
  const remove = async () => {
    if (!removing) return;
    await act({ tool: 'payments.cards.remove', input: { id: removing.id }, done: () => t('money.contactPay.cardRemoved', { card: cardLabel(removing) }), refresh: ['payments.cards.list'], undoable: false });
    setRemoving(null);
  };
  return (
    <>
      <Dialog open={open && removing === null} onOpenChange={(next) => (next ? null : onClose())}>
        <DialogContent title={t('money.contactPay.methods')} closeLabel={t('shell.close')} data-testid="cards-dialog">
          <div className="flex flex-col gap-2">
            {!cards.data ? <Skeleton className="h-row w-full" /> : null}
            {cards.data && saved.length === 0 ? <p className="text-body text-text-muted">{t('money.subscriptionPanel.noSavedCard')}</p> : null}
            <ul className="flex flex-col">
              {saved.map((c) => (
                <li key={c.id} className="flex items-center gap-3 border-b border-border py-2 last:border-b-0" data-testid="saved-card">
                  <Icon icon={CreditCard} size="sm" className="text-text-muted" />
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="text-body text-text">{cardLabel(c)}</span>
                    <span className="text-small text-text-muted">{t('money.contactPay.savedOn', { date: format.date(new Date(c.agreement.at)) })}</span>
                  </span>
                  {canRemove ? (
                    <Button size="icon-sm" variant="ghost" aria-label={t('money.contactPay.removeCard', { card: cardLabel(c) })} onClick={() => setRemoving(c)}>
                      <Icon icon={Trash2} size="sm" />
                    </Button>
                  ) : null}
                </li>
              ))}
            </ul>
            <div className="flex justify-end gap-2 pt-2">
              {onAddCard ? <Button onClick={onAddCard}>{t('money.contactPay.addCard')}</Button> : null}
              <Button variant="primary" onClick={onClose}>
                {t('money.gift.done')}
              </Button>
            </div>
          </div>
        </DialogContent>
      </Dialog>
      <ConfirmDialog
        open={removing !== null}
        title={t('money.contactPay.removeTitle')}
        description={t('money.contactPay.removeDescription')}
        confirm={t('money.contactPay.remove')}
        keep={t('records.cancel')}
        onConfirm={() => void remove()}
        onClose={() => setRemoving(null)}
        testId="card-remove-confirm"
      />
    </>
  );
}
