// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { FormField } from '@mados/shared/form-fields';
import { Button, FieldRow, Icon, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Plus, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useApp } from '../../app-context.tsx';
import { useAllProducts } from '../../money/payments/commerce-data.ts';
import { usePlanPrice } from '../../portal/common.tsx';

const NONE = 'none';
const ALL = 'all';

type Payment = NonNullable<FormField['payment']>;

export function SoldItems({ payment, id, undelivered, onChange }: { payment: Payment; id: (part: string) => string; undelivered: boolean; onChange: (next: Payment) => void }) {
  const { t } = useApp();
  const [adding, setAdding] = useState(false);
  const priced = usePlanPrice();
  const catalogue = useAllProducts();
  const sold = catalogue.products.flatMap((product) => product.prices.filter((price) => price.active).map((price) => ({ id: price.id, name: product.name, price: priced(price) })));
  const now = (priceId: string) => catalogue.prices.get(priceId)?.price.replacedBy ?? priceId;
  const kept = (payment.priceIds ?? []).map(now);
  const chosen = kept.length === 0 || adding ? [...kept, ''] : kept;
  const ships = kept.some((id) => catalogue.prices.get(id)?.product.ships);
  const extra = payment.extra && { ...payment.extra, priceId: now(payment.extra.priceId) };
  const gone = (priceId: string) => catalogue.complete && priceId !== '' && !sold.some((x) => x.id === priceId);
  const items = sold.map((x) => (
    <SelectItem key={x.id} value={x.id}>
      {x.name} <span className="text-text-muted">{x.price}</span>
    </SelectItem>
  ));
  const sell = (priceIds: string[], pick: boolean) => {
    const rest = { ...payment };
    delete rest.pick;
    setAdding(false);
    onChange({ ...rest, priceIds, ...(pick && priceIds.length > 1 ? { pick: 'one' as const } : {}) });
  };
  const pickExtra = (priceId: string) => {
    const rest = { ...payment };
    delete rest.extra;
    const picked = sold.find((x) => x.id === priceId);
    onChange(picked ? { ...rest, extra: { priceId, label: t('shared.questions.extraWords', { name: picked.name }) } } : rest);
  };
  return (
    <>
      {chosen.map((priceId, n) => (
        <FieldRow key={n} label={t('shared.questions.sold')} htmlFor={id(`sold-${n}`)} error={gone(priceId) ? t('shared.questions.soldGone') : null}>
          <div className="flex items-center gap-1">
            <Select value={gone(priceId) ? '' : priceId} onValueChange={(next) => sell(chosen.map((had, m) => (m === n ? next : had)).filter(Boolean), kept.length < 2 || payment.pick === 'one')}>
              <SelectTrigger id={id(`sold-${n}`)} data-testid="field-payment-sold">
                <SelectValue placeholder={t(catalogue.complete && sold.length === 0 ? 'shared.questions.soldNone' : 'shared.questions.soldPick')} />
              </SelectTrigger>
              <SelectContent>{items}</SelectContent>
            </Select>
            {chosen.length > 1 ? (
              <Button size="icon-sm" variant="ghost" aria-label={t('shared.questions.soldRemove')} onClick={() => sell(kept.filter((_, m) => m !== n), payment.pick === 'one')} data-testid="field-payment-sold-remove">
                <Icon icon={Trash2} size="sm" />
              </Button>
            ) : null}
          </div>
        </FieldRow>
      ))}
      {kept.length > 0 && !adding ? (
        <Button size="sm" variant="ghost" className="self-start" onClick={() => setAdding(true)} data-testid="field-payment-sold-add">
          <Icon icon={Plus} size="sm" />
          {t('shared.questions.soldAdd')}
        </Button>
      ) : null}
      {kept.length > 1 ? (
        <FieldRow label={t('shared.questions.soldAs')} htmlFor={id('pick')}>
          <Select value={payment.pick ?? ALL} onValueChange={(next) => sell(kept, next === 'one')}>
            <SelectTrigger id={id('pick')} data-testid="field-payment-pick">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="one">{t('shared.questions.soldOne')}</SelectItem>
              <SelectItem value={ALL}>{t('shared.questions.soldAll')}</SelectItem>
            </SelectContent>
          </Select>
        </FieldRow>
      ) : null}
      {ships && undelivered ? <p className="text-small text-text-muted" data-testid="field-payment-undelivered">{t('shared.questions.undelivered')}</p> : null}
      {chosen[0] ? (
        <FieldRow label={t('shared.questions.extra')} htmlFor={id('extra')} error={extra && gone(extra.priceId) ? t('shared.questions.soldGone') : null}>
          <div className="flex flex-col gap-2">
            <Select value={extra?.priceId ?? NONE} onValueChange={pickExtra}>
              <SelectTrigger id={id('extra')} data-testid="field-payment-extra">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NONE}>{t('shared.questions.extraNone')}</SelectItem>
                {items}
              </SelectContent>
            </Select>
            {extra ? <Input aria-label={t('shared.questions.extraLabel')} value={extra.label} maxLength={200} onChange={(e) => onChange({ ...payment, extra: { ...extra, label: e.target.value } })} data-testid="field-payment-extra-label" /> : null}
          </div>
        </FieldRow>
      ) : null}
    </>
  );
}
