// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addressLines } from '@mados/shared';
import { useSession, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useAllowed } from '../../api/boot.ts';
import { useCountryName } from '../../shared/country-picker.tsx';
import { useWholeList } from '../../shared/pages.tsx';

export type ListedProduct = ToolOutput<'payments.products.list'>['products'][number];

const CLIENT_READ = ['clients.get'] as const;

export function useBusiness(subAccountId: string): { name: string; address: string[]; country: string | null; currency: string | null; settled: boolean } {
  const { session } = useSession();
  const countryName = useCountryName();
  const may = useAllowed(CLIENT_READ);
  const readable = may.allowed ? may.allowed.has('clients.get') : null;
  const profile = useToolQuery('clients.get', readable === true ? { id: subAccountId } : null);
  const settled = profile.data !== undefined || profile.error !== null || readable === false || may.failed;
  const name = profile.data?.name ?? session?.subAccounts.find((s) => s.id === subAccountId)?.name ?? '';
  const place = profile.data?.address ?? null;
  const address = place ? addressLines(place, countryName) : [];
  return { name, address, country: profile.data?.country ?? null, currency: profile.data?.currency ?? null, settled };
}

export function useSellingCurrency(): string | null {
  return useSubAccountCurrency().currency;
}

export function useSubAccountCurrency(): { currency: string | null; error: ToolCallError | null; retry: () => void } {
  const settings = useToolQuery('payments.settings.get', {});
  return { currency: settings.data?.currency ?? null, error: settings.data ? null : settings.error, retry: () => void settings.refresh() };
}

export function useGivenCurrency(lines: readonly { priceId?: string; unitAmount?: { currency: string } }[] | undefined): { currency: string | null; error: ToolCallError | null; retry: () => void } {
  const typed = lines?.find((l) => l.unitAmount)?.unitAmount?.currency;
  const pricedIds = typed ? [] : (lines?.flatMap((l) => (l.priceId ? [l.priceId] : [])) ?? []);
  const catalogue = useAllProducts(pricedIds);
  const priced = pricedIds.map((id) => catalogue.prices.get(id)?.price.amount.currency).find((c) => c !== undefined);
  const place = useSubAccountCurrency();
  const saved = typed ?? priced;
  if (saved) return { currency: saved, error: null, retry: place.retry };
  return pricedIds.length === 0 || catalogue.complete ? place : { currency: null, error: null, retry: place.retry };
}

const ALL_PRODUCTS = {};
const priceIdsOf = (product: ListedProduct) => product.prices.map((price) => price.id);

export function useAllProducts(priceIds?: readonly string[]) {
  const list = useWholeList('payments.products.list', 'products', priceIds?.length === 0 ? null : ALL_PRODUCTS, priceIds ? { ids: priceIds, idsOf: priceIdsOf } : undefined);
  const prices = new Map<string, { product: ListedProduct; price: ListedProduct['prices'][number] }>();
  for (const product of list.rows) for (const price of product.prices) prices.set(price.id, { product, price });
  return { products: list.rows, prices, complete: list.complete };
}
