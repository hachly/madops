// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EditorGroup, EditorPage, FieldRow, Icon, Input, Label, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { Boxes, ChevronDown, ChevronUp, Globe, ImagePlus, Info, MoreVertical, Plus, Tags, Trash2, X } from 'lucide-react';
import { useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { MediaPicker } from '../media-picker.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { errorOf, useAct, useMoney } from '../common.tsx';
import { StockAdjust } from './catalogue.tsx';
import { useSellingCurrency } from './commerce-data.ts';
import { wholeOf } from './promotions.tsx';
import { PAYMENT_READS } from './types.ts';

type ProductOut = ToolOutput<'payments.products.get'>;
type Interval = 'day' | 'week' | 'month' | 'year';
const INTERVALS: readonly Interval[] = ['day', 'week', 'month', 'year'];

export const gramsOf = (kg: string): number | null => (/^\d+([.,]\d{1,3})?$/.test(kg.trim()) ? Math.round(Number(kg.trim().replace(',', '.')) * 1000) : null);

interface PriceDraft {
  key: string;
  id: string | null;
  currency: string | null;
  micros: number | null;
  recurring: boolean;
  interval: Interval;
  every: string;
  payments: number | null;
  inStore: boolean;
}

interface ValueDraft {
  key: string;
  value: string;
  was: string | null;
  first?: true;
}

interface OptionDraft {
  key: string;
  option: string;
  was: string | null;
  values: ValueDraft[];
}

interface VariantEdit {
  sku?: string;
  priceMicros?: number | null;
  stock?: string;
  imageUrl?: string | null;
}

const comboKey = (options: Record<string, string>) => JSON.stringify(Object.entries(options).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));

const newPrice = (): PriceDraft => ({ key: crypto.randomUUID(), id: null, currency: null, micros: null, recurring: false, interval: 'month', every: '1', payments: null, inStore: true });

const pricesOf = (p: ProductOut | null): PriceDraft[] => {
  const live = p?.prices.filter((x) => x.active) ?? [];
  return live.length === 0
    ? [newPrice()]
    : live.map((x) => ({ key: x.id, id: x.id, currency: x.amount.currency, micros: x.amount.amountMicros, recurring: x.recurring !== null, interval: x.recurring?.interval ?? 'month', every: String(x.recurring?.every ?? 1), payments: x.recurring?.payments ?? null, inStore: x.inStore }));
};

const newValue = (value = ''): ValueDraft => ({ key: crypto.randomUUID(), value, was: null });

const newOption = (): OptionDraft => ({ key: crypto.randomUUID(), option: '', was: null, values: [{ ...newValue(), first: true }] });

const optionsOf = (p: ProductOut | null): OptionDraft[] =>
  (p?.options ?? []).map((o) => ({ key: crypto.randomUUID(), option: o.option, was: o.option, values: [...o.values.map((value) => ({ ...newValue(value), was: value })), newValue()] }));

const isBlank = (text: string) => text.trim() === '';

const parseOptions = (drafts: readonly OptionDraft[], product: ProductOut | null): OptionDraft[] =>
  drafts
    .map((d) => {
      const saved = product?.options.find((o) => o.option === d.was)?.values ?? [];
      const again = (v: ValueDraft) => saved.find((x) => x === v.value.trim() && !d.values.some((other) => other.was === x)) ?? null;
      return { ...d, option: d.option.trim(), values: d.values.filter((v) => !isBlank(v.value) || v.was !== null).map((v) => ({ ...v, value: v.value.trim(), was: v.was ?? again(v) })) };
    })
    .filter((o) => o.values.length > 0 && (o.option !== '' || o.was !== null || o.values.some((v) => v.value !== '')));

function moved<T>(list: readonly T[], from: number, to: number): T[] {
  const next = [...list];
  next.splice(to, 0, ...next.splice(from, 1));
  return next;
}

type SavedVariant = ProductOut['variants'][number];

interface VariantRow {
  key: string;
  options: Record<string, string>;
  saved: SavedVariant | null;
}

function combos(options: readonly OptionDraft[]): VariantRow[] {
  let all: VariantRow[] = [{ key: '', options: {}, saved: null }];
  for (const o of options) all = all.flatMap((c) => o.values.map((v) => ({ ...c, key: `${c.key} ${v.key}`, options: { ...c.options, [o.option]: v.value } }))).slice(0, 100);
  return all;
}

