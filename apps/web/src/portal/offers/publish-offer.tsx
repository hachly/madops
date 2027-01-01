// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent } from '@mados/ui';
import { useApp } from '../../app-context.tsx';
import type { Offer } from '../types.ts';

export function paidForNothing(offer: Offer): boolean {
  return offer.paid && offer.items.length === 0 && !offer.plans.some((p) => p.visits !== null);
}

export function PublishOfferDialog({ offer, onClose, onPublish }: { offer: Offer | null; onClose: () => void; onPublish: (offer: Offer) => void }) {
  const { t } = useApp();
  return (
    <Dialog open={offer !== null} onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('portal.offer.emptyTitle', { name: offer?.name ?? '' })} description={t('portal.offer.emptyHint')} closeLabel={t('shell.close')} data-testid="offer-publish-dialog">
        <div className="flex justify-end gap-2">
          <Button onClick={onClose}>{t('records.cancel')}</Button>
          <Button
            variant="primary"
            onClick={() => {
              if (offer) onPublish(offer);
              onClose();
            }}
            data-testid="offer-publish-confirm"
          >
            {t('portal.publish')}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
