// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, FieldRow, Input, Notice } from '@mados/ui';
import { useState } from 'react';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { IfMay } from '../../shared/may.tsx';
import { useAct } from '../common.tsx';
import { ConfirmDialog } from './list-parts.tsx';
import { PAYMENT_READS, type GiftCard } from './types.ts';

export function useGiftCardSent(): (g: GiftCard) => string | null {
  const { t, format } = useApp();
  return (g) => {
    if (g.sentAt) return t('money.gift.sentOn', { date: format.date(new Date(g.sentAt)) });
    if (g.balance.amountMicros === 0) return null;
    return g.sendAt ? t('money.gift.sendsOn', { date: format.date(new Date(g.sendAt)) }) : g.orderId ? t('money.gift.notSent') : null;
  };
}

export function SendGiftCard({ card }: { card: GiftCard }) {
  const { t } = useApp();
  const act = useAct();
  const [open, setOpen] = useState(false);
  const [email, setEmail] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const close = () => {
    setOpen(false);
    setEmail('');
    setError(null);
  };
  const send = async () => {
    setBusy(true);
    setError(null);
    const done = await act({
      tool: 'payments.gift-cards.send',
      input: { id: card.id, ...(email.trim() ? { email: email.trim() } : {}) },
      done: () => t('money.gift.sent'),
      refresh: PAYMENT_READS,
      undoable: false,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
    if (done) close();
  };
  if (card.balance.amountMicros === 0) return null;
  return (
    <IfMay tool="payments.gift-cards.send">
      <Button size="sm" onClick={() => setOpen(true)} data-testid="gift-card-send">
        {t(card.sentAt ? 'money.gift.sendAgain' : 'money.gift.sendNow')}
      </Button>
      <ConfirmDialog
        open={open}
        title={t('money.gift.sendTitle', { last4: card.last4 })}
        confirm={t('money.gift.sendEmail')}
        keep={t('records.cancel')}
        tone="primary"
        busy={busy}
        onConfirm={() => void send()}
        onClose={close}
        testId="gift-card-send-dialog"
      >
        {error ? <Notice tone="danger" title={t('money.gift.sendRefused')} description={error.message} /> : null}
        <FieldRow label={t('money.gift.sendTo')} htmlFor={`gift-send-${card.id}`}>
          <Input id={`gift-send-${card.id}`} type="email" value={email} onChange={(e) => setEmail(e.target.value)} data-testid="gift-card-send-email" />
        </FieldRow>
      </ConfirmDialog>
    </IfMay>
  );
}
