// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Checkbox, Label } from '@mados/ui';
import { useApp } from '../../app-context.tsx';
import { usePrices } from './lines-editor.tsx';

export function ProductsChoice({ id, some, onChange }: { id: string; some: readonly string[] | null; onChange: (some: string[] | null) => void }) {
  const { t } = useApp();
  const { products } = usePrices();
  return (
    <fieldset className="flex flex-col gap-2">
      <legend className="pb-1 text-small text-text-muted">{t('money.coupon.appliesTo')}</legend>
      <div className="flex items-center gap-2">
        <Checkbox id={`${id}-all`} checked={some === null} onCheckedChange={(v) => onChange(v === true ? null : [])} />
        <Label htmlFor={`${id}-all`}>{t('money.coupon.allProducts')}</Label>
      </div>
      {some !== null ? (
        <div className="flex max-h-40 flex-col gap-1 overflow-y-auto rounded-md border border-border p-2">
          {products.length === 0 ? <span className="text-small text-text-muted">{t('money.product.empty')}</span> : null}
          {products.map((p) => (
            <div key={p.id} className="flex items-center gap-2">
              <Checkbox id={`${id}-product-${p.id}`} checked={some.includes(p.id)} onCheckedChange={(v) => onChange(v === true ? [...some, p.id] : some.filter((x) => x !== p.id))} />
              <Label htmlFor={`${id}-product-${p.id}`}>{p.name}</Label>
            </div>
          ))}
        </div>
      ) : null}
    </fieldset>
  );
}

export function ProductsNamed({ ids }: { ids: readonly string[] }) {
  const { t, format } = useApp();
  const { products } = usePrices(ids.length === 0 ? [] : undefined);
  const names = products.filter((p) => ids.includes(p.id)).map((p) => p.name);
  return (
    <div className="flex flex-col gap-1">
      <span className="text-small text-text-muted">{t('money.coupon.appliesTo')}</span>
      <span className="text-text">{ids.length === 0 ? t('money.coupon.allProducts') : names.length === ids.length ? format.list(names) : t('money.coupon.someProducts', { count: format.number(ids.length) })}</span>
    </div>
  );
}
