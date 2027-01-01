// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Combobox, type ComboboxOption } from '@mados/ui';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';

export type FactOf = 'bought' | 'form' | 'campaign';

const LIMIT = 100;

export function FactPicker({ of, value, onChange, label, placeholder, disabled, id }: { of: FactOf; value: string | null; onChange: (id: string | null, kind: string) => void; label: string; placeholder?: string; disabled?: boolean; id?: string }) {
  const { t } = useApp();
  const [opened, setOpened] = useState(false);
  const [query, setQuery] = useState('');
  const asked = query.trim();
  const page = { limit: LIMIT, ...(asked ? { query: asked } : {}) };
  const reads = opened || value !== null;
  const products = useToolQuery('payments.products.list', of === 'bought' && reads ? page : null);
  const offers = useToolQuery('memberships.offers.list', of === 'bought' && reads ? {} : null);
  const forms = useToolQuery('sites.projects.list', of === 'form' && reads ? { ...page, limit: 200 } : null);
  const campaigns = useToolQuery('email-campaigns.list', of === 'campaign' && reads ? { statuses: ['sending', 'paused', 'sent'], ...page } : null);
  const named = (list: readonly { id: string; name: string }[], hint?: string): ComboboxOption[] => list.map((x) => ({ id: x.id, label: x.name, ...(hint ? { hint } : {}) }));
  const matches = (name: string) => name.toLocaleLowerCase().includes(asked.toLocaleLowerCase());
  const options: ComboboxOption[] =
    of === 'bought'
      ? [...named((offers.data?.offers ?? []).filter((o) => matches(o.name)), t('shared.fact.offer')), ...named(products.data?.products ?? [], t('shared.fact.product'))]
      : of === 'form'
        ? (forms.data?.projects ?? []).flatMap((p) => (p.formId === null ? [] : [{ id: p.formId, label: p.name }]))
        : named(campaigns.data?.campaigns ?? []);
  const loading = [products, offers, forms, campaigns].some((read) => read.loading);
  const unlisted = of === 'bought' && value !== null && !loading && !options.some((o) => o.id === value);
  const product = useToolQuery('payments.products.get', unlisted ? { id: value, trash: true } : null);
  const wholeList = of === 'form' ? forms.data?.cursor === null : campaigns.data?.nextCursor === null;
  const gone = of === 'bought' ? offers.data !== undefined && product.error?.code === 'not_found' : wholeList && asked === '';
  return (
    <Combobox
      {...(id ? { id } : {})}
      options={options}
      value={value}
      valueLabel={product.data?.name ?? (gone ? t('shared.fact.gone') : '')}
      onOpen={() => setOpened(true)}
      onQueryChange={setQuery}
      loading={loading}
      disabled={disabled === true}
      onValueChange={(next) => onChange(next, offers.data?.offers.some((o) => o.id === next) ? 'offer' : of === 'bought' ? 'product' : of)}
      text={{ label, placeholder: placeholder ?? t(`shared.fact.pick.${of}` as MessageKey), search: t('shared.fact.search'), empty: t('shared.fact.none'), ...(placeholder ? { clear: placeholder } : {}) }}
      testId={`fact-${of}`}
    />
  );
}
