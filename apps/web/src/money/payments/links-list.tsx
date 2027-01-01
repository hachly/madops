// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent, FieldRow, Icon, Input, Label, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Copy, Link2, Plus, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useToast } from '../../shell/toasts.tsx';
import { useAct, useMoney } from '../common.tsx';
import { useAllProducts } from './commerce-data.ts';
import { usePriceLabel, usePrices } from './lines-editor.tsx';
import { DateRange, ListBody, ListCard, SearchBox, Segments, sumByCurrency, useListState } from './list-parts.tsx';
import { Pager } from '../../shared/pages.tsx';
import { wholeOf } from './promotions.tsx';
import { PAYMENT_READS, type PaymentLink } from './types.ts';
import { CreateFooter } from '../../shared/create-dialog.tsx';
import { IfMay } from '../../shared/may.tsx';

export function useCopyLink(): (text: string, copied?: string) => void {
  const { t } = useApp();
  const toast = useToast();
  return (text, copied) =>
    void navigator.clipboard.writeText(text).then(
      () => toast({ message: copied ?? t('money.checkout.copied') }),
      () => toast({ message: text }),
    );
}

const LINK_VIEWS = ['all', 'on', 'off'] as const;
type LinkView = (typeof LINK_VIEWS)[number];

export function PaymentLinksList({ creating, onNew, onClosed }: { creating: boolean; onNew: () => void; onClosed: () => void }) {
  const { t, format } = useApp();
  const act = useAct();
  const copy = useCopyLink();
  const money = useMoney();
  const priceLabel = usePriceLabel();
  const { prices } = useAllProducts();
  const [view, setView] = useState<LinkView>('all');
  const [editing, setEditing] = useState<PaymentLink | null>(null);
  const state = useListState(view);
  const list = useToolQuery('payments.links.list', { ...state.input, ...(view !== 'all' ? { active: view === 'on' } : {}) });
  const turn = (l: PaymentLink, active: boolean) =>
    void act({ tool: 'payments.links.update', input: { id: l.id, active }, done: () => t(active ? 'money.link.turnedOn' : 'money.link.turnedOff'), refresh: PAYMENT_READS });
  const itemName = (priceId: string) => prices.get(priceId)?.product.name ?? t('money.link.unknownItem');
  const priceOf = (l: PaymentLink): string => {
    const priced = l.items.map((item) => ({ item, price: prices.get(item.priceId)?.price ?? null }));
    if (priced.every(({ item, price }) => price !== null && price.recurring === null && item.adjustable === null))
      return sumByCurrency(priced.flatMap(({ item, price }) => (price ? [{ amountMicros: Number(BigInt(Math.round(price.amount.amountMicros)) * BigInt(item.quantity)), currency: price.amount.currency }] : []))).map(money).join(' · ');
    const only = priced.length === 1 ? priced[0]?.price : null;
    return only ? priceLabel(only) : '—';
  };
  const segments = LINK_VIEWS.map((v) => ({ id: v, label: v === 'all' ? t('money.payments.all') : t(`money.link.view.${v}` as MessageKey) }));
  return (
    <>
      <ListCard
        label={t('money.payments.filters')}
        toolbar={
          <>
            <Segments label={t('money.payments.status')} segments={segments} value={view} onChange={setView} testId="payment-links-view" />
            <DateRange value={state.range} onChange={state.setRange} testId="payment-links-dates" />
            <SearchBox label={t('money.link.search')} onSearch={state.setQuery} testId="payment-links-search" />
          </>
        }
      >
        <ListBody
          query={list}
          empty={(d) => d.links.length === 0}
          icon={Link2}
          emptyTitle={view !== 'all' || state.narrowed ? t('money.payments.noMatch') : t('money.link.empty')}
          emptyAction={view !== 'all' || state.narrowed ? undefined : <IfMay tool="payments.invoices.create"><Button variant="primary" onClick={onNew}>{t('money.link.new')}</Button></IfMay>}
          testId="payment-links"
        >
          {(d) => (
            <Table data-testid="payment-links-table">
              <TableHeader>
                <TableRow>
                  <TableHead {...state.sortOf('name')}>{t('money.link.name')}</TableHead>
                  <TableHead>{t('money.link.address')}</TableHead>
                  <TableHead className="text-end">{t('money.link.price')}</TableHead>
                  <TableHead {...state.sortOf('createdAt')}>{t('money.link.created')}</TableHead>
                  <TableHead className="w-28" {...state.sortOf('active')}>
                    {t('money.payments.status')}
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {d.links.map((l) => (
                  <TableRow
                    key={l.id}
                    tabIndex={0}
                    className="cursor-pointer"
                    onClick={() => setEditing(l)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter' && e.target === e.currentTarget) {
                        e.preventDefault();
                        setEditing(l);
                      }
                    }}
                    data-testid="payment-link-row"
                  >
                    <TableCell>
                      <span className="flex flex-col">
                        <span className="text-body-medium text-text" data-testid="payment-link-name">
                          {l.name ?? (l.items[0] ? itemName(l.items[0].priceId) : t('money.link.unknownItem'))}
                        </span>
                        {l.items.map((item) => (
                          <span key={item.priceId} className="text-small text-text-muted">
                            {item.adjustable
                              ? t('money.link.itemRange', { name: itemName(item.priceId), min: format.number(item.adjustable.min), max: format.number(item.adjustable.max) })
                              : t('money.link.itemQuantity', { name: itemName(item.priceId), quantity: format.number(item.quantity) })}
                          </span>
                        ))}
                      </span>
                    </TableCell>
                    <TableCell onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                      <span className="flex min-w-0 items-center gap-1">
                        <a href={l.url} target="_blank" rel="noreferrer" className="max-w-80 truncate text-text-accent hover:underline">
                          {l.url}
                        </a>
                        <Button size="icon-sm" variant="ghost" aria-label={t('money.link.copy')} onClick={() => copy(l.url)} data-testid="payment-link-copy">
                          <Icon icon={Copy} size="sm" />
                        </Button>
                      </span>
                    </TableCell>
                    <TableCell className="text-end">
                      <Mono>{priceOf(l)}</Mono>
                    </TableCell>
                    <TableCell>{format.date(new Date(l.createdAt))}</TableCell>
                    <TableCell onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                      <Switch checked={l.active} onCheckedChange={(v) => turn(l, v)} aria-label={t('money.link.activeLabel')} data-testid="payment-link-active" />
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </ListBody>
        <Pager page={state.pages.page} nextCursor={list.data?.cursor} onNext={state.pages.next} onPrevious={state.pages.previous} testId="payment-links-pager" />
      </ListCard>
      <LinkDialog open={creating || editing !== null} link={creating ? null : editing} onClose={() => (creating ? onClosed() : setEditing(null))} />
    </>
  );
}

interface ItemDraft {
  key: string;
  priceId: string | null;
  quantity: string;
  adjustable: boolean;
  min: string;
  max: string;
}

const newItem = (): ItemDraft => ({ key: crypto.randomUUID(), priceId: null, quantity: '1', adjustable: false, min: '1', max: '10' });

const itemsOf = (link: PaymentLink | null): ItemDraft[] =>
  link && link.items.length > 0
    ? link.items.map((i) => ({ key: crypto.randomUUID(), priceId: i.priceId, quantity: String(i.quantity), adjustable: i.adjustable !== null, min: String(i.adjustable?.min ?? 1), max: String(i.adjustable?.max ?? 10) }))
    : [newItem()];

function LinkDialog({ open, link, onClose }: { open: boolean; link: PaymentLink | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const copy = useCopyLink();
  const priceLabel = usePriceLabel();
  const { products } = usePrices(open ? undefined : []);
  const [seen, setSeen] = useState<string | null>(null);
  const [items, setItems] = useState<ItemDraft[]>(() => [newItem()]);
  const [name, setName] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const stamp = open ? (link?.id ?? 'new') : null;
  if (stamp !== seen) {
    setSeen(stamp);
    setItems(itemsOf(link));
    setName(link?.name ?? '');
    setError(null);
  }
  const close = () => onClose();
  const set = (key: string, change: Partial<ItemDraft>) => setItems(items.map((i) => (i.key === key ? { ...i, ...change } : i)));
  const picked = items.flatMap((i) => (i.priceId === null ? [] : [{ ...i, priceId: i.priceId }]));
  const save = async () => {
    setBusy(true);
    const itemsInput = picked.map((i) => ({
      priceId: i.priceId,
      quantity: wholeOf(i.quantity) ?? 1,
      ...(i.adjustable ? { adjustable: { min: wholeOf(i.min) ?? 1, max: wholeOf(i.max) ?? 1 } } : {}),
    }));
    const onError = (caught: ToolCallError) => {
      setError(caught);
      return true;
    };
    if (link) {
      const saved = await act({ tool: 'payments.links.update', input: { id: link.id, name: name.trim() || null, items: itemsInput }, done: () => t('money.link.saved'), refresh: PAYMENT_READS, onError });
      setBusy(false);
      if (saved) close();
      return;
    }
    const made = await act({ tool: 'payments.links.create', input: { ...(name.trim() ? { name: name.trim() } : {}), items: itemsInput }, done: () => t('money.link.made'), refresh: PAYMENT_READS, onError });
    setBusy(false);
    if (made) {
      copy(made.url);
      close();
    }
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : close())}>
      <DialogContent title={link ? t('money.link.editTitle') : t('money.link.new')} {...(link ? { description: link.url } : {})} closeLabel={t('shell.close')} className="sm:max-w-2xl" data-testid="payment-link-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error ? <Notice tone="danger" title={t('money.link.refused')} description={error.message} /> : null}
          {products.length === 0 ? <Notice tone="warning" title={t('money.link.noProducts')} /> : null}
          <FieldRow label={t('money.link.name')} htmlFor="link-name">
            <Input id="link-name" value={name} onChange={(e) => setName(e.target.value)} data-testid="payment-link-name-input" />
          </FieldRow>
          {items.map((item, i) => (
            <fieldset key={item.key} className="flex flex-col gap-2 rounded-md border border-border p-3" data-testid={`payment-link-item-${i}`}>
              <legend className={items.length === 1 ? 'sr-only' : 'px-1 text-small text-text-muted'}>{t('money.link.itemN', { n: i + 1 })}</legend>
              <div className="flex items-center gap-2">
                <Select value={item.priceId ?? ''} onValueChange={(v) => set(item.key, { priceId: v })}>
                  <SelectTrigger className="min-w-0 flex-1" aria-label={t('money.link.priceN', { n: i + 1 })} data-testid={`payment-link-price-${i}`}>
                    <SelectValue placeholder={t('money.link.pickPrice')} />
                  </SelectTrigger>
                  <SelectContent>
                    {products.flatMap((p) =>
                      p.prices
                        .filter((x) => x.active)
                        .map((x) => (
                          <SelectItem key={x.id} value={x.id}>
                            {t('money.link.priceOption', { name: p.name, price: priceLabel(x) })}
                          </SelectItem>
                        )),
                    )}
                  </SelectContent>
                </Select>
                <Button size="icon-sm" variant="ghost" aria-label={t('money.link.removeN', { n: i + 1 })} disabled={items.length === 1} onClick={() => setItems(items.filter((x) => x.key !== item.key))}>
                  <Icon icon={Trash2} size="sm" />
                </Button>
              </div>
              <FieldRow label={t('money.lines.quantity')} htmlFor={`link-quantity-${i}`}>
                <Input id={`link-quantity-${i}`} inputMode="numeric" className="w-24" value={item.quantity} onChange={(e) => set(item.key, { quantity: e.target.value })} />
              </FieldRow>
              <div className="flex items-center gap-2">
                <Checkbox id={`link-adjustable-${i}`} checked={item.adjustable} onCheckedChange={(v) => set(item.key, { adjustable: v === true })} />
                <Label htmlFor={`link-adjustable-${i}`}>{t('money.link.adjustable')}</Label>
              </div>
              {item.adjustable ? (
                <div className="grid grid-cols-2 gap-3">
                  <FieldRow label={t('money.link.min')} htmlFor={`link-min-${i}`}>
                    <Input id={`link-min-${i}`} inputMode="numeric" value={item.min} onChange={(e) => set(item.key, { min: e.target.value })} />
                  </FieldRow>
                  <FieldRow label={t('money.link.max')} htmlFor={`link-max-${i}`}>
                    <Input id={`link-max-${i}`} inputMode="numeric" value={item.max} onChange={(e) => set(item.key, { max: e.target.value })} />
                  </FieldRow>
                </div>
              ) : null}
            </fieldset>
          ))}
          <Button size="sm" variant="ghost" className="self-start" onClick={() => setItems([...items, newItem()])}>
            <Icon icon={Plus} size="sm" />
            {t('money.link.addItem')}
          </Button>
          <CreateFooter onCancel={close} action={link ? t('money.link.save') : t('money.link.create')} disabled={busy || picked.length === 0} testId="payment-link-submit" />
        </form>
      </DialogContent>
    </Dialog>
  );
}
