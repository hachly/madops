// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Label, Notice } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { useEffect, useRef, useState } from 'react';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { addMicros } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { tokenizeCard, useFieldsHeight } from '../../shared/card-fields.ts';
import { CountryPicker } from '../../shared/country-picker.tsx';
import { visitorForLink, type VisitorClient } from '../../api/visitor.ts';
import { errorOf, useMoney, type Money } from '../common.tsx';
import { BankCheckFrame, bankCheckOver } from './bank-check.tsx';
import { type CheckoutTheme, payWords } from './checkout-theme.ts';
import { feeFor } from './processing-fee.ts';
import { VisitorPage, pageBusiness } from './visitor-page.tsx';

interface CheckoutLine {
  id: string;
  description: string;
  quantity: number;
  total: Money;
}

interface Checkout {
  id: string;
  status: 'open' | 'awaiting-payment' | 'paid' | 'failed' | 'abandoned' | 'recovered' | 'closed';
  lines: CheckoutLine[];
  subtotal: Money;
  discount: Money;
  shipping: Money | null;
  tax: Money;
  total: Money;
  shippingOptions: { id: string; label: string; kind: 'flat' | 'weight' | 'total' | 'pickup'; amount: Money | null; freeAbove: Money | null }[];
}

interface CheckoutPage {
  theme: CheckoutTheme;
  business: string;
  businessLogoUrl: string | null;
  checkout: Checkout;
  fieldsUrl: string | null;
  provider: string | null;
  returnUrl: string | null;
  agreement: string | null;
  askPayer: boolean;
  ships: boolean;
  check: { url: string } | null;
  upsells: { priceId: string; name: string; amount: Money; interval: 'day' | 'week' | 'month' | 'year' | null }[];
  manualMethods: { method: ManualMethod; instructions: string }[];
  awaiting: { method: ManualMethod; instructions: string } | null;
  processingFee: ToolOutput<'payments.checkout-pages.get'>['processingFee'];
}

type ManualMethod = 'cash' | 'check' | 'bank-transfer';

async function checkoutClient(id: string): Promise<{ client: VisitorClient; page: CheckoutPage } | null> {
  const found = await visitorForLink((client) => client.call('payments.checkout-pages.get', { checkoutId: id }));
  return found.error ? null : { client: found.client, page: found.data };
}


const paidStatus = (status: Checkout['status']) => status === 'paid' || status === 'recovered';

interface Address {
  line: string;
  city: string;
  region: string;
  postalCode: string;
  country: string;
}
const NO_ADDRESS: Address = { line: '', city: '', region: '', postalCode: '', country: '' };

function addressOf(a: Address) {
  if (!a.line.trim() || !a.city.trim() || !a.country) return null;
  return { lines: [a.line.trim()], city: a.city.trim(), region: a.region.trim() || null, postalCode: a.postalCode.trim() || null, country: a.country };
}

