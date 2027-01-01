// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent } from '@mados/ui';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { useSettingsChange } from '../settings/access.tsx';
import { IfMay } from '../shared/may.tsx';

const SHOWN = 5;

type Product = ToolOutput<'reselling.products.list'>['products'][number];
type Holder = NonNullable<Product['holders']>[number] & { product: string };

const holdersOf = (product: Product): Holder[] => (product.holders ?? []).map((holder) => ({ ...holder, product: product.title }));

function Holders({ holders, named = false }: { holders: readonly Holder[]; named?: boolean }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const [all, setAll] = useState(false);
  const [asked, setAsked] = useState<Holder | null>(null);
  const [busy, setBusy] = useState(false);
  const cancel = async (holder: Holder) => {
    setBusy(true);
    const result = await change({
      tool: 'reselling.subscriptions.cancel',
      input: { id: holder.id },
      refresh: ['reselling.products.list', 'needs-attention.list'],
      undoable: false,
      manage: false,
      done: (value) => (value.cancelAt && value.status === 'cancelling' ? t('agency.plan.endsOn', { date: format.date(new Date(value.cancelAt)) }) : t('agency.plan.ended')),
    });
    setBusy(false);
    if (result.ok) setAsked(null);
  };
  const now = asked !== null && (asked.deleted || asked.status === 'pending');
  return (
    <>
      <ul className="flex flex-col divide-y divide-border">
        {(all ? holders : holders.slice(0, SHOWN)).map((holder) => (
          <li key={holder.id} className="flex min-h-11 items-center gap-2 py-1.5" data-testid={`resale-holder-${holder.name}`}>
            <span className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2 gap-y-1">
              <span className="min-w-0 break-words text-body text-text">{named ? t('agency.reselling.productOf', { product: holder.product, name: holder.name }) : holder.name}</span>
              {holder.deleted ? <Badge tone="danger">{t('agency.reselling.deleted')}</Badge> : null}
              {holder.status === 'pending' || holder.status === 'past-due' ? <Badge tone="warning">{t(holder.status === 'pending' ? 'agency.clients.billing.awaiting-payment' : 'agency.clients.billing.past-due')}</Badge> : null}
            </span>
            <span className="shrink-0 text-small text-text-muted">
              {holder.status === 'cancelling' ? (
                holder.cancelAt ? t('agency.plan.endsOn', { date: format.date(new Date(holder.cancelAt)) }) : null
              ) : (
                <IfMay tool="reselling.subscriptions.cancel">
                  <Button size="sm" variant="secondary" onClick={() => setAsked(holder)} data-testid={`resale-cancel-${holder.name}`}>
                    {t('agency.plan.cancelSubscription')}
                  </Button>
                </IfMay>
              )}
            </span>
          </li>
        ))}
      </ul>
      {!all && holders.length > SHOWN ? (
        <Button size="sm" variant="ghost" className="self-start" onClick={() => setAll(true)}>
          {t('account.billing.active.all', { count: format.number(holders.length) })}
        </Button>
      ) : null}
      <Dialog open={asked !== null} onOpenChange={(open) => (open || busy ? null : setAsked(null))}>
        <DialogContent
          title={asked ? t('agency.reselling.cancelTitle', { product: asked.product, name: asked.name }) : ''}
          description={t(now ? 'agency.reselling.cancelNow' : 'agency.reselling.cancelLater')}
          closeLabel={t('shell.close')}
        >
          <div className="flex flex-wrap justify-end gap-2">
            <Button variant="secondary" disabled={busy} onClick={() => setAsked(null)}>
              {t('records.cancel')}
            </Button>
            <Button variant="danger" disabled={busy} onClick={() => asked && void cancel(asked)} data-testid="resale-cancel-confirm">
              {t('agency.plan.cancelSubscription')}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
    </>
  );
}

export function ProductHolders({ product }: { product: Product }) {
  const holders = holdersOf(product);
  return holders.length === 0 ? null : (
    <div className="flex flex-col border-t border-border px-6 py-3" data-testid={`resale-holders-${product.key}`}>
      <Holders holders={holders} />
    </div>
  );
}

export function RunningProducts() {
  const { t } = useApp();
  const products = useToolQuery('reselling.products.list', {});
  const running = (products.data?.products ?? []).flatMap(holdersOf).filter((holder) => holder.status !== 'cancelling');
  return running.length === 0 ? null : (
    <div className="flex flex-col gap-1 rounded-md border border-border bg-surface-subtle p-3" data-testid="close-resold">
      <p className="text-body-medium text-text">{t('account.close.resold')}</p>
      <Holders holders={running} named />
    </div>
  );
}