function variantsOf(options: readonly OptionDraft[], product: ProductOut | null): { rows: VariantRow[]; gone: SavedVariant[] } {
  const saved = product?.variants ?? [];
  if (saved.length === 0) return { rows: combos(options), gone: [] };
  const stays = (o: OptionDraft, v: ValueDraft) => v.was !== null || (o.was === null && v === (o.values.find((x) => x.first) ?? o.values[0]));
  const carried = saved.map((v): VariantRow | null => {
    const words: Record<string, string> = {};
    for (const o of options) {
      const had = o.was === null ? null : v.options[o.was];
      if (had === undefined) continue;
      const value = o.values.find((x) => (had === null ? stays(o, x) : x.was === had));
      if (!value) return null;
      words[o.option] = value.value;
    }
    return { key: v.id, options: words, saved: v };
  });
  const alike = (a: VariantRow) => carried.filter((b) => b !== null && comboKey(b.options) === comboKey(a.options)).length;
  const found = carried.filter((r) => r !== null);
  const joined = [...new Map(found.filter((r) => alike(r) > 1).map((r) => [comboKey(r.options), { ...r, key: `joined ${comboKey(r.options)}`, saved: null }])).values()];
  const kept = found.filter((r) => alike(r) === 1);
  const added = options.flatMap((_, at) => combos(options.map((o, i) => (i > at ? o : { ...o, values: o.values.filter((v) => stays(o, v) === i < at) }))));
  const rows = [...kept, ...joined, ...added];
  const place = (r: VariantRow) => options.map((o) => o.values.findIndex((v) => v.value === r.options[o.option]));
  const order = (a: VariantRow, b: VariantRow) => {
    const [x, y] = [place(a), place(b)];
    const at = x.findIndex((n, i) => n !== y[i]);
    return at < 0 ? 0 : (x[at] ?? 0) - (y[at] ?? 0);
  };
  return { rows: (rows.length > 0 ? rows : combos(options)).sort(order), gone: saved.filter((v) => !kept.some((r) => r.saved === v)) };
}

export function ProductScreen() {
  const api = useOptionalApi();
  const { subAccountId, productId } = useParams({ strict: false });
  if (!api || !subAccountId || !productId) return <ModulePage module="payments" />;
  return (
    <div className="px-4 pb-8 md:px-6" data-testid="product-page">
      {productId === 'new' ? <ProductEditor key="new" subAccountId={subAccountId} product={null} /> : <SavedProduct key={productId} subAccountId={subAccountId} id={productId} />}
    </div>
  );
}

function SavedProduct({ subAccountId, id }: { subAccountId: string; id: string }) {
  const { t } = useApp();
  const found = useToolQuery('payments.products.get', { id });
  if (found.error && !found.data) return <Notice className="mt-4" tone="danger" title={t('money.readError')} description={found.error.message} />;
  if (!found.data) return <Skeleton className="mt-4 h-96 w-full" />;
  return <ProductEditor key={JSON.stringify(found.data)} subAccountId={subAccountId} product={found.data} />;
}

type SectionId = 'details' | 'seo' | 'pricing' | 'variants';

interface DetailsDraft {
  pictures: string[];
  collection: string;
  taxCode: string;
  ships: boolean;
  giftCard: boolean;
  weightKg: string;
  seoTitle: string;
  seoDescription: string;
  handle: string;
}

const detailsOf = (p: ProductOut | null): DetailsDraft => ({
  pictures: p ? [...(p.imageUrl ? [p.imageUrl] : []), ...p.moreImageUrls] : [],
  collection: p?.collection ?? '',
  taxCode: p?.taxCode ?? '',
  ships: p?.giftCard ? true : (p?.ships ?? true),
  giftCard: p?.giftCard ?? false,
  weightKg: p?.weightGrams ? String(p.weightGrams / 1000) : '',
  seoTitle: p?.seo.title ?? '',
  seoDescription: p?.seo.description ?? '',
  handle: p?.seo.handle ?? '',
});

const detailsInput = (d: DetailsDraft) => {
  const or = (v: string) => (v.trim() === '' ? null : v.trim());
  return { imageUrl: d.pictures[0] ?? null, moreImageUrls: d.pictures.slice(1), collection: or(d.collection), taxCode: or(d.taxCode), ships: d.ships, giftCard: d.giftCard, weightGrams: d.weightKg.trim() === '' ? null : (gramsOf(d.weightKg) ?? null), seo: { title: or(d.seoTitle), description: or(d.seoDescription), handle: or(d.handle) } };
};