export function CheckoutPayScreen() {
  const { t } = useApp();
  const money = useMoney();
  const { checkoutId } = useParams({ strict: false });
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [page, setPage] = useState<CheckoutPage | null>(null);
  const [missing, setMissing] = useState(false);
  const [busy, setBusy] = useState(false);
  const [payer, setPayer] = useState({ firstName: '', lastName: '', email: '', phone: '' });
  const [error, setError] = useState<string | null>(null);
  const [newTotal, setNewTotal] = useState<Money | null>(null);
  const [processing, setProcessing] = useState(false);
  const frame = useRef<HTMLIFrameElement>(null);
  useFieldsHeight(frame);
  const [check, setCheck] = useState<string | null>(null);
  const checkFrame = useRef<HTMLIFrameElement>(null);
  const [added, setAdded] = useState<string | null>(null);
  const [way, setWay] = useState<'card' | ManualMethod>('card');
  const [address, setAddress] = useState<Address>(NO_ADDRESS);
  const [ship, setShip] = useState<string | null>(null);
  const pricedAt = useRef('null');
  const asked = useRef(0);
  const [pricing, setPricing] = useState(false);

  useEffect(() => {
    if (!checkoutId) return;
    let live = true;
    void checkoutClient(checkoutId).then((found) => {
      if (!live) return;
      if (found === null) setMissing(true);
      else {
        setClient(found.client);
        setPage(found.page);
        const first = found.page.manualMethods[0];
        if (!found.page.fieldsUrl && first) setWay(first.method);
      }
    });
    return () => {
      live = false;
    };
  }, [checkoutId]);

  const readPage = async (on: VisitorClient, s: string | null = ship, a: Address = address): Promise<CheckoutPage> => {
    const to = addressOf(a);
    const choice = page?.ships ? (s === 'pickup' ? { pickup: true } : { ...(to ? { address: to } : {}), ...(s ? { shippingRateId: s } : {}) }) : {};
    const again = await on.call('payments.checkout-pages.get', { checkoutId: checkoutId ?? '', ...choice });
    return { ...again, fieldsUrl: again.fieldsUrl === null ? null : (page?.fieldsUrl ?? again.fieldsUrl) };
  };

  const choose = async (s: string | null, a: Address = address) => {
    if (!client) return;
    const n = ++asked.current;
    setShip(s);
    setAddress(a);
    setError(null);
    setNewTotal(null);
    if (s !== 'pickup' && addressOf(a) === null) return setPricing(false);
    setPricing(true);
    try {
      const again = await readPage(client, s, a);
      if (n !== asked.current) return;
      setPage({ ...again, check: null });
      pricedAt.current = JSON.stringify(addressOf(a));
    } catch (caught) {
      if (n !== asked.current) return;
      setShip(null);
      setError(caught instanceof Error ? caught.message : errorOf(caught).message);
    }
    setPricing(false);
  };

  const confirm = async (on: VisitorClient, shown: CheckoutPage, urls: string[]): Promise<void> => {
    if (!checkoutId) return;
    setBusy(true);
    setError(null);
    let refused: string | null = null;
    for (const url of urls) {
      setCheck(url);
      const over = await bankCheckOver(checkFrame);
      if (!over.ok) {
        refused = over.message ?? t('money.check.failed');
        break;
      }
    }
    setCheck(null);
    try {
      const now = await on.call('payments.checkout-pages.checked', { checkoutId });
      if (now.check && refused === null) return await confirm(on, shown, [now.check.url]);
      if (paidStatus(now.checkout.status)) {
        setProcessing(now.payment?.status === 'processing');
        await paid(on, { ...shown, checkout: now.checkout, fieldsUrl: null, check: null }, now.payment?.status !== 'processing');
      } else {
        const again = await readPage(on).catch(() => null);
        if (again) setPage({ ...again, check: null });
        setError(refused ?? t('money.check.failed'));
      }
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : errorOf(caught).message);
    }
    setBusy(false);
  };

  const paid = async (on: VisitorClient, shown: CheckoutPage, goOn: boolean): Promise<void> => {
    const again = checkoutId ? await on.call('payments.checkout-pages.get', { checkoutId }).catch(() => null) : null;
    const now = again ? { ...again, check: null } : shown;
    setPage(now);
    if (now.upsells.length === 0 && goOn && now.returnUrl) window.location.assign(now.returnUrl);
  };

  const addUpsell = async (priceId: string) => {
    if (!client || !checkoutId || !page) return;
    setBusy(true);
    setError(null);
    setAdded(null);
    try {
      const bought = await client.call('payments.upsells.accept', { checkoutId, priceId });
      let payment = bought.payment;
      let checkUrl = payment?.check?.url ?? null;
      let refused: string | null = null;
      while (payment && checkUrl) {
        setCheck(checkUrl);
        const over = await bankCheckOver(checkFrame);
        setCheck(null);
        if (!over.ok) refused = over.message ?? t('money.check.failed');
        const now = await client.call('payments.checkout-pages.checked', { checkoutId, paymentId: payment.id });
        payment = now.payment;
        checkUrl = refused === null ? (now.check?.url ?? null) : null;
      }
      if (payment?.status === 'failed' || refused !== null) setError(refused ?? t('money.check.failed'));
      else setAdded(page.upsells.find((u) => u.priceId === priceId)?.name ?? null);
      const again = await client.call('payments.checkout-pages.get', { checkoutId }).catch(() => null);
      if (again) setPage({ ...again, check: null });
    } catch (caught) {
      setCheck(null);
      setError(caught instanceof Error ? caught.message : errorOf(caught).message);
    }
    setBusy(false);
  };

  const cardTotal = page ? (newTotal ?? page.checkout.total) : null;
  const fee = cardTotal && way === 'card' ? feeFor(page?.processingFee, cardTotal.amountMicros, cardTotal.currency, 'card') : null;
  const cardCharge = cardTotal && fee ? { amountMicros: addMicros(cardTotal.amountMicros, fee.amountMicros), currency: cardTotal.currency } : cardTotal;

  const pay = async () => {
    if (!client || !checkoutId || !page) return;
    setBusy(true);
    setError(null);
    try {
      const said: Record<string, string> = {};
      for (const [field, value] of Object.entries(payer)) if (value.trim() !== '') said[field] = value.trim();
      const to = page.ships && ship !== 'pickup' ? addressOf(address) : null;
      const shipping = !page.ships ? {} : ship === 'pickup' ? { pickup: true } : ship ? { shippingRateId: ship } : {};
      const customer = { ...(page.askPayer ? said : {}), ...(to ? { address: to } : {}) };
      const shown = newTotal ?? (page.ships ? page.checkout.total : null);
      const common = { id: checkoutId, ...(page.askPayer || to ? { customer } : {}), ...shipping, ...(shown ? { confirmTotal: shown } : {}) };
      if (way !== 'card') {
        await client.call('payments.checkouts.complete', { ...common, method: way });
        const again = await client.call('payments.checkout-pages.get', { checkoutId });
        setPage({ ...again, check: null });
        setBusy(false);
        return;
      }
      const card = await tokenizeCard(frame.current, t('money.card.fieldsSilent'));
      const done = await client.call('payments.checkouts.complete', { ...common, card, ...(fee ? { confirmFee: fee } : {}) });
      if (done.checks.length > 0) {
        await confirm(client, page, done.checks.map((c) => c.url));
        return;
      }
      setProcessing(done.payment?.status === 'processing');
      await paid(client, { ...page, checkout: done.checkout, fieldsUrl: null }, true);
    } catch (caught) {
      const refusal: ToolCallError | null = caught instanceof ToolCallError ? caught : null;
      if (refusal && (refusal.fieldMessage('confirmTotal') || refusal.fieldMessage('confirmFee'))) {
        const again = await readPage(client).catch(() => null);
        if (again) {
          setPage(again);
          if (refusal.fieldMessage('confirmTotal')) setNewTotal(again.checkout.total);
        }
      }
      setError(refusal ? refusal.message : caught instanceof Error ? caught.message : errorOf(caught).message);
    }
    setBusy(false);
  };

  const c = page?.checkout;
  return (
    <VisitorPage title={t('money.checkout.title')} testId="checkout-pay" theme={page?.theme} business={pageBusiness(page)}>
      {missing ? (
        <Notice tone="danger" title={t('money.checkout.notFound')} description={t('money.checkout.notFoundDescription')} />
      ) : page === null || c === undefined ? (
        <p className="text-body text-text-muted">{t('money.checkout.loading')}</p>
      ) : (
        <div className="flex flex-col gap-3">
          <ul className="flex flex-col gap-1">
            {c.lines.map((line) => (
              <li key={line.id} className="flex items-center justify-between text-body">
                <span>{line.quantity === 1 ? line.description : `${line.quantity} × ${line.description}`}</span>
                <span>{money(line.total)}</span>
              </li>
            ))}
          </ul>
          <dl className="flex flex-col gap-1 border-t border-border pt-2 text-body">
            {c.discount.amountMicros > 0 || c.shipping !== null || c.tax.amountMicros > 0 ? (
              <div className="flex justify-between text-text-muted">
                <dt>{t('money.checkout.subtotal')}</dt>
                <dd>{money(c.subtotal)}</dd>
              </div>
            ) : null}
            {c.discount.amountMicros > 0 ? (
              <div className="flex justify-between text-text-muted">
                <dt>{t('money.checkout.discount')}</dt>
                <dd>-{money(c.discount)}</dd>
              </div>
            ) : null}
            {c.shipping !== null ? (
              <div className="flex justify-between text-text-muted">
                <dt>{t('money.checkout.shipping')}</dt>
                <dd>{money(c.shipping)}</dd>
              </div>
            ) : null}
            {c.tax.amountMicros > 0 ? (
              <div className="flex justify-between text-text-muted">
                <dt>{t('money.checkout.tax')}</dt>
                <dd>{money(c.tax)}</dd>
              </div>
            ) : null}
            <div className="flex justify-between font-medium">
              <dt>{t('money.checkout.total')}</dt>
              <dd>{money(c.total)}</dd>
            </div>
          </dl>
          {check ? (
            <div className="flex flex-col gap-3">
              <Notice tone="info" title={t('money.check.title')} />
              <BankCheckFrame url={check} title={t('money.check.title')} frame={checkFrame} />
            </div>
          ) : page.check && client ? (
            <div className="flex flex-col gap-3">
              {error ? <Notice tone="danger" title={t('money.checkout.refused')} description={error} /> : null}
              <Button variant="primary" disabled={busy} onClick={() => page.check && void confirm(client, page, [page.check.url])}>
                {t('money.check.title')}
              </Button>
            </div>
          ) : page.awaiting ? (
            <div className="flex flex-col gap-2" data-testid="checkout-awaiting">
              <Notice tone="info" title={t('money.checkout.awaiting', { method: t(`money.method.${page.awaiting.method}` as MessageKey) })} description={t('money.checkout.awaitingDescription')} />
              {page.awaiting.instructions ? <p className="text-body whitespace-pre-line text-text">{page.awaiting.instructions}</p> : null}
            </div>
          ) : c.status === 'closed' ? (
            <Notice tone="warning" title={t('money.checkout.closedTitle')} description={t('money.checkout.closedDescription', { business: page.business })} data-testid="checkout-closed" />
          ) : paidStatus(c.status) ? (
            <div className="flex flex-col gap-3">
              <Notice
                tone="success"
                title={t('money.checkout.paid')}
                description={t(processing ? 'money.checkout.processing' : 'money.checkout.paidDescription')}
              />
              {added ? <Notice tone="success" title={t('money.checkout.upsellAdded', { name: added })} /> : null}
              {error ? <Notice tone="danger" title={t('money.checkout.refused')} description={error} /> : null}
              {page.upsells.length > 0 ? (
                <ul className="flex flex-col gap-2 border-t border-border pt-3" data-testid="checkout-upsells">
                  <li className="text-body text-text-muted">{t('money.checkout.upsellIntro')}</li>
                  {page.upsells.map((u) => (
                    <li key={u.priceId} className="flex items-center justify-between gap-3 text-body">
                      <span>
                        {u.name} · {u.interval ? t('money.checkout.upsellEvery', { amount: money(u.amount), interval: u.interval }) : money(u.amount)}
                      </span>
                      <Button size="sm" variant="secondary" disabled={busy} onClick={() => void addUpsell(u.priceId)} data-testid="checkout-upsell-add">
                        {t('money.checkout.upsellAdd')}
                      </Button>
                    </li>
                  ))}
                </ul>
              ) : null}
              {page.returnUrl ? (
                <Button variant="primary" onClick={() => page.returnUrl && window.location.assign(page.returnUrl)}>
                  {t('money.checkout.back')}
                </Button>
              ) : null}
            </div>
          ) : (
            <form
              className="flex flex-col gap-3"
              onSubmit={(e) => {
                e.preventDefault();
                void pay();
              }}
            >
              {page.askPayer ? (
                <fieldset className="grid grid-cols-2 gap-3" data-testid="checkout-payer">
                  <div className="flex flex-col gap-1">
                    <Label htmlFor="payer-first">{t('money.checkout.firstName')}</Label>
                    <Input id="payer-first" autoComplete="given-name" required value={payer.firstName} onChange={(e) => setPayer({ ...payer, firstName: e.target.value })} />
                  </div>
                  <div className="flex flex-col gap-1">
                    <Label htmlFor="payer-last">{t('money.checkout.lastName')}</Label>
                    <Input id="payer-last" autoComplete="family-name" value={payer.lastName} onChange={(e) => setPayer({ ...payer, lastName: e.target.value })} />
                  </div>
                  <div className="col-span-2 flex flex-col gap-1">
                    <Label htmlFor="payer-email">{t('money.checkout.email')}</Label>
                    <Input id="payer-email" type="email" autoComplete="email" required value={payer.email} onChange={(e) => setPayer({ ...payer, email: e.target.value })} />
                  </div>
                  <div className="col-span-2 flex flex-col gap-1">
                    <Label htmlFor="payer-phone">{t('money.checkout.phone')}</Label>
                    <Input id="payer-phone" type="tel" autoComplete="tel" value={payer.phone} onChange={(e) => setPayer({ ...payer, phone: e.target.value })} />
                  </div>
                </fieldset>
              ) : null}
              {page.ships ? (
                <fieldset className="flex flex-col gap-3" data-testid="checkout-shipping">
                  <legend className="pb-1 text-body-medium text-text">{t('money.checkout.delivery')}</legend>
                  <div className="grid grid-cols-2 gap-3" onBlur={() => JSON.stringify(addressOf(address)) !== pricedAt.current && void choose(null)}>
                    <div className="col-span-2 flex flex-col gap-1">
                      <Label htmlFor="ship-line">{t('money.checkout.address')}</Label>
                      <Input id="ship-line" autoComplete="address-line1" value={address.line} onChange={(e) => setAddress({ ...address, line: e.target.value })} />
                    </div>
                    <div className="flex flex-col gap-1">
                      <Label htmlFor="ship-city">{t('money.checkout.city')}</Label>
                      <Input id="ship-city" autoComplete="address-level2" value={address.city} onChange={(e) => setAddress({ ...address, city: e.target.value })} />
                    </div>
                    <div className="flex flex-col gap-1">
                      <Label htmlFor="ship-postal">{t('money.checkout.postalCode')}</Label>
                      <Input id="ship-postal" autoComplete="postal-code" value={address.postalCode} onChange={(e) => setAddress({ ...address, postalCode: e.target.value })} />
                    </div>
                    <div className="flex flex-col gap-1">
                      <Label htmlFor="ship-region">{t('money.checkout.region')}</Label>
                      <Input id="ship-region" autoComplete="address-level1" value={address.region} onChange={(e) => setAddress({ ...address, region: e.target.value })} />
                    </div>
                    <CountryPicker id="ship-country" value={address.country} onChange={(country) => void choose(null, { ...address, country })} testId="ship-country" />
                  </div>
                  {c.shippingOptions
                    .filter((r) => r.kind === 'pickup' || addressOf(address) !== null)
                    .map((r) => (
                      <div key={r.id} className="flex items-center gap-2">
                        <input
                          type="radio"
                          id={`ship-${r.id}`}
                          name="ship"
                          className="accent-accent"
                          checked={r.kind === 'pickup' ? ship === 'pickup' : ship === r.id}
                          onChange={() => void choose(r.kind === 'pickup' ? 'pickup' : r.id)}
                          data-testid="checkout-ship-option"
                        />
                        <Label htmlFor={`ship-${r.id}`}>
                          {r.kind === 'pickup'
                            ? t('money.checkout.pickup', { label: r.label })
                            : r.freeAbove !== null && c.subtotal.amountMicros - c.discount.amountMicros >= r.freeAbove.amountMicros
                              ? `${r.label} · ${t('money.checkout.freeShipping')}`
                              : r.amount
                                ? `${r.label} · ${money(r.amount)}`
                                : r.label}
                        </Label>
                      </div>
                    ))}
                  {ship !== 'pickup' && addressOf(address) === null ? (
                    <p className="text-body text-text-muted">{t('money.checkout.shipHint')}</p>
                  ) : ship !== 'pickup' && !c.shippingOptions.some((r) => r.kind !== 'pickup') ? (
                    <p className="text-body text-text-muted">{t('money.checkout.noShipping')}</p>
                  ) : null}
                </fieldset>
              ) : null}
              {page.manualMethods.length > 0 ? (
                <fieldset className="flex flex-col gap-2" data-testid="checkout-ways">
                  <legend className="pb-1 text-body-medium text-text">{t('money.checkout.howToPay')}</legend>
                  {[...(page.fieldsUrl ? (['card'] as const) : []), ...page.manualMethods.map((m) => m.method)].map((w) => (
                    <div key={w} className="flex items-center gap-2">
                      <input type="radio" id={`way-${w}`} name="way" className="accent-accent" checked={way === w} onChange={() => setWay(w)} data-testid={`checkout-way-${w}`} />
                      <Label htmlFor={`way-${w}`}>{t(`money.method.${w}` as MessageKey)}</Label>
                    </div>
                  ))}
                </fieldset>
              ) : null}
              {way !== 'card' ? (
                <p className="text-body whitespace-pre-line text-text-secondary" data-testid="checkout-instructions">
                  {page.manualMethods.find((m) => m.method === way)?.instructions ?? ''}
                </p>
              ) : page.fieldsUrl ? (
                <iframe ref={frame} allow="payment" title={t('money.checkout.fields')} src={page.fieldsUrl} className="h-40 w-full rounded-sm border border-border" />
              ) : page.manualMethods.length === 0 ? (
                <Notice tone="danger" title={t('money.checkout.closed')} />
              ) : null}
              {fee && page.fieldsUrl ? (
                <dl className="flex justify-between text-body text-text-muted" data-testid="checkout-fee">
                  <dt>{t('money.fees.line')}</dt>
                  <dd>{money(fee)}</dd>
                </dl>
              ) : null}
              {error ? <Notice tone="danger" title={t('money.checkout.refused')} description={error} /> : null}
              {page.agreement ? <p className="text-body text-text-muted">{page.agreement}</p> : null}
              <Button
                variant="primary"
                type="submit"
                disabled={busy || (way === 'card' && !page.fieldsUrl) || (page.ships && (pricing || (ship !== 'pickup' && (ship === null || addressOf(address) === null))))}
                data-testid="checkout-submit"
              >
                {way !== 'card'
                  ? t('money.checkout.placeOrder', { total: money(newTotal ?? c.total) })
                  : newTotal
                    ? t('money.checkout.payNew', { total: money(cardCharge ?? newTotal) })
                    : (payWords(page.theme, money(cardCharge ?? c.total)) ?? t('money.checkout.pay', { total: money(cardCharge ?? c.total) }))}
              </Button>
            </form>
          )}
        </div>
      )}
    </VisitorPage>
  );
}
