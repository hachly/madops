// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Plus, Trash2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useAllProducts as usePrices } from './commerce-data.ts';
import { useApp } from '../../app-context.tsx';
import { addMicros } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { MoneyInput } from '../../shared/money-input.tsx';
import { usePhone } from '../../shared/use-phone.ts';
import { useMoney, type Money } from '../common.tsx';
import { ratePercent, type discountInput } from './invoice-terms.tsx';
import type { Line, Price } from './types.ts';

export interface LineDraft {
  key: string;
  priceId: string | null;
  variantId?: string | null;
  description: string;
  quantity: number;
  unitMicros: number | null;
  optional?: boolean;
  pickOne?: boolean;
  chosen?: boolean;
  taxRateId?: string | null;
  noTax?: boolean;
}

export interface RowTaxRate {
  id: string;
  label: string;
  rateBps: number;
}

const TYPED = 'typed';
const USUAL = 'usual';
const NO_TAX = 'none';
const CHOICES = { included: {}, optional: { optional: true }, pickOne: { optional: true, pickOne: true } } as const;
const choiceOf = (l: LineDraft): keyof typeof CHOICES => (l.pickOne ? 'pickOne' : l.optional ? 'optional' : 'included');

export const newLine = (): LineDraft => ({ key: crypto.randomUUID(), priceId: null, description: '', quantity: 1, unitMicros: null });

export const counts = (line: { optional?: boolean; chosen?: boolean }): boolean => !line.optional || line.chosen === true;

export function leastOf<L extends { optional?: boolean; pickOne?: boolean }>(lines: readonly L[], totalOf: (line: L) => number): { micros: number; depends: boolean } {
  const fixed = lines.filter((l) => !l.optional);
  const options = lines.filter((l) => l.pickOne);
  const sum = addMicros(...fixed.map(totalOf));
  const cheapest = (of: readonly L[]) => of.map(totalOf).reduce((a, b) => Math.min(a, b));
  if (options.length > 0) return { micros: addMicros(sum, cheapest(options)), depends: true };
  return fixed.length > 0 || lines.length === 0 ? { micros: sum, depends: false } : { micros: cheapest(lines), depends: true };
}

export const draftOf = (line: Line & { taxRateId?: string | null; noTax?: boolean | undefined; pickOne?: boolean }): LineDraft => ({
  key: line.id,
  priceId: line.priceId,
  ...(line.variantId ? { variantId: line.variantId } : {}),
  description: line.description,
  quantity: line.quantity,
  unitMicros: line.unitAmount.amountMicros,
  ...(line.optional ? { optional: true } : {}),
  ...(line.pickOne ? { pickOne: true } : {}),
  ...(line.taxRateId ? { taxRateId: line.taxRateId } : {}),
  ...(line.noTax ? { noTax: true } : {}),
});

export const draftOfGiven = (l: { priceId?: string; variantId?: string; description?: string; quantity: number; unitAmount?: Money; taxRateId?: string; noTax?: boolean; optional?: boolean; pickOne?: boolean }): LineDraft => ({
  key: crypto.randomUUID(),
  priceId: l.priceId ?? null,
  ...(l.variantId ? { variantId: l.variantId } : {}),
  description: l.description ?? '',
  quantity: l.quantity,
  unitMicros: l.unitAmount?.amountMicros ?? null,
  ...CHOICES[choiceOf(l as LineDraft)],
  ...(l.taxRateId ? { taxRateId: l.taxRateId } : {}),
  ...(l.noTax ? { noTax: true } : {}),
});

export function linesInput(lines: readonly LineDraft[], currency: string | null, kept = false, unnamed = '') {
  return lines
    .filter((l) => l.priceId !== null || l.unitMicros !== null)
    .map((l) => ({
      ...(kept ? { id: l.key } : {}),
      ...(l.priceId ? { priceId: l.priceId, ...(l.variantId ? { variantId: l.variantId } : {}) } : {}),
      quantity: l.quantity,
      ...(l.unitMicros === null ? {} : { ...(l.description.trim() || (unnamed && !l.priceId) ? { description: l.description.trim() || unnamed } : {}), unitAmount: { amountMicros: l.unitMicros, ...(currency ? { currency } : {}) } }),
      ...CHOICES[choiceOf(l)],
      ...(l.taxRateId ? { taxRateId: l.taxRateId } : {}),
      ...(l.noTax ? { noTax: true } : {}),
    }));
}

