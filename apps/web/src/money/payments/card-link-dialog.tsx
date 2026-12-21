// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Mono } from '@mados/ui';
import { useState } from 'react';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../common.tsx';
import { useCopyLink } from './links-list.tsx';

export function CardLinkDialog({ open, contactId, subscriptionId, onClose }: { open: boolean; contactId: string; subscriptionId?: string; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const copy = useCopyLink();
  const [url, setUrl] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const close = () => {
    setUrl(null);
    onClose();
  };
  const make = async (channels: ('email' | 'sms')[]) => {
    setBusy(true);
    const done = await act({
      tool: 'payments.card-links.create',
      input: { contactId, ...(subscriptionId ? { subscriptionId } : {}), ...(channels.length ? { channels } : {}) },
      done: (r) => (channels.length === 0 ? t('money.contactPay.linkMade') : r.results.every((x) => x.sent) ? t('money.contactPay.linkSent') : t('money.contactPay.linkNotSent', { reason: r.results.find((x) => !x.sent)?.reason ?? '' })),
      refresh: ['payments.cards.list', 'payments.subscriptions.get'],
      undoable: false,
    });
    setBusy(false);
    if (done) {
      setUrl(done.url);
      if (channels.length === 0) copy(done.url);
    }
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : close())}>
      <DialogContent title={subscriptionId ? t('money.subscriptionPanel.updateCard') : t('money.contactPay.addCard')} {...(subscriptionId ? { description: t('money.subscriptionPanel.updateCardDescription') } : {})} closeLabel={t('shell.close')} data-testid="card-link-dialog">
        <div className="flex flex-col gap-3">
          {url ? (
            <div className="flex items-center gap-2 rounded-md border border-border p-3">
              <Mono className="min-w-0 flex-1 truncate" data-testid="card-link-url">
                {url}
              </Mono>
              <Button size="sm" onClick={() => copy(url)}>
                {t('money.link.copy')}
              </Button>
            </div>
          ) : null}
          <div className="flex flex-wrap justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={close}>
              {url ? t('shell.close') : t('records.cancel')}
            </Button>
            {url ? null : (
              <>
                <Button disabled={busy} onClick={() => void make([])} data-testid="card-link-copy">
                  {t('money.contactPay.copyLink')}
                </Button>
                <Button disabled={busy} onClick={() => void make(['sms'])} data-testid="card-link-sms">
                  {t('money.contactPay.textLink')}
                </Button>
                <Button variant="primary" disabled={busy} onClick={() => void make(['email'])} data-testid="card-link-email">
                  {t('money.contactPay.emailLink')}
                </Button>
              </>
            )}
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
