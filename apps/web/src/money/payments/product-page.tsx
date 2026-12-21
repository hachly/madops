// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EditorGroup, EditorPage, FieldRow, Icon, Input, Label, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { useBlocker, useNavigate, useParams } from '@tanstack/react-router';
import { Boxes, Globe, ImagePlus, Info, MoreVertical, Plus, Tags, Trash2, X } from 'lucide-react';
import { useRef, useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ModulePage } from '../../pages/module-page.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { MediaPicker } from '../media-picker.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { errorOf, useAct } from '../common.tsx';
import { StockAdjust } from './catalogue.tsx';
import { useSellingCurrency } from './commerce-data.ts';
import { wholeOf } from './promotions.tsx';
import { PAYMENT_READS } from './types.ts';

type ProductOut = ToolOutput<'payments.products.get'>;
type Interval = 'day' | 'week' | 'month' | 'year';
const INTERVALS: readonly Interval[] = ['day', 'week', 'month', 'year'];

interface PriceDraft {
  key: string;
  id: string | null;
  currency: string | null;
  micros: number | null;
  recurring: boolean;
  interval: Interval;
  every: string;
}

interface OptionDraft {
  key: string;
  option: string;
  values: string;
}

interface VariantEdit {
  sku?: string;
  priceMicros?: number | null;
  stock?: string;
}

const comboKey = (options: Record<string, string>) => JSON.stringify(Object.entries(options).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));

const newPrice = (): PriceDraft => ({ key: crypto.randomUUID(), id: null, currency: null, micros: null, recurring: false, interval: 'month', every: '1' });

const pricesOf = (p: ProductOut | null): PriceDraft[] => {
  const live = p?.prices.filter((x) => x.active) ?? [];
  return live.length === 0
    ? [newPrice()]
    : live.map((x) => ({ key: x.id, id: x.id, currency: x.amount.currency, micros: x.amount.amountMicros, recurring: x.recurring !== null, interval: x.recurring?.interval ?? 'month', every: String(x.recurring?.every ?? 1) }));
};

const optionsOf = (p: ProductOut | null): OptionDraft[] => (p?.options ?? []).map((o) => ({ key: crypto.randomUUID(), option: o.option, values: o.values.join(', ') }));

const parseOptions = (drafts: readonly OptionDraft[]) =>
  drafts
    .map((d) => ({ option: d.option.trim(), values: [...new Set(d.values.split(',').map((v) => v.trim()).filter(Boolean))] }))
    .filter((o) => o.option !== '' && o.values.length > 0);

function combos(options: readonly { option: string; values: string[] }[]): Record<string, string>[] {
  let all: Record<string, string>[] = options.length ? [{}] : [];
  for (const o of options) all = all.flatMap((c) => o.values.map((v) => ({ ...c, [o.option]: v }))).slice(0, 100);
  return all;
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
  imageUrl: string;
  collection: string;
  taxCode: string;
  seoTitle: string;
  seoDescription: string;
  handle: string;
}

const detailsOf = (p: ProductOut | null): DetailsDraft => ({
  imageUrl: p?.imageUrl ?? '',
  collection: p?.collection ?? '',
  taxCode: p?.taxCode ?? '',
  seoTitle: p?.seo.title ?? '',
  seoDescription: p?.seo.description ?? '',
  handle: p?.seo.handle ?? '',
});

const detailsInput = (d: DetailsDraft) => {
  const or = (v: string) => (v.trim() === '' ? null : v.trim());
  return { imageUrl: or(d.imageUrl), collection: or(d.collection), taxCode: or(d.taxCode), seo: { title: or(d.seoTitle), description: or(d.seoDescription), handle: or(d.handle) } };
};

