// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, EmptyState, Icon, Input, Mono, Skeleton } from '@mados/ui';
import { Package, Search } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import type { Project } from '../types.ts';
import { ReadNotice } from '../../settings/access.tsx';
import { useListSearch } from '../../shared/list-search.ts';
import { usePagedList } from '../../shared/pages.tsx';

interface CatalogueProduct {
  id: string;
  name: string;
  prices: { id: string; amount: { amountMicros: number; currency: string }; active?: boolean; inStore?: boolean }[];
}

export function StorePart({ project }: { project: Project }) {
  const { t } = useApp();
  const store = useToolQuery('sites.store.get', { projectId: project.id });
  if (store.error) return <ReadNotice title={t('sites.list.readError')} error={store.error} />;
  if (!store.data) return <Skeleton className="h-row w-full" />;
  return <StoreProducts key={project.id} project={project} chosen={store.data.productIds} />;
}

function StoreProducts({ project, chosen: saved }: { project: Project; chosen: string[] }) {
  const { t, format } = useApp();
  const act = useAct();
  const [chosen, setChosen] = useState<string[]>(saved);
  const search = useListSearch();
  const query = search.query.trim();
  const products = usePagedList('payments.products.list', { limit: 50, ...(query ? { query } : {}) }, 'store-pager');
  const shown = products.data?.products ?? [];
  const dirty = JSON.stringify([...chosen].sort()) !== JSON.stringify([...saved].sort());
  const price = (p: CatalogueProduct) => {
    const first = p.prices.find((x) => x.active !== false && x.inStore !== false);
    return first ? format.micros(first.amount.amountMicros, first.amount.currency) : '—';
  };
  return (
    <section className="flex max-w-3xl flex-col gap-4" data-testid="part-store-view">
      <h2 className="text-title-sm text-text">{t('sites.store.title')}</h2>
      <div className="relative w-full sm:w-72">
        <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2 top-1/2 -translate-y-1/2 text-text-muted" />
        <Input className="ps-8" aria-label={t('sites.store.search')} placeholder={t('sites.store.search')} {...search.input} />
      </div>
      {products.error ? <ReadNotice title={t('sites.list.readError')} error={products.error} /> : null}
      {!products.data && !products.error ? <Skeleton className="h-row w-full" /> : null}
      {products.data && shown.length === 0 ? <EmptyState icon={Package} title={t(query ? 'shared.record.empty' : 'sites.store.noProducts')} /> : null}
      {shown.length > 0 ? (
        <ul className="flex flex-col divide-y divide-border rounded-md border border-border" data-testid="store-products">
          {shown.map((p) => (
            <li key={p.id}>
              <label className="flex items-center gap-3 px-3 py-2 hover:bg-hover">
                <Checkbox checked={chosen.includes(p.id)} onCheckedChange={(on) => setChosen(on === true ? [...chosen.filter((id) => id !== p.id), p.id] : chosen.filter((id) => id !== p.id))} data-testid="store-product" />
                <span className="min-w-0 flex-1 truncate text-body text-text">{p.name}</span>
                <Mono className="text-mono-money">{price(p)}</Mono>
              </label>
            </li>
          ))}
        </ul>
      ) : null}
      {products.pager}
      <div className="flex items-center justify-end gap-2">
        <span className="text-small text-text-muted">{t('sites.store.chosen', { count: format.number(chosen.length) })}</span>
        <Button
          variant="primary"
          disabled={!dirty}
          onClick={() => void act({ tool: 'sites.store.update', input: { projectId: project.id, productIds: chosen }, done: () => t('sites.store.saved'), refresh: ['sites.store.get'] })}
          data-testid="store-save"
        >
          {t('records.save')}
        </Button>
      </div>
    </section>
  );
}
