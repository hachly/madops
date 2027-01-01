// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Notice, Popover, PopoverContent, PopoverTrigger, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { Boxes, Download, MoreHorizontal, Package, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf, useAct } from '../common.tsx';
import { priceWith, usePriceLabel } from './lines-editor.tsx';
import { ListBody, ListCard, PAGE_SIZE, SearchBox } from './list-parts.tsx';
import { Pager, useCursorPages } from '../../shared/pages.tsx';
import { useAccountName } from './transaction-panel.tsx';
import { PAYMENT_READS, type Product } from './types.ts';
import { ImportDialog, type ImportTarget } from '../../crm/import-dialog.tsx';
import { paymentAccountNames } from '../../shared/payment-account-name.ts';
import { IfMay } from '../../shared/may.tsx';

const typeOf = (p: Product): 'once' | 'recurring' | 'both' => {
  const live = p.prices.filter((x) => x.active);
  const repeats = live.filter((x) => x.recurring !== null).length;
  return repeats === 0 ? 'once' : repeats === live.length ? 'recurring' : 'both';
};

type Listed = ToolOutput<'payments.products.list'>['products'][number];

const rangeOf = (p: Listed, price: Listed['prices'][number]) => {
  const sold = p.variants.map((v) => priceWith(price, v)).sort((a, b) => a.amount.amountMicros - b.amount.amountMicros);
  const [low, high] = [sold[0] ?? price, sold.at(-1) ?? price];
  return low.amount.amountMicros === high.amount.amountMicros ? [low] : [low, high];
};

