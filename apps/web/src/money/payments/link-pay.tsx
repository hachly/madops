// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Notice } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { useEffect, useState } from 'react';
import { cameFrom, visitorForLink } from '../../api/visitor.ts';
import { useApp } from '../../app-context.tsx';
import { VisitorPage } from './visitor-page.tsx';

export function PaymentLinkScreen() {
  const { t } = useApp();
  const { token } = useParams({ strict: false });
  const [refused, setRefused] = useState<string | null>(null);

  useEffect(() => {
    if (!token) return;
    let live = true;
    const asked = new URLSearchParams(window.location.search);
    const linkMark = asked.get('c')?.slice(0, 60);
    const ref = asked.get('ref');
    void visitorForLink((client) => client.call('payments.checkouts.create', { linkToken: token, ...(linkMark ? { linkMark } : {}), cameFrom: cameFrom() })).then((found) => {
      if (!live) return;
      if (found.error) setRefused(found.error.code === 'not_found' ? t('money.checkout.notFoundDescription') : found.error.message);
      else {
        const to = new URL(found.data.payUrl);
        if (ref) to.searchParams.set('ref', ref);
        window.location.replace(to);
      }
    });
    return () => {
      live = false;
    };
  }, [token, t]);

  return (
    <VisitorPage title={t('money.checkout.title')} testId="payment-link">
      {refused ? <Notice tone="danger" title={t('money.checkout.notFound')} description={refused} /> : <p className="text-body text-text-muted">{t('money.checkout.loading')}</p>}
    </VisitorPage>
  );
}
