// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Notice } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';

export function useWaysToBePaid() {
  const accounts = useToolQuery('payments.accounts.list', {}).data?.accounts;
  const methods = useToolQuery('payments.manual-methods.get', {}).data?.methods;
  const byHand = methods?.find((m) => m.on)?.method;
  return { byHand, none: accounts !== undefined && !accounts.some((a) => a.status === 'ready') && methods !== undefined && byHand === undefined };
}

export function NoWayToBePaid() {
  const { t } = useApp();
  const { subAccountId = '' } = useParams({ strict: false });
  return (
    <Notice
      tone="info"
      title={t('money.invoice.noAccountTitle')}
      data-testid="invoice-no-account"
      action={
        <span className="flex flex-wrap gap-2">
          <Button asChild size="sm" className="pointer-coarse:h-control">
            <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'payment-accounts' }}>
              {t('money.invoice.connectAccount')}
            </Link>
          </Button>
          <Button asChild size="sm" variant="ghost" className="pointer-coarse:h-control">
            <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'payment-manual-methods' }} data-testid="invoice-manual-methods">
              {t('money.invoice.manualMethods')}
            </Link>
          </Button>
        </span>
      }
    />
  );
}