export const usualRates = <L extends object>(input: readonly L[]) => input.map((l) => ({ taxRateId: null, ...l }));

interface Taxed {
  contactId: string | null;
  companyId?: string | null;
  lines: readonly LineDraft[];
  currency: string;
  kept?: boolean;
  discount?: ReturnType<typeof discountInput>;
  automaticTax?: boolean | null;
  scheduleId?: string | undefined;
}

export function useTaxPreview({ contactId, companyId = null, lines, currency, kept = false, discount = null, automaticTax = null, scheduleId }: Taxed) {
  const given = linesInput(lines, currency, kept);
  const input = contactId && currency && given.length
    ? { contactId, lines: given, ...(companyId ? { companyId } : {}), ...(discount ? { discount } : {}), ...(automaticTax === null ? {} : { automaticTax }), ...(scheduleId ? { scheduleId } : {}) }
    : null;
  const asked = JSON.stringify(input);
  const [settled, setSettled] = useState(asked);
  useEffect(() => {
    const timer = setTimeout(() => setSettled(asked), 400);
    return () => clearTimeout(timer);
  }, [asked]);
  const preview = useToolQuery('payments.taxes.preview', settled === asked ? input : null);
  return preview.error ? undefined : preview.data;
}

export function NoStateNote({ region, tax }: { region: string | null | undefined; tax: number | null }) {
  const { t } = useApp();
  if (!region) return null;
  return (
    <span className="text-small text-text-muted" data-testid="tax-no-state">
      {tax === 0 ? t('money.tax.noState') : t('money.tax.asShop', { state: region })}
    </span>
  );
}

export const fitsDocument = (price: Price, currency: string | null, repeats = false): boolean =>
  (price.recurring === null || (repeats && price.recurring.interval !== 'day')) && (currency === null || price.amount.currency === currency);

export { usePrices };

export function usePriceLabel(): (price: Price) => string {
  const { t } = useApp();
  const money = useMoney();
  return (price) =>
    price.recurring?.payments
      ? t('money.price.payments', { count: price.recurring.payments, amount: money(price.amount) })
      : price.recurring
      ? price.recurring.every === 1
        ? t('money.price.every', { amount: money(price.amount), interval: t(`money.interval.${price.recurring.interval}` as MessageKey) })
        : t(`portal.plan.everyN.${price.recurring.interval}` as MessageKey, { price: money(price.amount), count: price.recurring.every })
      : money(price.amount);
}

type Product = ReturnType<typeof usePrices>['products'][number];
type Variant = Product['variants'][number];

export const priceWith = (price: Price, variant: Variant | undefined): Price => (variant?.price?.currency === price.amount.currency ? { ...price, amount: variant.price } : price);
const optionsText = (variant: Variant | undefined): string => (variant ? Object.values(variant.options).join(', ') : '');
const nameWith = (product: Product, variant: Variant | undefined): string => (optionsText(variant) ? `${product.name} (${optionsText(variant)})` : product.name);

export function usePricedProduct() {
  const { t } = useApp();
  const priceLabel = usePriceLabel();
  return (product: Product, sells: (price: Price) => boolean, plain: (price: Price) => boolean = () => product.variants.length === 0) =>
    product.prices.filter(sells).flatMap((price) =>
      [...(plain(price) ? [undefined] : []), ...product.variants].map((variant) => {
        const name = nameWith(product, variant);
        const at = priceWith(price, variant);
        return { value: variant ? `${price.id}:${variant.id}` : price.id, name, amount: at.amount, label: t('money.lines.productPrice', { product: name, price: priceLabel(at) }) };
      }),
    );
}

