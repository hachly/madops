// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuLabel, MenuTrigger, Textarea } from '@mados/ui';
import { ImagePlus, Link2, PackageSearch, Plus, X } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { LinkField } from '../../shared/link-field.tsx';

interface ItemField {
  name: string;
  type: 'text' | 'url' | 'image';
}

type Item = Record<string, unknown>;
const isItem = (x: unknown): x is Item => x !== null && typeof x === 'object' && !Array.isArray(x);
const text = (x: unknown): string => (typeof x === 'string' ? x : '');
const LONG = new Set(['description', 'answer']);

export function ItemsField({ label, type, fields, value, onChange, onPick }: { label: string; type: string; fields: readonly ItemField[]; value: unknown; onChange: (items: Item[]) => void; onPick: (field: string, index: number) => void }) {
  const { t } = useApp();
  const items = Array.isArray(value) ? value.filter(isItem) : [];
  const put = (i: number, name: string, next: string) =>
    onChange(
      items.map((x, k) => {
        if (k !== i) return x;
        const out = { ...x };
        if (next === '') delete out[name];
        else out[name] = next;
        return out;
      }),
    );
  const id = (i: number, name: string) => `item-${type}-${i}-${name}`;
  return (
    <FieldRow label={label}>
      <div className="flex flex-col gap-2" data-testid={`items-${type}`}>
        {items.map((item, i) => (
          <div key={i} className="flex flex-col gap-1.5 rounded-md border border-border bg-surface-subtle p-2" data-testid={`item-${i}`}>
            <div className="flex items-center justify-between gap-2">
              <span className="text-caption-medium text-text-muted">{t(`money.email.item.${type}` as MessageKey, { n: i + 1 })}</span>
              <Button size="icon-sm" variant="ghost" aria-label={t('money.email.item.remove', { n: i + 1 })} onClick={() => onChange(items.filter((_, k) => k !== i))} data-testid={`item-${i}-remove`}>
                <Icon icon={X} size="sm" />
              </Button>
            </div>
            {fields.map((f) => {
              const words = t(`money.email.itemField.${f.name}` as MessageKey);
              const value = text(item[f.name]);
              if (f.type === 'image') {
                return (
                  <div key={f.name} className="flex items-center gap-1">
                    <Input id={id(i, f.name)} aria-label={words} placeholder={words} type="url" value={value} onChange={(e) => put(i, f.name, e.target.value)} data-testid={`item-${i}-${f.name}`} />
                    <Button size="icon-sm" aria-label={t('money.email.chooseImage')} onClick={() => onPick(f.name, i)} data-testid={`item-${i}-${f.name}-pick`}>
                      <Icon icon={ImagePlus} size="sm" />
                    </Button>
                  </div>
                );
              }
              if (f.type === 'url') return <LinkField key={f.name} id={id(i, f.name)} label={words} value={value} onChange={(url) => put(i, f.name, url)} testId={`item-${i}-${f.name}`} />;
              return LONG.has(f.name) ? (
                <Textarea key={f.name} id={id(i, f.name)} aria-label={words} placeholder={words} rows={2} value={value} onChange={(e) => put(i, f.name, e.target.value)} data-testid={`item-${i}-${f.name}`} />
              ) : (
                <Input key={f.name} id={id(i, f.name)} aria-label={words} placeholder={words} type="text" value={value} onChange={(e) => put(i, f.name, e.target.value)} data-testid={`item-${i}-${f.name}`} />
              );
            })}
          </div>
        ))}
        <div className="flex flex-wrap gap-1">
          <Button size="sm" variant="ghost" onClick={() => onChange([...items, {}])} data-testid={`items-${type}-add`}>
            <Icon icon={Plus} size="sm" />
            {t(`money.email.item.add.${type}` as MessageKey)}
          </Button>
          {type === 'products' ? <FromCatalogue onPick={(item) => onChange([...items, item])} /> : null}
        </div>
      </div>
    </FieldRow>
  );
}

function FromCatalogue({ onPick }: { onPick: (item: Item) => void }) {
  const { t, format } = useApp();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const places = useToolQuery('sites.link-targets.list', open ? {} : null);
  const found = useToolQuery('payments.products.list', open ? { limit: 50, ...(query.trim() ? { query: query.trim() } : {}) } : null);
  return (
    <Menu open={open} onOpenChange={setOpen}>
      <MenuTrigger asChild>
        <Button size="sm" variant="ghost" data-testid="products-from-catalogue">
          <Icon icon={PackageSearch} size="sm" />
          {t('money.email.item.fromCatalogue')}
        </Button>
      </MenuTrigger>
      <MenuContent align="start" className="max-h-80 w-80 overflow-y-auto">
        <div className="p-1">
          <Input aria-label={t('money.email.item.searchCatalogue')} placeholder={t('money.email.item.searchCatalogue')} value={query} onChange={(e) => setQuery(e.target.value)} onKeyDown={(e) => e.stopPropagation()} data-testid="products-search" />
        </div>
        {found.error ? <p className="p-2 text-small text-danger">{found.error.message}</p> : null}
        {found.data && found.data.products.length === 0 ? <MenuLabel>{t('money.email.item.noProducts')}</MenuLabel> : null}
        {(places.data || places.error ? (found.data?.products ?? []) : []).map((product) => {
          const price = product.prices.find((x) => x.active && x.inStore) ?? product.prices.find((x) => x.active) ?? product.prices[0];
          const soldAt = places.data?.targets.find((x) => x.kind === 'product' && x.id === product.id)?.url;
          const priced = price ? format.micros(price.amount.amountMicros, price.amount.currency) : '';
          return (
            <MenuItem
              key={product.id}
              className="flex flex-col items-start gap-0.5"
              onSelect={() =>
                onPick({
                  name: product.name,
                  ...(product.description ? { description: product.description } : {}),
                  ...(priced ? { price: priced } : {}),
                  ...(product.imageUrl ? { src: product.imageUrl } : {}),
                  ...(soldAt ? { href: soldAt } : {}),
                })
              }
              data-testid="catalogue-product"
            >
              <span className="text-body-medium">{product.name}</span>
              {priced ? <span className="text-caption text-text-muted">{priced}</span> : null}
            </MenuItem>
          );
        })}
      </MenuContent>
    </Menu>
  );
}

export function OurReviewLink({ onLink }: { onLink: (url: string) => void }) {
  const { t } = useApp();
  const api = useApi();
  const [problem, setProblem] = useState<string | null>(null);
  const use = async () => {
    setProblem(null);
    try {
      const page = await api.call('review-pages.get', {});
      if (page.url) onLink(page.url);
      else setProblem(t('money.email.review.noPage'));
    } catch (caught) {
      setProblem(caught instanceof Error ? caught.message : t('money.email.review.noPage'));
    }
  };
  return (
    <div className="flex flex-col gap-1">
      <Button size="sm" variant="ghost" className="self-start" onClick={() => void use()} data-testid="review-use-ours">
        <Icon icon={Link2} size="sm" />
        {t('money.email.review.useOurs')}
      </Button>
      {problem ? <p className="text-caption text-danger">{problem}</p> : null}
    </div>
  );
}
