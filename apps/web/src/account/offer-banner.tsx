// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Notice } from '@mados/ui';
import { useEvery } from '../api/api-context.tsx';
import { useBoot } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import { AppLink } from './parts.tsx';

export function OfferBanner() {
  const { t } = useApp();
  const boot = useBoot();
  const offer = boot.data?.offer;
  useEvery(Boolean(offer), boot.refresh, 60_000);
  if (!offer) return null;
  return (
    <div className="px-4 pt-3 md:px-6">
      <Notice
        title={t('handoverLink.title', { from: offer.fromAccount, name: offer.subAccount })}
        data-testid="offer-banner"
        action={
          <Button asChild size="sm" variant="primary">
            <AppLink href="/handover">{t('handoverLink.see')}</AppLink>
          </Button>
        }
      />
    </div>
  );
}