export function useLinePricing(currency: string, repeats = false) {
  const { t } = useApp();
  const { prices, products, complete } = usePrices();
  const variantOf = (l: LineDraft) => (l.priceId && l.variantId ? prices.get(l.priceId)?.product.variants.find((v) => v.id === l.variantId) : undefined);
  const unitOf = (l: LineDraft): Money | null => {
    if (l.priceId && l.unitMicros === null) {
      const picked = prices.get(l.priceId);
      return picked ? priceWith(picked.price, variantOf(l)).amount : null;
    }
    return l.unitMicros === null ? null : { amountMicros: l.unitMicros, currency };
  };
  const misfit = (l: LineDraft): boolean => {
    const picked = l.priceId && l.unitMicros === null ? prices.get(l.priceId) : undefined;
    return picked !== undefined && !fitsDocument(picked.price, currency, repeats);
  };
  const gone = (l: LineDraft): boolean => complete && l.priceId !== null && (prices.get(l.priceId)?.price.active !== true || (!!l.variantId && !variantOf(l)));
  const unknown = (l: LineDraft): boolean => l.priceId !== null && unitOf(l) === null;
  const totalOf = (l: LineDraft) => {
    const unit = unitOf(l);
    return unit && !misfit(l) ? Number(BigInt(Math.round(unit.amountMicros)) * BigInt(Math.max(0, l.quantity))) : 0;
  };
  const nameOf = (l: LineDraft) => {
    const picked = l.priceId && (l.unitMicros === null || !l.description) ? prices.get(l.priceId) : undefined;
    return picked ? nameWith(picked.product, variantOf(l)) : l.description.trim() || (l.unitMicros === null ? '' : t('money.lines.item'));
  };
  const sumOf = (lines: readonly LineDraft[]) => addMicros(...lines.filter(counts).map(totalOf));
  const startOf = (lines: readonly LineDraft[]) => leastOf(lines, totalOf);
  return { products, variantOf, unitOf, totalOf, nameOf, sumOf, startOf, misfit, gone, unknown };
}

function Misfit() {
  const { t } = useApp();
  return (
    <span className="block text-small text-danger" data-testid="line-misfit">
      {t('money.lines.misfit')}
    </span>
  );
}

export function OptionalMark({ line, className }: { line: LineDraft; className: string }) {
  const { t } = useApp();
  if (!line.optional) return null;
  const kind = line.pickOne ? 'pickOne' : 'optional';
  return <span className={className}>{t(line.chosen === undefined ? `money.lines.${kind}` : line.chosen ? `money.lines.${kind}Chosen` : `money.lines.${kind}NotChosen`)}</span>;
}