function ProductEditor({ subAccountId, product }: { subAccountId: string; product: ProductOut | null }) {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const toast = useToast();
  const navigate = useNavigate();
  const selling = useSellingCurrency();
  const money = useMoney();
  const currency = product?.prices.find((p) => p.active)?.amount.currency ?? product?.prices[0]?.amount.currency ?? selling;
  const [open, setOpen] = useState<SectionId>('details');
  const [name, setName] = useState(product?.name ?? '');
  const [description, setDescription] = useState(product?.description ?? '');
  const [prices, setPrices] = useState<PriceDraft[]>(() => pricesOf(product));
  const [options, setOptions] = useState<OptionDraft[]>(() => optionsOf(product));
  const [edits, setEdits] = useState<Record<string, VariantEdit>>({});
  const [backorders, setBackorders] = useState(product?.allowBackorders ?? false);
  const [more, setMore] = useState<DetailsDraft>(() => detailsOf(product));
  const [picking, setPicking] = useState(false);
  const [pickingFor, setPickingFor] = useState<string | null>(null);
  const setMoreOf = (key: Exclude<keyof DetailsDraft, 'ships' | 'giftCard' | 'pictures'>) => (value: string) => setMore({ ...more, [key]: value });
  const setPictures = (pictures: string[]) => setMore({ ...more, pictures });
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState(false);

  const parsed = parseOptions(options, product);
  const { rows, gone } = variantsOf(parsed, product);
  const optionsGiven = parsed.map((o) => ({ option: o.option, values: o.values.map((v) => v.value) }));
  const optionsChanged = JSON.stringify(optionsGiven) !== JSON.stringify(product?.options ?? []) || rows.some((r) => r.saved && comboKey(r.saved.options) !== comboKey(r.options));
  const variantsTouched = optionsChanged || Object.keys(edits).length > 0;
  const nameProblem = (names: readonly string[], at: number) => (isBlank(names[at] ?? '') ? t('money.productPage.optionBlank') : names.findIndex((n) => n.trim() === names[at]?.trim()) < at ? t('money.productPage.optionTwice') : null);
  const optionProblem = (key: string) => {
    const at = parsed.findIndex((o) => o.key === key);
    return at < 0 ? null : nameProblem(parsed.map((o) => o.option), at);
  };
  const valueProblem = (option: string, key: string) => {
    const values = parsed.find((o) => o.key === option)?.values ?? [];
    const at = values.findIndex((v) => v.key === key);
    return at < 0 ? null : nameProblem(values.map((v) => v.value), at);
  };
  const optionsWrong = parsed.some((o) => optionProblem(o.key) !== null || o.values.some((v) => valueProblem(o.key, v.key) !== null));
  const tracked = product?.variants.some((v) => v.stock !== null) ?? false;
  const stockOf = (r: VariantRow) => edits[r.key]?.stock ?? (tracked ? '0' : '');
  const stockWrong = rows.some((r) => r.saved === null && !isBlank(stockOf(r)) && wholeOf(stockOf(r)) === undefined);
  const weightWrong = more.weightKg.trim() !== '' && gramsOf(more.weightKg) === null;
  const moreSaved = detailsOf(product);
  const pictureChanged = more.pictures.join('\n') !== moreSaved.pictures.join('\n') || more.collection !== moreSaved.collection || more.taxCode !== moreSaved.taxCode;
  const shippingChanged = more.ships !== moreSaved.ships || more.giftCard !== moreSaved.giftCard || more.weightKg !== moreSaved.weightKg;
  const seoChanged = more.seoTitle !== moreSaved.seoTitle || more.seoDescription !== moreSaved.seoDescription || more.handle !== moreSaved.handle;
  const detailsChanged = name !== (product?.name ?? '') || description !== (product?.description ?? '') || pictureChanged || shippingChanged || seoChanged;
  const priceText = (list: readonly PriceDraft[]) => JSON.stringify(list.map((p) => [p.id, p.micros, p.recurring, p.interval, p.every, p.inStore]));
  const pricingChanged = priceText(prices) !== priceText(pricesOf(product));
  const backordersChanged = backorders !== (product?.allowBackorders ?? false);
  const dirty = !saved && (detailsChanged || pricingChanged || variantsTouched || backordersChanged);
  const guard = useLeaveGuard(() => dirty);

  const back = () => void navigate({ to: '/s/$subAccountId/payments', params: { subAccountId }, search: { type: 'products' } });

  const priceInput = (c: string): NonNullable<ToolInput<'payments.products.update'>['prices']> =>
    prices
      .filter((p) => p.micros !== null)
      .map((p) => ({
        ...(p.id ? { id: p.id } : {}),
        amount: { amountMicros: p.micros ?? 0, currency: p.currency ?? c },
        ...(p.recurring ? { recurring: { interval: p.interval, every: wholeOf(p.every) ?? 1, ...(p.payments === null ? {} : { payments: p.payments }) } } : { recurring: null }),
        ...(p.inStore && product?.prices.find((x) => x.id === p.id)?.inStore !== false ? {} : { inStore: p.inStore }),
      }));
  const variantInput = (c: string): NonNullable<ToolInput<'payments.products.update'>['variants']> =>
    rows.map((r) => {
      const edit = edits[r.key] ?? {};
      return {
        ...(r.saved ? { id: r.saved.id } : {}),
        options: r.options,
        ...(edit.sku !== undefined ? { sku: edit.sku.trim() } : {}),
        ...(edit.priceMicros !== undefined ? { price: edit.priceMicros === null ? null : { amountMicros: edit.priceMicros, currency: r.saved?.price?.currency ?? c } } : {}),
        ...(edit.imageUrl !== undefined ? { imageUrl: edit.imageUrl } : {}),
        ...(r.saved === null ? { stock: wholeOf(stockOf(r)) ?? null } : {}),
      };
    });

  const save = async () => {
    if (!currency) return;
    setBusy(true);
    setError(null);
    if (product) {
      await act({
        tool: 'payments.products.update',
        input: {
          id: product.id,
          ...(detailsChanged ? { name: name.trim(), description: description.trim() || null, ...detailsInput(more) } : {}),
          ...(pricingChanged ? { prices: priceInput(currency) } : {}),
          ...(backordersChanged ? { allowBackorders: backorders } : {}),
          ...(variantsTouched ? { options: optionsGiven, variants: variantInput(currency), ...(gone.length > 0 ? { removeVariants: gone.map((v) => v.id) } : {}) } : {}),
        },
        done: (p) => t('money.product.saved', { name: p.name }),
        refresh: [...PAYMENT_READS, 'payments.products.get'],
        onError: (caught) => {
          setError(caught);
          return true;
        },
      });
      setBusy(false);
      return;
    }
    let madeId: string | null = null;
    try {
      const made = await api.change('payments.products.create', { name: name.trim(), ...(description.trim() ? { description: description.trim() } : {}), ...detailsInput(more), prices: priceInput(currency), ...(backorders ? { allowBackorders: true } : {}) });
      madeId = made.data.id;
      if (variantsTouched) await api.change('payments.products.update', { id: made.data.id, options: optionsGiven, variants: variantInput(currency) });
      api.cache.invalidate(...PAYMENT_READS);
      const id = made.data.id;
      toast({
        message: t('money.product.made', { name: made.data.name }),
        actionLabel: t('records.undo'),
        onAction: () =>
          void api.change('payments.products.delete', { id }).then(
            () => {
              api.cache.invalidate(...PAYMENT_READS);
              toast({ message: t('records.undone') });
            },
            (caught: unknown) => toast({ message: errorOf(caught).message, tone: 'danger' }),
          ),
      });
      setSaved(true);
      setBusy(false);
      void navigate({ to: '/s/$subAccountId/payments/products/$productId', params: { subAccountId, productId: id }, replace: true, ignoreBlocker: true });
    } catch (caught) {
      setBusy(false);
      setError(errorOf(caught));
      if (madeId) {
        api.cache.invalidate(...PAYMENT_READS);
        toast({ message: errorOf(caught).message, tone: 'danger' });
        void navigate({ to: '/s/$subAccountId/payments/products/$productId', params: { subAccountId, productId: madeId }, replace: true, ignoreBlocker: true });
      }
    }
  };

  const remove = async () => {
    if (!product) return;
    const done = await act({ tool: 'payments.products.delete', input: { id: product.id }, done: () => t('money.product.deleted', { name: product.name }), refresh: PAYMENT_READS });
    if (done) {
      setSaved(true);
      guard.release();
      back();
    }
  };

  const field = (path: string) => error?.fieldMessage(path) ?? null;
  const ready = currency !== null && name.trim() !== '' && prices.some((p) => p.micros !== null) && !weightWrong && !optionsWrong && !stockWrong;
  const setPrice = (key: string, change: Partial<PriceDraft>) => setPrices(prices.map((p) => (p.key === key ? { ...p, ...change } : p)));
  const setOption = (key: string, change: Partial<OptionDraft>) => setOptions(options.map((o) => (o.key === key ? { ...o, ...change } : o)));
  const typeValue = (o: OptionDraft, v: ValueDraft, text: string) => {
    const [first = '', ...more] = v.was === null ? text.split(',') : [text];
    const next = o.values.flatMap((x) => (x.key === v.key ? [{ ...v, value: first }, ...more.filter((m) => !isBlank(m)).map((m) => newValue(m.trim()))] : [x]));
    const last = next.at(-1);
    const values = last && isBlank(last.value) && last.was === null ? next : [...next, newValue()];
    setOption(o.key, { values });
    if (more.length > 0) requestAnimationFrame(() => document.getElementById(`option-value-${values.at(-1)?.key ?? ''}`)?.focus());
  };
  const edit = (key: string, change: VariantEdit) => setEdits({ ...edits, [key]: { ...edits[key], ...change } });

  return (
    <EditorPage
      banner={
        error && !error.body.fields ? (
          <Notice tone="danger" title={t('money.product.refused')} description={error.message} data-testid="product-refused" />
        ) : currency === null ? (
          <Notice tone="warning" title={t('money.productPage.noCurrency')} description={t('money.productPage.noCurrencyDescription')} />
        ) : null
      }
      title={product ? product.name : name.trim() || t('money.productPage.unsaved')}
      titleExtra={product?.deletedAt ? <Badge>{t('money.productPage.deleted')}</Badge> : null}
      backLabel={t('money.productPage.back')}
      onBack={back}
      actions={
        <>
          {guard.question}
          {product ? (
            <Menu>
              <MenuTrigger asChild>
                <Button size="icon" variant="ghost" aria-label={t('money.product.menu', { name: product.name })} data-testid="product-menu">
                  <Icon icon={MoreVertical} />
                </Button>
              </MenuTrigger>
              <MenuContent>
                <MenuItem onSelect={() => void remove()} data-testid="product-delete">
                  <Icon icon={Trash2} size="sm" />
                  {t('money.product.delete')}
                </MenuItem>
              </MenuContent>
            </Menu>
          ) : null}
          <Button variant="primary" disabled={busy || !ready || (product !== null && !dirty)} onClick={() => void save()} data-testid="product-submit">
            {product ? t('money.product.save') : t('money.product.create')}
          </Button>
        </>
      }
      navLabel={t('money.productPage.sections')}
      unsavedLabel={t('money.productPage.unsavedSection')}
      value={open}
      onValueChange={(v) => setOpen(v as SectionId)}
      sections={[
        {
          id: 'details',
          label: t('money.productPage.details'),
          icon: Info,
          unsaved: (name !== (product?.name ?? '') || description !== (product?.description ?? '') || pictureChanged || shippingChanged) && !saved,
          content: (
            <EditorGroup>
              <FieldRow label={t('money.productPage.pictures')} error={field('imageUrl') ?? field('moreImageUrls')}>
                <div className="flex flex-wrap items-start gap-3" data-testid="product-picture">
                  {more.pictures.map((url, i) => (
                    <div key={url} className="flex w-24 flex-col items-center gap-1">
                      <img src={url} alt={t('money.productPage.pictureOf', { name: name.trim() || t('money.productPage.unsaved') })} className="h-28 w-24 rounded-md border border-border object-cover" />
                      <div className="flex items-center">
                        {i === 0 ? (
                          <span className="text-small text-text-secondary">{t('money.productPage.pictureMain')}</span>
                        ) : (
                          <Button size="sm" variant="ghost" onClick={() => setPictures([url, ...more.pictures.filter((x) => x !== url)])} data-testid="product-picture-main">
                            {t('money.productPage.pictureMakeMain')}
                          </Button>
                        )}
                        <Button size="icon-sm" variant="ghost" aria-label={t('money.productPage.pictureRemove')} onClick={() => setPictures(more.pictures.filter((x) => x !== url))} data-testid="product-picture-remove">
                          <Icon icon={X} size="sm" />
                        </Button>
                      </div>
                    </div>
                  ))}
                  <Button className="h-28 w-24 flex-col border-dashed" onClick={() => setPicking(true)} data-testid="product-picture-choose">
                    <Icon icon={ImagePlus} />
                    {t('money.productPage.pictureAdd')}
                  </Button>
                </div>
              </FieldRow>
              <FieldRow label={t('money.product.name')} htmlFor="product-name" error={field('name')}>
                <Input id="product-name" autoFocus={product === null} value={name} onChange={(e) => setName(e.target.value)} data-testid="product-name" />
              </FieldRow>
              <FieldRow label={t('money.product.description')} htmlFor="product-description" error={field('description')}>
                <Textarea id="product-description" rows={5} value={description} onChange={(e) => setDescription(e.target.value)} data-testid="product-description" />
              </FieldRow>
              <FieldRow label={t('money.productPage.collection')} htmlFor="product-collection" error={field('collection')}>
                <Input id="product-collection" value={more.collection} placeholder={t('money.productPage.collectionExample')} onChange={(e) => setMoreOf('collection')(e.target.value)} data-testid="product-collection" />
              </FieldRow>
              <div className="flex items-start gap-2">
                <Switch id="product-gift-card" checked={more.giftCard} onCheckedChange={(giftCard) => setMore({ ...more, giftCard })} data-testid="product-gift-card" />
                <div className="flex flex-col">
                  <Label htmlFor="product-gift-card">{t('money.productPage.giftCard')}</Label>
                  {more.giftCard ? <span className="text-small text-text-muted">{t('money.productPage.giftCardHint')}</span> : null}
                </div>
              </div>
              {more.giftCard ? null : (
                <>
                  <FieldRow label={t('money.productPage.taxCode')} htmlFor="product-tax-code" error={field('taxCode')}>
                    <Input id="product-tax-code" className="font-mono" value={more.taxCode} placeholder={t('money.productPage.taxCodeExample')} onChange={(e) => setMoreOf('taxCode')(e.target.value)} data-testid="product-tax-code" />
                  </FieldRow>
                  <div className="flex items-center gap-2">
                    <Switch id="product-ships" checked={more.ships} onCheckedChange={(ships) => setMore({ ...more, ships })} data-testid="product-ships" />
                    <Label htmlFor="product-ships">{t('money.productPage.ships')}</Label>
                  </div>
                  {more.ships ? (
                    <FieldRow label={t('money.productPage.weight')} htmlFor="product-weight" error={weightWrong ? t('money.productPage.weightWrong') : field('weightGrams')}>
                      <Input id="product-weight" inputMode="decimal" className="w-32" value={more.weightKg} onChange={(e) => setMoreOf('weightKg')(e.target.value)} data-testid="product-weight" />
                    </FieldRow>
                  ) : null}
                </>
              )}
              <MediaPicker open={picking} onOpenChange={setPicking} accept="image/*" multiple onPick={(files) => setPictures([...new Set([...more.pictures, ...files.map((f) => f.url)])])} />
            </EditorGroup>
          ),
        },
        {
          id: 'seo',
          label: t('money.productPage.seo'),
          icon: Globe,
          unsaved: seoChanged && !saved,
          content: (
            <EditorGroup>
              <FieldRow label={t('money.productPage.seoTitle')} htmlFor="product-seo-title" error={field('seo.title')}>
                <Input id="product-seo-title" value={more.seoTitle} placeholder={name.trim()} onChange={(e) => setMoreOf('seoTitle')(e.target.value)} data-testid="product-seo-title" />
              </FieldRow>
              <FieldRow label={t('money.productPage.seoDescription')} htmlFor="product-seo-description" error={field('seo.description')}>
                <Textarea id="product-seo-description" rows={3} value={more.seoDescription} onChange={(e) => setMoreOf('seoDescription')(e.target.value)} data-testid="product-seo-description" />
              </FieldRow>
              <FieldRow label={t('money.productPage.handle')} htmlFor="product-handle" error={field('seo.handle')}>
                <Input id="product-handle" className="font-mono" value={more.handle} placeholder={t('money.productPage.handleExample')} onChange={(e) => setMoreOf('handle')(e.target.value)} data-testid="product-handle" />
              </FieldRow>
            </EditorGroup>
          ),
        },
        {
          id: 'pricing',
          label: t('money.productPage.pricing'),
          icon: Tags,
          unsaved: pricingChanged && !saved,
          content: (
            <EditorGroup>
              {currency
                ? prices.map((p, i) => (
                    <div key={p.key} className="flex flex-col gap-3 rounded-md border border-border p-3" data-testid={`product-price-${i}`}>
                      <div className="flex flex-wrap items-end gap-3">
                        <FieldRow label={t('money.productPage.priceType')} htmlFor={`price-type-${i}`}>
                          <Select value={p.recurring ? 'recurring' : 'once'} onValueChange={(v) => setPrice(p.key, { recurring: v === 'recurring' })}>
                            <SelectTrigger id={`price-type-${i}`} className="w-40" data-testid={`product-price-type-${i}`}>
                              <SelectValue />
                            </SelectTrigger>
                            <SelectContent>
                              <SelectItem value="once">{t('money.product.type.once')}</SelectItem>
                              <SelectItem value="recurring">{t('money.product.type.recurring')}</SelectItem>
                            </SelectContent>
                          </Select>
                        </FieldRow>
                        <FieldRow label={t('money.productPage.amount')} htmlFor={`price-amount-${i}`} error={field(`prices.${i}.amount`)}>
                          <MoneyInput id={`price-amount-${i}`} className="w-40" value={p.micros} onChange={(v) => setPrice(p.key, { micros: v })} currency={p.currency ?? currency} />
                        </FieldRow>
                        {p.recurring ? (
                          <>
                            <FieldRow label={t('money.productPage.every')} htmlFor={`price-every-${i}`} error={field(`prices.${i}.recurring.every`)}>
                              <Input id={`price-every-${i}`} inputMode="numeric" className="w-20" value={p.every} onChange={(e) => setPrice(p.key, { every: e.target.value })} data-testid={`product-price-every-${i}`} />
                            </FieldRow>
                            <FieldRow label={t('money.productPage.interval')} htmlFor={`price-interval-${i}`}>
                              <Select value={p.interval} onValueChange={(v) => setPrice(p.key, { interval: v as Interval })}>
                                <SelectTrigger id={`price-interval-${i}`} className="w-36" data-testid={`product-price-interval-${i}`}>
                                  <SelectValue />
                                </SelectTrigger>
                                <SelectContent>
                                  {INTERVALS.map((iv) => (
                                    <SelectItem key={iv} value={iv}>
                                      {t(`money.productPage.intervalPlural.${iv}` as MessageKey)}
                                    </SelectItem>
                                  ))}
                                </SelectContent>
                              </Select>
                            </FieldRow>
                          </>
                        ) : null}
                        <Button size="icon-sm" variant="ghost" className="ms-auto" aria-label={t('money.product.removePrice', { n: i + 1 })} disabled={prices.length === 1} onClick={() => setPrices(prices.filter((x) => x.key !== p.key))}>
                          <Icon icon={Trash2} size="sm" />
                        </Button>
                      </div>
                      {field(`prices.${i}.id`) ? <p className="text-small text-danger">{field(`prices.${i}.id`)}</p> : p.id && product?.prices.find((x) => x.id === p.id && x.amount.amountMicros !== p.micros) ? <p className="text-small text-text-muted">{t('money.productPage.newPriceNote')}</p> : null}
                      {p.recurring && p.payments !== null && p.micros !== null ? <p className="text-small text-text-muted" data-testid={`product-price-payments-${i}`}>{t('money.price.payments', { count: p.payments, amount: money({ amountMicros: p.micros, currency: p.currency ?? currency }) })}</p> : null}
                      {prices.length > 1 || !p.inStore ? (
                        <div className="flex items-center gap-2">
                          <Switch id={`price-in-store-${i}`} checked={p.inStore} onCheckedChange={(inStore) => setPrice(p.key, { inStore })} data-testid={`product-price-in-store-${i}`} />
                          <Label htmlFor={`price-in-store-${i}`}>{t('money.productPage.inStore')}</Label>
                        </div>
                      ) : null}
                    </div>
                  ))
                : null}
              {field('prices') && !prices.some((_, i) => field(`prices.${i}.id`)) ? <p className="text-small text-danger">{field('prices')}</p> : null}
              <Button size="sm" variant="ghost" className="self-start" onClick={() => setPrices([...prices, newPrice()])} data-testid="product-add-price">
                <Icon icon={Plus} size="sm" />
                {t('money.productPage.addPrice')}
              </Button>
            </EditorGroup>
          ),
        },
        {
          id: 'variants',
          label: t('money.productPage.variants'),
          icon: Boxes,
          unsaved: (variantsTouched || backordersChanged) && !saved,
          content: (
            <>
              <EditorGroup title={t('money.productPage.options')}>
                {options.map((o, i) => (
                  <div key={o.key} className="flex max-w-xl flex-col gap-3 rounded-md border border-border p-3" data-testid={`product-option-${i}`}>
                    <div className="flex items-end gap-1">
                      <FieldRow className="min-w-0 flex-1" label={t('money.productPage.optionName')} htmlFor={`option-name-${i}`} error={optionProblem(o.key)}>
                        <Input id={`option-name-${i}`} placeholder={t('money.productPage.optionNameExample')} value={o.option} onChange={(e) => setOption(o.key, { option: e.target.value })} />
                      </FieldRow>
                      <OrderButtons name={o.option.trim() || t('money.productPage.optionName')} at={i} count={options.length} onMove={(to) => setOptions(moved(options, i, to))} />
                      <Button size="icon-sm" variant="ghost" aria-label={t('money.productPage.removeOption', { n: i + 1 })} onClick={() => setOptions(options.filter((x) => x.key !== o.key))}>
                        <Icon icon={Trash2} size="sm" />
                      </Button>
                    </div>
                    <FieldRow label={t('money.productPage.optionValues')}>
                      <ul className="flex flex-col gap-2">
                        {o.values.map((v, n) => {
                          const problem = valueProblem(o.key, v.key);
                          const blank = v.was === null && isBlank(v.value);
                          return (
                            <li key={v.key} className="flex flex-col gap-1">
                              <span className="flex items-center gap-1">
                                <Input
                                  id={`option-value-${v.key}`}
                                  className="min-w-0 flex-1"
                                  aria-label={t('money.productPage.valueOf', { option: o.option.trim() || t('money.productPage.optionName'), n: n + 1 })}
                                  placeholder={o.values.length === 1 ? t('money.productPage.optionValuesExample') : t('money.productPage.addValue')}
                                  value={v.value}
                                  onChange={(e) => typeValue(o, v, e.target.value)}
                                  onKeyDown={(e) => {
                                    if (e.key === 'Enter') document.getElementById(`option-value-${o.values[n + 1]?.key ?? ''}`)?.focus();
                                  }}
                                  data-testid={`product-option-${i}-value`}
                                />
                                {blank ? null : (
                                  <>
                                    <OrderButtons name={v.value} at={n} count={o.values.length - 1} onMove={(to) => setOption(o.key, { values: moved(o.values, n, to) })} />
                                    <Button size="icon-sm" variant="ghost" aria-label={t('money.productPage.removeValue', { value: v.value })} onClick={() => setOption(o.key, { values: o.values.filter((x) => x.key !== v.key) })}>
                                      <Icon icon={X} size="sm" />
                                    </Button>
                                  </>
                                )}
                              </span>
                              {problem ? <p className="text-small text-danger">{problem}</p> : null}
                            </li>
                          );
                        })}
                      </ul>
                    </FieldRow>
                  </div>
                ))}
                {variantsTouched && gone.length > 0 ? (
                  <Notice
                    tone="warning"
                    data-testid="product-variants-gone"
                    title={gone.some((v) => v.stock) ? t('money.productPage.removesStock', { count: gone.length, stock: gone.reduce((sum, v) => sum + (v.stock ?? 0), 0) }) : t('money.productPage.removes', { count: gone.length })}
                    description={gone.map((v) => Object.values(v.options).join(' / ') || product?.name).join(' · ')}
                  />
                ) : null}
                {field('options') ? <p className="text-small text-danger">{field('options')}</p> : null}
                <Button size="sm" variant="ghost" className="self-start" onClick={() => setOptions([...options, newOption()])} data-testid="product-add-option">
                  <Icon icon={Plus} size="sm" />
                  {t('money.productPage.addOption')}
                </Button>
              </EditorGroup>
              {currency ? (
                <EditorGroup>
                  <Table data-testid="product-variants">
                    <TableHeader>
                      <TableRow>
                        <TableHead>{t('money.productPage.variant')}</TableHead>
                        <TableHead>{t('money.productPage.sku')}</TableHead>
                        <TableHead>{t('money.productPage.variantPrice')}</TableHead>
                        <TableHead>{t('money.productPage.stock')}</TableHead>
                      </TableRow>
                    </TableHeader>
                    <TableBody>
                      {rows.map((r) => {
                        const e = edits[r.key] ?? {};
                        const label = Object.values(r.options).join(' / ') || name.trim() || t('money.productPage.unsaved');
                        const picture = e.imageUrl !== undefined ? e.imageUrl : (r.saved?.imageUrl ?? null);
                        return (
                          <TableRow key={r.key} data-testid={`product-variant-${label}`}>
                            <TableCell>
                              {parsed.length ? (
                                <span className="flex items-center gap-2">
                                  <Button size="icon" className={picture ? 'overflow-hidden p-0' : 'border-dashed'} aria-label={t('money.productPage.pictureOf', { name: label })} onClick={() => setPickingFor(r.key)} data-testid="product-variant-picture">
                                    {picture ? <img src={picture} alt="" className="size-full object-cover" /> : <Icon icon={ImagePlus} size="sm" />}
                                  </Button>
                                  {label}
                                  {picture ? (
                                    <Button size="icon-sm" variant="ghost" aria-label={t('money.productPage.pictureRemove')} onClick={() => edit(r.key, { imageUrl: null })} data-testid="product-variant-picture-remove">
                                      <Icon icon={X} size="sm" />
                                    </Button>
                                  ) : null}
                                </span>
                              ) : (
                                label
                              )}
                            </TableCell>
                            <TableCell>
                              <Input className="w-40" aria-label={t('money.productPage.skuFor', { variant: label })} placeholder={t('money.productPage.skuAuto')} value={e.sku ?? r.saved?.sku ?? ''} onChange={(ev) => edit(r.key, { sku: ev.target.value })} />
                            </TableCell>
                            <TableCell>
                              <MoneyInput className="w-32" label={t('money.productPage.priceFor', { variant: label })} value={e.priceMicros !== undefined ? e.priceMicros : (r.saved?.price?.amountMicros ?? null)} onChange={(v) => edit(r.key, { priceMicros: v })} currency={r.saved?.price?.currency ?? currency} placeholder={prices.find((p) => p.micros !== null)?.micros ?? null} />
                            </TableCell>
                            <TableCell>
                              {r.saved ? (
                                <StockAdjust variantId={r.saved.id} stock={r.saved.stock} label={label} />
                              ) : (
                                <Input className="w-32" inputMode="numeric" aria-label={t('money.productPage.stockFor', { variant: label })} placeholder={t('money.productPage.notTracked')} value={stockOf(r)} onChange={(ev) => edit(r.key, { stock: ev.target.value })} />
                              )}
                            </TableCell>
                          </TableRow>
                        );
                      })}
                    </TableBody>
                  </Table>
                  <MediaPicker open={pickingFor !== null} onOpenChange={(open) => (open ? null : setPickingFor(null))} accept="image/*" onPick={(files) => (files[0] && pickingFor !== null ? edit(pickingFor, { imageUrl: files[0].url }) : undefined)} />
                  {(field('variants') ?? field('removeVariants')) ? <p className="text-small text-danger">{field('variants') ?? field('removeVariants')}</p> : null}
                </EditorGroup>
              ) : null}
              <EditorGroup
                title={t('money.productPage.backorders')}
                aside={
                  <span className="flex items-center gap-2">
                    <Label htmlFor="product-backorders" className="sr-only">
                      {t('money.productPage.backorders')}
                    </Label>
                    <Switch id="product-backorders" checked={backorders} onCheckedChange={setBackorders} data-testid="product-backorders" />
                  </span>
                }
              />
            </>
          ),
        },
      ]}
    />
  );
}

function OrderButtons({ name, at, count, onMove }: { name: string; at: number; count: number; onMove: (to: number) => void }) {
  const { t } = useApp();
  return count < 2 ? null : (
    <>
      <Button size="icon-sm" variant="ghost" aria-label={t('money.productPage.moveUp', { name })} disabled={at === 0} onClick={() => onMove(at - 1)}>
        <Icon icon={ChevronUp} size="sm" />
      </Button>
      <Button size="icon-sm" variant="ghost" aria-label={t('money.productPage.moveDown', { name })} disabled={at === count - 1} onClick={() => onMove(at + 1)}>
        <Icon icon={ChevronDown} size="sm" />
      </Button>
    </>
  );
}