function ProductEditor({ subAccountId, product }: { subAccountId: string; product: ProductOut | null }) {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const toast = useToast();
  const navigate = useNavigate();
  const selling = useSellingCurrency();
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
  const setMoreOf = (key: keyof DetailsDraft) => (value: string) => setMore({ ...more, [key]: value });
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState(false);

  const parsed = parseOptions(options);
  const optionsChanged = JSON.stringify(parsed) !== JSON.stringify(product?.options ?? []);
  const variantsTouched = optionsChanged || Object.keys(edits).length > 0;
  const moreSaved = detailsOf(product);
  const pictureChanged = more.imageUrl !== moreSaved.imageUrl || more.collection !== moreSaved.collection || more.taxCode !== moreSaved.taxCode;
  const seoChanged = more.seoTitle !== moreSaved.seoTitle || more.seoDescription !== moreSaved.seoDescription || more.handle !== moreSaved.handle;
  const detailsChanged = name !== (product?.name ?? '') || description !== (product?.description ?? '') || pictureChanged || seoChanged;
  const priceText = (list: readonly PriceDraft[]) => JSON.stringify(list.map((p) => [p.id, p.micros, p.recurring, p.interval, p.every]));
  const pricingChanged = priceText(prices) !== priceText(pricesOf(product));
  const backordersChanged = backorders !== (product?.allowBackorders ?? false);
  const dirty = !saved && (detailsChanged || pricingChanged || variantsTouched || backordersChanged);
  const dirtyNow = useRef(dirty);
  dirtyNow.current = dirty;
  const blocker = useBlocker({ shouldBlockFn: ({ current, next }) => dirtyNow.current && current.pathname !== next.pathname, enableBeforeUnload: () => dirtyNow.current, withResolver: true });

  const existing = new Map((product?.variants ?? []).map((v) => [comboKey(v.options), v]));
  const rows = combos(parsed).map((options) => ({ options, key: comboKey(options), saved: existing.get(comboKey(options)) ?? null }));

  const back = () => void navigate({ to: '/s/$subAccountId/payments', params: { subAccountId }, search: { type: 'products' } });

  const priceInput = (c: string): NonNullable<ToolInput<'payments.products.update'>['prices']> =>
    prices
      .filter((p) => p.micros !== null)
      .map((p) => ({
        ...(p.id ? { id: p.id } : {}),
        amount: { amountMicros: p.micros ?? 0, currency: p.currency ?? c },
        ...(p.recurring ? { recurring: { interval: p.interval, every: wholeOf(p.every) ?? 1 } } : {}),
      }));
  const variantInput = (c: string): NonNullable<ToolInput<'payments.products.update'>['variants']> =>
    rows.map((r) => {
      const edit = edits[r.key] ?? {};
      const stock = edit.stock !== undefined ? wholeOf(edit.stock) : undefined;
      return {
        options: r.options,
        ...(edit.sku !== undefined && edit.sku.trim() !== '' ? { sku: edit.sku.trim() } : {}),
        ...(edit.priceMicros !== undefined && edit.priceMicros !== null ? { price: { amountMicros: edit.priceMicros, currency: r.saved?.price?.currency ?? c } } : {}),
        ...(r.saved === null ? { stock: stock ?? null } : {}),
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
          ...(variantsTouched ? { options: parsed, variants: variantInput(currency) } : {}),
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
      if (parsed.length > 0) await api.change('payments.products.update', { id: made.data.id, options: parsed, variants: variantInput(currency) });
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
      dirtyNow.current = false;
      setBusy(false);
      void navigate({ to: '/s/$subAccountId/payments/products/$productId', params: { subAccountId, productId: id }, replace: true });
    } catch (caught) {
      setBusy(false);
      setError(errorOf(caught));
      if (madeId) {
        api.cache.invalidate(...PAYMENT_READS);
        toast({ message: errorOf(caught).message, tone: 'danger' });
        dirtyNow.current = false;
        void navigate({ to: '/s/$subAccountId/payments/products/$productId', params: { subAccountId, productId: madeId }, replace: true });
      }
    }
  };

  const remove = async () => {
    if (!product) return;
    const done = await act({ tool: 'payments.products.delete', input: { id: product.id }, done: () => t('money.product.deleted', { name: product.name }), refresh: PAYMENT_READS });
    if (done) {
      setSaved(true);
      dirtyNow.current = false;
      back();
    }
  };

  const field = (path: string) => error?.fieldMessage(path) ?? null;
  const ready = currency !== null && name.trim() !== '' && prices.some((p) => p.micros !== null);
  const setPrice = (key: string, change: Partial<PriceDraft>) => setPrices(prices.map((p) => (p.key === key ? { ...p, ...change } : p)));
  const edit = (key: string, change: VariantEdit) => setEdits({ ...edits, [key]: { ...edits[key], ...change } });

  return (
    <EditorPage
      banner={
        blocker.status === 'blocked' ? (
          <Notice
            tone="warning"
            title={t('money.productPage.leave')}
            action={
              <div className="flex gap-2">
                <Button size="sm" variant="ghost" onClick={() => blocker.reset?.()} data-testid="editor-keep">
                  {t('money.productPage.keep')}
                </Button>
                <Button size="sm" variant="danger" onClick={() => blocker.proceed?.()} data-testid="editor-discard">
                  {t('money.productPage.discard')}
                </Button>
              </div>
            }
            data-testid="editor-leave"
          />
        ) : error && !error.body.fields ? (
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
          unsaved: (name !== (product?.name ?? '') || description !== (product?.description ?? '') || pictureChanged) && !saved,
          content: (
            <EditorGroup>
              <FieldRow label={t('money.productPage.picture')} error={field('imageUrl')}>
                <div className="flex items-center gap-3" data-testid="product-picture">
                  {more.imageUrl ? (
                    <img src={more.imageUrl} alt={t('money.productPage.pictureOf', { name: name.trim() || t('money.productPage.unsaved') })} className="h-20 w-20 rounded-md border border-border object-cover" />
                  ) : (
                    <div className="flex h-20 w-20 items-center justify-center rounded-md border border-dashed border-border text-text-muted">
                      <Icon icon={ImagePlus} />
                    </div>
                  )}
                  <div className="flex flex-col items-start gap-1">
                    <Button size="sm" onClick={() => setPicking(true)} data-testid="product-picture-choose">
                      {more.imageUrl ? t('money.productPage.pictureChange') : t('money.productPage.pictureChoose')}
                    </Button>
                    {more.imageUrl ? (
                      <Button size="sm" variant="ghost" onClick={() => setMoreOf('imageUrl')('')} data-testid="product-picture-remove">
                        <Icon icon={X} size="sm" />
                        {t('money.productPage.pictureRemove')}
                      </Button>
                    ) : null}
                  </div>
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
              <FieldRow label={t('money.productPage.taxCode')} htmlFor="product-tax-code" error={field('taxCode')}>
                <Input id="product-tax-code" className="font-mono" value={more.taxCode} placeholder={t('money.productPage.taxCodeExample')} onChange={(e) => setMoreOf('taxCode')(e.target.value)} data-testid="product-tax-code" />
              </FieldRow>
              <MediaPicker open={picking} onOpenChange={setPicking} accept="image/*" onPick={(files) => (files[0] ? setMoreOf('imageUrl')(files[0].url) : undefined)} />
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
                      {p.id && product?.prices.find((x) => x.id === p.id && x.amount.amountMicros !== p.micros) ? <p className="text-small text-text-muted">{t('money.productPage.newPriceNote')}</p> : null}
                    </div>
                  ))
                : null}
              {field('prices') ? <p className="text-small text-danger">{field('prices')}</p> : null}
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
                  <div key={o.key} className="flex flex-wrap items-end gap-3" data-testid={`product-option-${i}`}>
                    <FieldRow label={t('money.productPage.optionName')} htmlFor={`option-name-${i}`}>
                      <Input id={`option-name-${i}`} className="w-40" placeholder={t('money.productPage.optionNameExample')} value={o.option} onChange={(e) => setOptions(options.map((x) => (x.key === o.key ? { ...x, option: e.target.value } : x)))} />
                    </FieldRow>
                    <FieldRow label={t('money.productPage.optionValues')} htmlFor={`option-values-${i}`}>
                      <Input id={`option-values-${i}`} className="w-72" placeholder={t('money.productPage.optionValuesExample')} value={o.values} onChange={(e) => setOptions(options.map((x) => (x.key === o.key ? { ...x, values: e.target.value } : x)))} />
                    </FieldRow>
                    <Button size="icon-sm" variant="ghost" aria-label={t('money.productPage.removeOption', { n: i + 1 })} onClick={() => setOptions(options.filter((x) => x.key !== o.key))}>
                      <Icon icon={Trash2} size="sm" />
                    </Button>
                  </div>
                ))}
                {field('options') ? <p className="text-small text-danger">{field('options')}</p> : null}
                <Button size="sm" variant="ghost" className="self-start" onClick={() => setOptions([...options, { key: crypto.randomUUID(), option: '', values: '' }])} data-testid="product-add-option">
                  <Icon icon={Plus} size="sm" />
                  {t('money.productPage.addOption')}
                </Button>
              </EditorGroup>
              {rows.length > 0 && currency ? (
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
                        const label = Object.values(r.options).join(' / ');
                        return (
                          <TableRow key={r.key} data-testid={`product-variant-${label}`}>
                            <TableCell>{label}</TableCell>
                            <TableCell>
                              <Input className="w-40" aria-label={t('money.productPage.skuFor', { variant: label })} placeholder={r.saved?.sku ?? t('money.productPage.skuAuto')} value={e.sku ?? r.saved?.sku ?? ''} onChange={(ev) => edit(r.key, { sku: ev.target.value })} />
                            </TableCell>
                            <TableCell>
                              <MoneyInput className="w-32" label={t('money.productPage.priceFor', { variant: label })} value={e.priceMicros !== undefined ? e.priceMicros : (r.saved?.price?.amountMicros ?? null)} onChange={(v) => edit(r.key, { priceMicros: v })} currency={r.saved?.price?.currency ?? currency} />
                            </TableCell>
                            <TableCell>
                              {r.saved ? (
                                <StockAdjust variantId={r.saved.id} stock={r.saved.stock} label={label} />
                              ) : (
                                <Input className="w-24" inputMode="numeric" aria-label={t('money.productPage.stockFor', { variant: label })} placeholder={t('money.productPage.notTracked')} value={e.stock ?? ''} onChange={(ev) => edit(r.key, { stock: ev.target.value })} />
                              )}
                            </TableCell>
                          </TableRow>
                        );
                      })}
                    </TableBody>
                  </Table>
                  {field('variants') ? <p className="text-small text-danger">{field('variants')}</p> : null}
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