export function LinesEditor({ lines, onChange, currency, disabled = false, subtotal = true, optionalLines = false, repeats = false, billed = false, unsaved = false, narrow: inPanel = false, taxRates = null }: {
  lines: LineDraft[];
  onChange: (lines: LineDraft[]) => void;
  currency: string;
  disabled?: boolean;
  subtotal?: boolean;
  optionalLines?: boolean;
  repeats?: boolean;
  billed?: boolean;
  unsaved?: boolean;
  narrow?: boolean;
  taxRates?: readonly RowTaxRate[] | null;
}) {
  const { t, format, prefs } = useApp();
  const narrow = usePhone() || inPanel;
  const money = useMoney();
  const priced = usePricedProduct();
  const { products, variantOf, unitOf, totalOf, nameOf, sumOf, misfit, gone, unknown } = useLinePricing(currency, repeats);
  const optionsFor = (l: LineDraft) =>
    products.flatMap((product) =>
      priced(
        product,
        (price) => price.id === l.priceId || (price.active && fitsDocument(price, currency, repeats)),
        (price) => product.variants.length === 0 || (price.id === l.priceId && !l.variantId),
      ),
    );
  const pickedOf = (l: LineDraft) => (l.priceId ? [l.priceId, ...(l.variantId ? [l.variantId] : [])].join(':') : TYPED);
  const pick = (l: LineDraft, value: string) => {
    const [priceId = null, variantId = null] = value === TYPED ? [] : value.split(':');
    const picked = { priceId, variantId, ...(priceId ? { unitMicros: null } : {}) };
    const line = { ...l, ...(priceId ? picked : {}) };
    set(l.key, { ...picked, ...(billed && priceId ? { unitMicros: unitOf(line)?.amountMicros ?? null } : {}), description: nameOf(line) });
  };
  const set = (key: string, change: Partial<LineDraft>) => onChange(lines.map((l) => (l.key === key ? { ...l, ...change } : l)));
  const sum = sumOf(lines);
  const sumRow = subtotal ? (
    <div className="flex items-center gap-3 text-body">
      <span className="text-text-muted">{t('money.lines.subtotal')}</span>
      <Mono data-testid="lines-subtotal">{money(lines.some((l) => counts(l) && unknown(l)) ? null : { amountMicros: sum, currency })}</Mono>
    </div>
  ) : null;
  if (disabled)
    return (
      <div className="flex flex-col items-end gap-3" data-testid="lines-editor">
        <div className="w-full overflow-x-auto rounded-md border border-border">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t('money.lines.item')}</TableHead>
                <TableHead className="text-end">{t('money.lines.unit')}</TableHead>
                <TableHead className="text-end">{t('money.lines.quantity')}</TableHead>
                <TableHead className="text-end">{t('money.lines.total')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {lines.map((l, i) => (
                <TableRow key={l.key} data-testid={`line-${i}`}>
                  <TableCell className={counts(l) ? 'text-text' : 'text-text-muted'}>
                    {nameOf(l) || '—'}
                    <OptionalMark line={l} className="block text-small text-text-muted" />
                    {misfit(l) ? <Misfit /> : null}
                  </TableCell>
                  <TableCell className="text-end">
                    <Mono>{money(unitOf(l))}</Mono>
                  </TableCell>
                  <TableCell className="text-end">
                    <Mono>{format.number(l.quantity)}</Mono>
                  </TableCell>
                  <TableCell className="text-end">
                    <Mono className={counts(l) ? 'text-text' : 'text-text-muted'}>{money(unknown(l) ? null : { amountMicros: totalOf(l), currency })}</Mono>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
        {sumRow}
      </div>
    );
  const rows = lines.map((l, i) => ({
    key: l.key,
    item: (
      <>
        <Select value={pickedOf(l)} disabled={disabled} onValueChange={(value) => pick(l, value)}>
          <SelectTrigger aria-label={t('money.lines.product', { n: i + 1 })} data-testid={`line-${i}-product`}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={TYPED}>{t('money.lines.typed')}</SelectItem>
            {l.priceId && nameOf(l) && !optionsFor(l).some((o) => o.value === pickedOf(l)) ? <SelectItem value={pickedOf(l)}>{nameOf(l)}</SelectItem> : null}
            {optionsFor(l).map((o) => (
              <SelectItem key={o.value} value={o.value}>
                {o.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {l.priceId === null ? (
          <Input
            aria-label={t('money.lines.description', { n: i + 1 })}
            placeholder={nameOf(l) || t('money.lines.descriptionPlaceholder')}
            value={l.description}
            disabled={disabled}
            onChange={(e) => set(l.key, { description: e.target.value })}
            data-testid={`line-${i}-description`}
          />
        ) : null}
        {optionsText(variantOf(l)) ? <span className="truncate text-small text-text-secondary">{optionsText(variantOf(l))}</span> : null}
        {misfit(l) ? <Misfit /> : null}
        {unsaved && gone(l) ? (
          <span className="block text-small text-danger" data-testid="line-gone">
            {t('money.link.unknownItem')}
          </span>
        ) : null}
        {taxRates ? (
          <span className="flex items-center gap-2">
            <span className="text-small text-text-secondary">{t('money.lines.tax')}</span>
            <Select value={l.noTax ? NO_TAX : (l.taxRateId ?? USUAL)} disabled={disabled} onValueChange={(v) => set(l.key, { taxRateId: v === USUAL || v === NO_TAX ? null : v, noTax: v === NO_TAX })}>
              <SelectTrigger className="min-w-0 flex-1" aria-label={t('money.lines.taxOf', { n: i + 1 })} data-testid={`line-${i}-tax`}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={USUAL}>{t('money.lines.taxUsual')}</SelectItem>
                {taxRates.map((r) => (
                  <SelectItem key={r.id} value={r.id}>
                    {t('money.lines.taxRate', { label: r.label, rate: ratePercent(r.rateBps, prefs.locale) })}
                  </SelectItem>
                ))}
                <SelectItem value={NO_TAX}>{t('money.lines.noTax')}</SelectItem>
              </SelectContent>
            </Select>
          </span>
        ) : null}
      </>
    ),
    choice: optionalLines ? (
      <Select value={choiceOf(l)} disabled={disabled} onValueChange={(v) => set(l.key, { optional: false, pickOne: false, ...CHOICES[v as keyof typeof CHOICES] })}>
        <SelectTrigger aria-label={t('money.lines.choiceOf', { n: i + 1 })} data-testid={`line-${i}-choice`}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {(['included', 'optional', 'pickOne'] as const).map((choice) => (
            <SelectItem key={choice} value={choice}>
              {t(`money.lines.${choice}`)}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    ) : null,
    price:
      l.priceId === null ? (
        <MoneyInput className={narrow ? 'w-full' : 'w-28'} value={l.unitMicros} onChange={(v) => set(l.key, { unitMicros: v })} currency={currency} label={t('money.lines.unitOf', { n: i + 1 })} disabled={disabled} />
      ) : (
        <Mono>{money(unitOf(l))}</Mono>
      ),
    quantity: (
      <Input
        type="number"
        className="w-16"
        min={1}
        inputMode="numeric"
        aria-label={t('money.lines.quantityOf', { n: i + 1 })}
        value={String(l.quantity)}
        disabled={disabled}
        onChange={(e) => set(l.key, { quantity: Math.max(1, Math.trunc(Number(e.target.value) || 1)) })}
      />
    ),
    total: <Mono>{money(unknown(l) ? null : { amountMicros: totalOf(l), currency })}</Mono>,
    remove: (
      <Button size="icon-sm" variant="ghost" aria-label={t('money.lines.removeN', { n: i + 1 })} disabled={disabled || lines.length === 1} onClick={() => onChange(lines.filter((x) => x.key !== l.key))}>
        <Icon icon={Trash2} size="sm" />
      </Button>
    ),
  }));
  return (
    <div className="flex flex-col gap-3" data-testid="lines-editor">
      {narrow ? (
        rows.length > 0 ? (
          <ul className="divide-y divide-border rounded-md border border-border">
            {rows.map((row, i) => (
              <li key={row.key} className="flex flex-col gap-1.5 p-2" data-testid={`line-${i}`}>
                {row.item}
                <div className="flex items-center gap-1.5">
                  <div className="min-w-0 flex-1">{row.price}</div>
                  <span aria-hidden className="text-text-muted">
                    ×
                  </span>
                  {row.quantity}
                  {row.remove}
                </div>
                {row.choice}
              </li>
            ))}
          </ul>
        ) : null
      ) : (
        <div className="overflow-x-auto rounded-md border border-border">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead className="min-w-44">{t('money.lines.item')}</TableHead>
                <TableHead className="px-2">{t('money.lines.unit')}</TableHead>
                <TableHead className="px-2">{t('money.lines.quantity')}</TableHead>
                <TableHead className="px-2 text-end">{t('money.lines.total')}</TableHead>
                <TableHead className="px-1">
                  <span className="sr-only">{t('money.lines.remove')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map((row, i) => (
                <TableRow key={row.key} data-testid={`line-${i}`}>
                  <TableCell className="w-full max-w-0">
                    <div className="flex flex-col gap-1 py-1">
                      {row.item}
                      {row.choice}
                    </div>
                  </TableCell>
                  <TableCell className="px-2">{row.price}</TableCell>
                  <TableCell className="px-2">{row.quantity}</TableCell>
                  <TableCell className="px-2 text-end">{row.total}</TableCell>
                  <TableCell className="px-1">{row.remove}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
      <div className="flex items-center justify-between">
        <Button size="sm" disabled={disabled} onClick={() => onChange([...lines, newLine()])} data-testid="add-line">
          <Icon icon={Plus} size="sm" />
          {t('money.lines.add')}
        </Button>
        {sumRow}
      </div>
    </div>
  );
}
