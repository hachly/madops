// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Notice } from '@mados/ui';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { useHeldBy } from '../common.tsx';
import { OFFER_READS } from '../types.ts';

export function DeleteOfferDialog({ offer, onClose, onDeleted }: { offer: { id: string; name: string } | null; onClose: () => void; onDeleted?: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const { holders, paying } = useHeldBy(offer?.id ?? null);
  const remove = async () => {
    if (!offer) return;
    const done = await act({
      tool: 'memberships.offers.delete',
      input: { id: offer.id },
      done: (answer) => (answer.subscriptionsCancelled > 0 ? t('portal.offer.deletedSubscriptions', { name: offer.name, n: answer.subscriptionsCancelled }) : t('portal.offer.deleted', { name: offer.name })),
      refresh: OFFER_READS,
    });
    if (done) {
      onClose();
      onDeleted?.();
    }
  };
  return (
    <Dialog open={offer !== null} onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('portal.offer.deleteTitle', { name: offer?.name ?? '' })} description={t('portal.offer.deleteHint')} closeLabel={t('shell.close')} data-testid="offer-delete-dialog">
        {holders > 0 ? <Notice tone="warning" title={t('portal.offer.deleteHolders', { n: holders })} description={t('portal.offer.deleteHoldersHint')} data-testid="offer-delete-holders" /> : null}
        {paying > 0 ? <Notice tone="info" title={t('portal.offer.deleteSubscriptions', { n: paying })} description={t('portal.offer.deleteSubscriptionsHint')} data-testid="offer-delete-subscriptions" /> : null}
        <div className="flex justify-end gap-2">
          <Button onClick={onClose}>{t('records.cancel')}</Button>
          <Button variant="danger" onClick={() => void remove()} data-testid="offer-delete-confirm">
            {t('portal.delete')}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