export function ProductsList({ onNew }: { onNew: () => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  const priceLabel = usePriceLabel();
  const [query, setQuery] = useState('');
  const pages = useCursorPages(query);
  const list = useToolQuery('payments.products.list', { limit: PAGE_SIZE, ...(query ? { query } : {}), ...(pages.cursor ? { cursor: pages.cursor } : {}) });
  const trash = (p: Product) => void act({ tool: 'payments.products.delete', input: { id: p.id }, done: () => t('money.product.deleted', { name: p.name }), refresh: PAYMENT_READS });
  const open = (p: Product) => {
    if (subAccountId) void navigate({ to: '/s/$subAccountId/payments/products/$productId', params: { subAccountId, productId: p.id } });
  };
  return (
    <ListCard
      label={t('money.payments.filters')}
      toolbar={
        <>
          {list.data ? <span className="text-body text-text-secondary" data-testid="products-count">{t('money.product.count', { count: format.number(list.data.count) })}</span> : null}
          <SearchBox label={t('money.product.search')} onSearch={setQuery} testId="products-search" />
        </>
      }
    >
      <ListBody
        query={list}
        empty={(d) => d.products.length === 0}
        icon={Package}
        emptyTitle={query ? t('money.payments.noMatch') : t('money.product.empty')}
        emptyAction={query ? undefined : <IfMay tool="payments.invoices.create"><Button variant="primary" onClick={onNew}>{t('money.product.new')}</Button></IfMay>}
        testId="products"
      >
        {(d) => (
          <Table phone={[1, 3, 6]} data-testid="products-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('money.product.name')}</TableHead>
                <TableHead>{t('money.product.type')}</TableHead>
                <TableHead>{t('money.product.prices')}</TableHead>
                <TableHead className="text-end">{t('money.productPage.variants')}</TableHead>
                <TableHead className="text-end">{t('money.inventory.available')}</TableHead>
                <TableHead>{t('money.product.created')}</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">{t('money.payments.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.products.map((p) => (
                <TableRow
                  key={p.id}
                  tabIndex={0}
                  className="cursor-pointer"
                  onClick={() => open(p)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') open(p);
                  }}
                  data-testid={`product-row-${p.name}`}
                >
                  <TableCell>
                    <div className="flex min-w-0 items-center gap-3">
                      {p.imageUrl ? <img src={p.imageUrl} alt="" className="h-9 w-9 shrink-0 rounded-sm border border-border object-cover" /> : null}
                      <div className="flex min-w-0 flex-col">
                        <span className="text-body-medium text-text">{p.name}</span>
                        {p.description ? <span className="max-w-120 truncate text-small text-text-muted">{p.description}</span> : null}
                      </div>
                    </div>
                  </TableCell>
                  <TableCell>{t(`money.product.type.${typeOf(p)}` as MessageKey)}</TableCell>
                  <TableCell>
                    <span className="flex flex-wrap gap-x-3">
                      {p.prices
                        .filter((x) => x.active)
                        .map((x) => (
                          <Mono key={x.id}>{rangeOf(p, x).map(priceLabel).join(' – ')}</Mono>
                        ))}
                    </span>
                  </TableCell>
                  <TableCell className="text-end">
                    <Mono>{p.variants.length > 0 ? format.number(p.variants.length) : '—'}</Mono>
                  </TableCell>
                  <TableCell className="text-end" data-testid={`product-stock-${p.name}`}>
                    <StockLeft product={p} />
                  </TableCell>
                  <TableCell>{format.date(new Date(p.createdAt))}</TableCell>
                  <TableCell onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                    <Menu>
                      <MenuTrigger asChild>
                        <Button size="icon-sm" variant="ghost" aria-label={t('money.product.menu', { name: p.name })}>
                          <MoreHorizontal className="size-icon-sm" />
                        </Button>
                      </MenuTrigger>
                      <MenuContent>
                        <MenuItem onSelect={() => open(p)}>{t('money.product.edit')}</MenuItem>
                        <MenuItem onSelect={() => trash(p)}>
                          <Icon icon={Trash2} size="sm" />
                          {t('money.product.delete')}
                        </MenuItem>
                      </MenuContent>
                    </Menu>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </ListBody>
      <Pager page={pages.page} nextCursor={list.data?.cursor} onNext={pages.next} onPrevious={pages.previous} testId="products-pager" />
    </ListCard>
  );
}

function StockLeft({ product }: { product: Listed }) {
  const { t, format } = useApp();
  const counted = product.variants.flatMap((v) => (v.stock === null ? [] : [v.stock]));
  if (counted.length === 0) return <span className="text-text-muted">{t('money.productPage.notTracked')}</span>;
  return <Mono>{format.number(counted.reduce((sum, stock) => sum + stock, 0))}</Mono>;
}

type Imported = ToolOutput<'payments.products.import'>;

const CSV_TARGETS: Record<string, { aliases?: readonly string[]; many?: true }> = {
  name: { aliases: ['Title'] },
  description: { aliases: ['Body (HTML)'] },
  sku: { aliases: ['Variant SKU'] },
  price: { aliases: ['Variant Price'] },
  currency: {},
  interval: {},
  every: {},
  option: { aliases: ['Option1 Value', 'Option2 Value', 'Option3 Value'], many: true },
  optionName: { aliases: ['Option1 Name', 'Option2 Name', 'Option3 Name'], many: true },
  stock: { aliases: ['Variant Inventory Qty', 'Inventory quantity'] },
  stockCounted: { aliases: ['Variant Inventory Tracker', 'Inventory tracker'] },
  imageUrl: { aliases: ['Image Src', 'Product image URL'] },
  collection: { aliases: ['Type'] },
  taxCode: { aliases: ['Variant Tax Code'] },
  seoTitle: { aliases: ['SEO Title'] },
  seoDescription: { aliases: ['SEO Description'] },
  handle: { aliases: ['URL handle'] },
  allowBackorders: { aliases: ['Variant Inventory Policy', 'Continue selling when out of stock'] },
  ships: { aliases: ['Variant Requires Shipping', 'Requires shipping'] },
  weightGrams: { aliases: ['Variant Grams', 'Weight value (grams)'] },
  giftCard: { aliases: ['Gift Card'] },
  forSale: { aliases: ['Status', 'Published', 'Published on online store'], many: true },
};

export function ImportProducts() {
  return <><ImportProductsCsvButton /><ImportProductsButton /></>;
}

function ImportProductsCsvButton() {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  const standard: ImportTarget[] = Object.entries(CSV_TARGETS).map(([key, how]) => ({ key, label: t(`money.productCsv.field.${key}` as MessageKey), ...how }));
  return (
    <>
      <Button onClick={() => setOpen(true)} data-testid="products-import-csv">
        <Icon icon={Download} size="sm" />
        {t('money.productCsv.button')}
      </Button>
      <ImportDialog
        config={{
          kind: 'product',
          customFields: false,
          tools: { start: 'payments.products.import.start', get: 'payments.products.import.get' },
          standard,
          options: 'update-existing',
          refresh: ['payments.products.list', 'payments.products.get'],
          title: t('money.productCsv.title'),
        }}
        open={open}
        onClose={() => setOpen(false)}
      />
    </>
  );
}

function ImportProductsButton() {
  const { t } = useApp();
  const accountName = useAccountName();
  const accounts = useToolQuery('payments.accounts.list', {});
  const ready = (accounts.data?.accounts ?? []).filter((a) => a.status === 'ready');
  const [open, setOpen] = useState(false);
  if (ready.length === 0) return null;
  const first = ready.find((a) => a.isDefault) ?? ready[0];
  const provider = ready.every((a) => a.provider === first?.provider) && first ? (accountName(first.id) ?? first.provider) : null;
  return (
    <>
      <Button onClick={() => setOpen(true)} data-testid="products-import">
        <Icon icon={Download} size="sm" />
        {provider ? t('money.productImport.button', { provider }) : t('money.productImport.buttonAny')}
      </Button>
      {open ? <ImportProductsDialog accounts={ready} onClose={() => setOpen(false)} /> : null}
    </>
  );
}

function ImportProductsDialog({ accounts, onClose }: { accounts: ToolOutput<'payments.accounts.list'>['accounts']; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const accountName = useAccountName();
  const [accountId, setAccountId] = useState(() => (accounts.find((a) => a.isDefault) ?? accounts[0])?.id ?? '');
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<{ products: Imported['products']; skipped: Imported['skipped'] } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const run = async () => {
    setBusy(true);
    setError(null);
    const products: Imported['products'] = [];
    const skipped: Imported['skipped'] = [];
    try {
      let cursor: string | null = null;
      for (let page = 0; page < 50; page += 1) {
        const { data }: { data: Imported } = await api.change('payments.products.import', { paymentAccountId: accountId, limit: 50, ...(cursor ? { cursor } : {}) });
        for (const p of data.products) products.push(p);
        for (const p of data.skipped) skipped.push(p);
        cursor = data.cursor;
        if (cursor === null) break;
      }
      api.cache.invalidate(...PAYMENT_READS);
      setDone({ products, skipped });
    } catch (caught) {
      setError(errorOf(caught).message);
      if (products.length > 0) setDone({ products, skipped });
    }
    setBusy(false);
  };
  const count = (result: Imported['products'][number]['result']) => done?.products.filter((p) => p.result === result).length ?? 0;
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.productImport.title')} closeLabel={t('shell.close')} className="sm:max-w-xl" data-testid="products-import-dialog">
        <div className="flex flex-col gap-4">
          {accounts.length > 1 && !done ? (
            <FieldRow label={t('money.productImport.account')} htmlFor="import-account">
              <Select value={accountId} onValueChange={setAccountId}>
                <SelectTrigger id="import-account">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {accounts.map((a) => (
                    <SelectItem key={a.id} value={a.id}>
                      {a.name === null ? t('money.productImport.accountOption', { provider: accountName(a.id) ?? a.provider, id: a.providerAccountId }) : paymentAccountNames(accounts, (p) => accountName(a.id) ?? p)(a)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </FieldRow>
          ) : null}
          {error ? <Notice tone="danger" title={t('money.productImport.refused')} description={error} /> : null}
          {done ? (
            <div className="flex flex-col gap-3" data-testid="products-import-result">
              <p className="text-body text-text">
                {done.products.length === 0 && done.skipped.length === 0
                  ? t('money.productImport.nothing')
                  : t('money.productImport.summary', { created: format.number(count('created')), added: format.number(count('prices-added')), unchanged: format.number(count('unchanged')) })}
              </p>
              {done.products.filter((p) => p.result !== 'unchanged').length > 0 ? (
                <ul className="flex max-h-60 flex-col divide-y divide-border overflow-y-auto rounded-md border border-border">
                  {done.products
                    .filter((p) => p.result !== 'unchanged')
                    .map((p) => (
                      <li key={p.id} className="flex items-center justify-between gap-3 px-3 py-2 text-body">
                        <span className="truncate text-text">{p.name}</span>
                        <span className="shrink-0 text-small text-text-muted">{p.result === 'created' ? t('money.productImport.made') : t('money.productImport.pricesAdded', { count: format.number(p.pricesAdded) })}</span>
                      </li>
                    ))}
                </ul>
              ) : null}
              {done.skipped.length > 0 ? (
                <div className="flex flex-col gap-1" data-testid="products-import-skipped">
                  <h3 className="text-body-medium text-text">{t('money.productImport.skipped', { count: format.number(done.skipped.length) })}</h3>
                  <ul className="flex flex-col gap-1">
                    {done.skipped.map((p) => (
                      <li key={p.providerProductId} className="text-small text-text-secondary">
                        {t('money.productImport.skippedRow', { name: p.name, reason: p.reason })}
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}
            </div>
          ) : null}
          <div className="flex justify-end gap-2">
            {done ? (
              <Button variant="primary" onClick={onClose} data-testid="products-import-done">
                {t('money.gift.done')}
              </Button>
            ) : (
              <>
                <Button variant="ghost" onClick={onClose}>
                  {t('records.cancel')}
                </Button>
                <Button variant="primary" disabled={busy || !accountId} onClick={() => void run()} data-testid="products-import-run">
                  <Icon icon={Download} size="sm" />
                  {busy ? t('money.productImport.running') : t('money.productImport.run')}
                </Button>
              </>
            )}
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function StockAdjust({ variantId, stock, label }: { variantId: string; stock: number | null; label: string }) {
  const { t, format } = useApp();
  const act = useAct();
  const [open, setOpen] = useState(false);
  const [change, setChange] = useState('');
  const n = /^-?\d+$/.test(change.trim()) ? Number(change.trim()) : null;
  const apply = async () => {
    if (n === null || n === 0) return;
    const done = await act({
      tool: 'payments.inventory.adjust',
      input: { variantId, change: n },
      done: (v) => t('money.inventory.adjusted', { variant: label, stock: format.number(v.stock ?? 0) }),
      refresh: [...PAYMENT_READS, 'payments.products.get'],
    });
    if (done) {
      setChange('');
      setOpen(false);
    }
  };
  return (
    <span className="flex items-center gap-2">
      <Mono className={stock === null ? 'text-text-muted' : stock === 0 ? 'text-danger' : 'text-text'} data-testid="variant-stock">
        {stock === null ? t('money.productPage.notTracked') : format.number(stock)}
      </Mono>
      <Popover open={open} onOpenChange={setOpen}>
        <PopoverTrigger asChild>
          <Button size="sm" variant="ghost" aria-label={t('money.inventory.adjustFor', { variant: label })} data-testid="variant-adjust">
            {t('money.inventory.adjust')}
          </Button>
        </PopoverTrigger>
        <PopoverContent className="flex w-64 flex-col gap-2">
          <label htmlFor={`adjust-${variantId}`} className="text-body-medium text-text">
            {t('money.inventory.change')}
          </label>
          <Input
            id={`adjust-${variantId}`}
            inputMode="numeric"
            autoFocus
            placeholder={t('money.inventory.changeExample')}
            value={change}
            onChange={(e) => setChange(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') void apply();
            }}
            data-testid="variant-adjust-change"
          />
          <Button size="sm" variant="primary" disabled={n === null || n === 0} onClick={() => void apply()} data-testid="variant-adjust-apply">
            {t('money.inventory.apply')}
          </Button>
        </PopoverContent>
      </Popover>
    </span>
  );
}

export function InventoryList() {
  const { t } = useApp();
  const act = useAct();
  const navigate = useNavigate();
  const { subAccountId } = useParams({ strict: false });
  const [query, setQuery] = useState('');
  const pages = useCursorPages(query);
  const list = useToolQuery('payments.products.list', { limit: PAGE_SIZE, ...(query ? { query } : {}), ...(pages.cursor ? { cursor: pages.cursor } : {}) });
  const backorders = (p: Product & { allowBackorders: boolean }, on: boolean) =>
    void act({ tool: 'payments.products.update', input: { id: p.id, allowBackorders: on }, done: () => t(on ? 'money.inventory.backordersOn' : 'money.inventory.backordersOff', { name: p.name }), refresh: [...PAYMENT_READS, 'payments.products.get'] });
  const open = (id: string) => {
    if (subAccountId) void navigate({ to: '/s/$subAccountId/payments/products/$productId', params: { subAccountId, productId: id } });
  };
  return (
    <ListCard label={t('money.payments.filters')} toolbar={<SearchBox label={t('money.product.search')} onSearch={setQuery} testId="inventory-search" />}>
      <ListBody
        query={list}
        empty={(d) => d.products.every((p) => p.variants.length === 0)}
        icon={Boxes}
        emptyTitle={query ? t('money.payments.noMatch') : t('money.inventory.empty')}
        testId="inventory"
      >
        {(d) => (
          <Table phone={[1, 2, 4]} data-testid="inventory-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('money.product.name')}</TableHead>
                <TableHead>{t('money.productPage.variant')}</TableHead>
                <TableHead>{t('money.productPage.sku')}</TableHead>
                <TableHead>{t('money.inventory.available')}</TableHead>
                <TableHead>{t('money.inventory.backorders')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.products.flatMap((p) =>
                p.variants.map((v, i) => {
                  const label = Object.values(v.options).join(' / ');
                  return (
                    <TableRow key={v.id} data-testid={`inventory-row-${v.sku}`}>
                      <TableCell>
                        <button type="button" className="text-start text-body-medium text-text hover:underline" onClick={() => open(p.id)}>
                          {p.name}
                        </button>
                      </TableCell>
                      <TableCell>{label}</TableCell>
                      <TableCell>
                        <Mono>{v.sku}</Mono>
                      </TableCell>
                      <TableCell>
                        <StockAdjust variantId={v.id} stock={v.stock} label={`${p.name} ${label}`} />
                      </TableCell>
                      <TableCell>
                        {i === 0 ? <Switch checked={p.allowBackorders} onCheckedChange={(on) => backorders(p, on)} aria-label={t('money.inventory.backordersFor', { name: p.name })} data-testid={`inventory-backorders-${p.name}`} /> : null}
                      </TableCell>
                    </TableRow>
                  );
                }),
              )}
            </TableBody>
          </Table>
        )}
      </ListBody>
      <Pager page={pages.page} nextCursor={list.data?.cursor} onNext={pages.next} onPrevious={pages.previous} testId="inventory-pager" />
    </ListCard>
  );
}
