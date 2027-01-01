// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Notice } from '@mados/ui';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { OFFER_READS, type Offer } from '../types.ts';

export function usePortalClosed(): boolean {
  const portal = useToolQuery('memberships.portal.get', {}).data;
  return portal !== undefined && !(portal.enabled && portal.published);
}

export function PortalLine({ offer }: { offer: Offer }) {
  const { t } = useApp();
  const act = useAct();
  const closed = usePortalClosed();
  if (!closed || !offer.paid) return null;
  if (offer.status === 'draft') return <Notice tone="info" className="mb-4" title={t('portal.offer.opensPortal')} data-testid="offer-opens-portal" />;
  return (
    <Notice
      tone="danger"
      className="mb-4"
      title={t('portal.offer.portalClosed')}
      description={t('portal.offer.portalClosedDescription')}
      data-testid="offer-portal-closed"
      action={
        <Button size="sm" onClick={() => void act({ tool: 'memberships.portal.publish', input: { published: true }, done: () => t('portal.settings.published'), refresh: OFFER_READS })} data-testid="offer-open-portal">
          {t('portal.offer.openPortal')}
        </Button>
      }
    />
  );
}
