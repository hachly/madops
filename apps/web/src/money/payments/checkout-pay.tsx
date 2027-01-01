// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { figuresKept } from '@mados/shared/text-direction';
import { Button, Checkbox, Input, Label, Notice, Textarea } from '@mados/ui';
import { addressLines } from '@mados/shared';
import { addDays, dateOf, type LocalDate } from '@mados/shared/local-time';
import { useParams } from '@tanstack/react-router';
import { useEffect, useRef, useState } from 'react';
import type { ToolInput } from '../../api/tools.generated.ts';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { addMicros } from '../../i18n/format.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { tokenizeCard, useFieldsHeight } from '../../shared/card-fields.ts';
import { countryWords } from '@mados/shared/country-words';
import { CountryPicker, useCountryName } from '../../shared/country-picker.tsx';
import { creditReferral, visitorForLink, type VisitorClient } from '../../api/visitor.ts';
import { useDayInWords, useLocalDate, useMoney, type Money } from '../common.tsx';
import { BankCheckFrame, bankCheckOver, CardFieldsFrame } from './bank-check.tsx';
import { CheckoutItems, type CheckoutPage, CheckoutTotals, CodeField, optionMissing } from './checkout-items.tsx';
import { payWords } from './checkout-theme.ts';
import { DELIVERY_DAYS, deliveryDayOf, useDeliveryDayName } from './delivery-days.ts';
import { PaidNotice } from './paid-notice.tsx';
import { feeFor } from './processing-fee.ts';
import { LinkFailed, VisitorPage, pageBusiness, useSaid } from './visitor-page.tsx';

type Checkout = CheckoutPage['checkout'];
type ManualMethod = CheckoutPage['manualMethods'][number]['method'];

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

const handedOver = (page: CheckoutPage): Address => {
  const to = page.deliverTo?.address;
  if (!to) return { ...NO_ADDRESS, country: page.shipsOnlyTo ?? '' };
  return { line: to.lines.join(', '), city: to.city, region: to.region ?? '', postalCode: to.postalCode ?? '', country: to.country };
};

interface Gift {
  name: string;
  email: string;
  message: string;
  sendOn: string;
}

const STATE_TAXED = ['US', 'CA', 'AU'];
const trimmed = (payer: Record<'firstName' | 'lastName' | 'email' | 'phone', string>) => ({ firstName: payer.firstName.trim(), lastName: payer.lastName.trim(), email: payer.email.trim(), phone: payer.phone.trim() });
const addressNeeds = (a: Address): MessageKey | null => {
  if (!a.line.trim()) return 'money.checkout.needs.address';
  if (!a.city.trim()) return 'money.checkout.needs.city';
  if (!a.country) return 'money.checkout.needs.country';
  return STATE_TAXED.includes(a.country) && !a.region.trim() ? 'money.checkout.needs.region' : null;
};
const deliveries = (c: Checkout) => c.shippingOptions.filter((r) => r.kind !== 'pickup');

const fromStore = () => new URLSearchParams(window.location.search).has('shop') && document.referrer !== '' && window.history.length > 1;

export function CheckoutPayScreen() {
  const { t } = useApp();
  const money = useMoney();
  const day = useLocalDate();
  const dayInWords = useDayInWords();
  const said = useSaid();
  const { checkoutId } = useParams({ strict: false });
  const [client, setClient] = useState<VisitorClient | null>(null);
  const [page, setPage] = useState<CheckoutPage | null>(null);
  const [failure, setFailure] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [payer, setPayer] = useState({ firstName: '', lastName: '', email: '', phone: '' });
  const [error, setError] = useState<string | null>(null);
  const [changed, setChanged] = useState<'total' | 'order' | null>(null);
  const [gift, setGift] = useState<{ code: string; balance: Money } | null>(null);
  const [presents, setPresents] = useState<Record<string, Gift>>({});
  const [codeProblem, setCodeProblem] = useState<string | null>(null);
  const [told, setTold] = useState<Checkout['changes']>([]);
  const frame = useRef<HTMLIFrameElement>(null);
  useFieldsHeight(frame);
  const [check, setCheck] = useState<string | null>(null);
  const checkFrame = useRef<HTMLIFrameElement>(null);
  const [added, setAdded] = useState<string | null>(null);
  const [way, setWay] = useState<'card' | ManualMethod>('card');
  const [address, setAddress] = useState<Address>(NO_ADDRESS);
  const [ship, setShip] = useState<string | null>(null);
  const [typing, setTyping] = useState(true);
  const [deliveryDay, setDeliveryDay] = useState('');
  const dayName = useDeliveryDayName();
  const countryName = useCountryName();
  const pricedAt = useRef('null');
  const latest = useRef({ address, ship });
  latest.current = { address, ship };
  const kept = useRef('');
  const keeping = useRef<Promise<void>>(Promise.resolve());
  const [waitingCode, setWaitingCode] = useState<string | null>(null);
  const asked = useRef(0);
  const [pricing, setPricing] = useState(false);
  const ownDates = (words: string) => words.replace(/(?<![\w-])\d{4}-\d{2}-\d{2}(?![\w-])/g, (iso) => `\u2068${day(iso)}\u2069`);

  useEffect(() => {
    if (!checkoutId) return;
    let live = true;
    void visitorForLink((on) => on.call('payments.checkout-pages.get', { checkoutId })).then((found) => {
      if (!live) return;
      if (found.error) setFailure(found.error);
      else {
        setClient(found.client);
        setPage(found.data);
        const known = found.data.payer;
        if (known) {
          const typed = { firstName: known.firstName ?? '', lastName: known.lastName ?? '', email: known.email ?? '', phone: known.phone ?? '' };
          kept.current = JSON.stringify(typed);
          setPayer(typed);
        }
        const to = handedOver(found.data);
        setAddress(to);
        setTyping(addressNeeds(to) !== null);
        setDeliveryDay(found.data.deliverTo?.day ?? '');
        const first = found.data.manualMethods[0];
        if (!found.data.fieldsUrl && first) setWay(first.method);
      }
    });
    return () => {
      live = false;
    };
  }, [checkoutId]);

  useEffect(() => {
    if (client && page?.ships && page.deliverTo && addressOf(address)) void choose(null);
  }, [client]);

  const keep = () => {
    if (!client || !checkoutId || !page?.askPayer) return;
    const typed = trimmed(payer);
    const now = JSON.stringify(typed);
    if (now === kept.current || (typed.email === '' && typed.phone === '')) return;
    kept.current = now;
    keeping.current = keeping.current.then(() => client.call('payments.checkouts.update', { id: checkoutId, ...typed })).then(
      () => undefined,
      () => {
        kept.current = '';
      },
    );
  };

  useEffect(() => {
    const timer = setTimeout(() => {
      keep();
      if (waitingCode !== null && /^\S+@\S+\.\S+$/.test(payer.email.trim())) void change({ code: waitingCode });
    }, 700);
    return () => clearTimeout(timer);
  }, [payer, client, page?.askPayer]);

  useEffect(() => {
    const timer = setTimeout(() => {
      const to = addressOf(address);
      if (page?.ships && latest.current.ship !== 'pickup' && to && JSON.stringify(to) !== pricedAt.current) void choose(null);
    }, 500);
    return () => clearTimeout(timer);
  }, [address]);

  const readPage = async (on: VisitorClient, s: string | null = ship, a: Address = address): Promise<CheckoutPage> => {
    const to = addressOf(a);
    const choice = page?.ships ? { ...(to ? { address: to } : {}), ...(s === 'pickup' ? { pickup: true } : s ? { shippingRateId: s } : {}) } : {};
    const again = await on.call('payments.checkout-pages.get', { checkoutId: checkoutId ?? '', ...choice });
    return { ...again, fieldsUrl: again.fieldsUrl === null ? null : (page?.fieldsUrl ?? again.fieldsUrl) };
  };

  const change = async (given: Omit<ToolInput<'payments.checkouts.update'>, 'id'>) => {
    if (!client || !checkoutId) return;
    setBusy(true);
    setError(null);
    setCodeProblem(null);
    setChanged(null);
    setWaitingCode(null);
    try {
      await keeping.current;
      const done = await client.call('payments.checkouts.update', { id: checkoutId, ...given, ...(page?.askPayer ? trimmed(payer) : {}) });
      if (given.code && done.giftCard) setGift({ code: given.code, balance: done.giftCard.balance });
      setTold(done.checkout.changes);
      const { address: to, ship: by } = latest.current;
      await choose(by === 'pickup' || JSON.stringify(addressOf(to)) === pricedAt.current ? by : null, to, true);
    } catch (caught) {
      const message = ownDates(said(caught));
      if (given.code) {
        setCodeProblem(message);
        if (caught instanceof ToolCallError && caught.fieldMessage('email') !== null) setWaitingCode(given.code);
      } else setError(message);
    }
    setBusy(false);
  };

  const removeCode = (code: 'coupon' | 'gift-card') => (code === 'coupon' ? void change({ code: null }) : setGift(null));

  const choose = async (s: string | null, a: Address = address, anyway = false) => {
    if (!client) return;
    const n = ++asked.current;
    pricedAt.current = JSON.stringify(addressOf(a));
    setShip(s);
    setError(null);
    setChanged(null);
    if (!anyway && s !== 'pickup' && addressOf(a) === null) return setPricing(false);
    setPricing(true);
    try {
      const again = await readPage(client, s, a);
      if (n !== asked.current) return;
      setPage({ ...again, check: null });
      const [only, ...others] = deliveries(again.checkout);
      if (s === null && only && others.length === 0 && addressOf(a)) return await choose(only.id, a);
    } catch (caught) {
      if (n !== asked.current) return;
      pricedAt.current = '';
      setShip(null);
      setError(said(caught));
    }
    setPricing(false);
  };

  const bankRefusal = async (url: string): Promise<string | null> => {
    setCheck(url);
    const over = await bankCheckOver(checkFrame);
    setCheck(null);
    return over.ok ? null : (over.message ?? t('money.check.failed'));
  };

  const confirm = async (on: VisitorClient, shown: CheckoutPage, url: string): Promise<void> => {
    if (!checkoutId) return;
    setBusy(true);
    setError(null);
    const refused = await bankRefusal(url);
    try {
      const now = await on.call('payments.checkout-pages.checked', { checkoutId });
      if (now.check && refused === null) return await confirm(on, shown, now.check.url);
      if (paidStatus(now.checkout.status)) {
        await paid(on, { ...shown, checkout: now.checkout, fieldsUrl: null, check: null }, now.payment);
      } else {
        const again = await readPage(on).catch(() => null);
        if (again) setPage({ ...again, check: null });
        setError(refused ?? t('money.check.failed'));
      }
    } catch (caught) {
      setError(said(caught));
    }
    setBusy(false);
  };

  const paid = async (on: VisitorClient, shown: CheckoutPage, payment: { status: string } | null): Promise<void> => {
    const again = checkoutId ? await on.call('payments.checkout-pages.get', { checkoutId }).catch(() => null) : null;
    const processing = payment?.status === 'processing';
    const now = again ? { ...again, check: null } : { ...shown, processing };
    setPage(now);
    if (now.upsells.length === 0 && !processing && now.returnUrl) window.location.assign(now.returnUrl);
  };

  const addUpsell = async ({ priceId, name, amount, trial: shown }: CheckoutPage['upsells'][number]) => {
    if (!client || !checkoutId || !page) return;
    setBusy(true);
    setError(null);
    setAdded(null);
    let failed = true;
    try {
      const bought = await client.call('payments.upsells.accept', { checkoutId, priceId, confirmTotal: amount, ...(shown ? { confirmTrials: [shown] } : {}) });
      let payment = bought.payment;
      let checkUrl = payment?.check?.url ?? null;
      let refused: string | null = null;
      while (payment && checkUrl) {
        refused = await bankRefusal(checkUrl);
        const now = await client.call('payments.checkout-pages.checked', { checkoutId, paymentId: payment.id });
        payment = now.payment;
        checkUrl = refused === null ? (now.check?.url ?? null) : null;
      }
      failed = payment?.status === 'failed' || refused !== null;
      if (failed) setError(refused ?? t('money.check.failed'));
      else setAdded(name);
    } catch (caught) {
      setCheck(null);
      setError(said(caught));
    }
    const again = await client.call('payments.checkout-pages.get', { checkoutId }).catch(() => null);
    if (again) setPage({ ...again, check: null });
    if (!failed && again?.upsells.length === 0 && again.returnUrl) window.location.assign(again.returnUrl);
    setBusy(false);
  };

  const total = page?.checkout.total ?? null;
  const giftLines = page?.checkout.lines.filter((l) => l.giftCard) ?? [];
  const byCard = Math.max(0, addMicros(total?.amountMicros ?? 0, ...giftLines.map((l) => -l.total.amountMicros)));
  const giftCard = gift && total && byCard > 0 ? { amountMicros: Math.min(gift.balance.amountMicros, byCard), currency: total.currency } : null;
  const rest = total ? addMicros(total.amountMicros, -(giftCard?.amountMicros ?? 0)) : 0;
  const cardNeeded = way === 'card' && (rest > 0 || page?.agreement !== null);
  const fee = total && way === 'card' ? feeFor(page?.processingFee, rest, total.currency, 'card') : null;
  const toPay = total ? { amountMicros: addMicros(rest, fee?.amountMicros ?? 0), currency: total.currency } : null;
  const trials = page?.checkout.lines.flatMap((l) => (l.trial ? [l.trial] : [])) ?? [];
  const trial = trials.length > 0;
  const unready = page !== null && (page.checkout.lines.length === 0 || page.choices.some(optionMissing));

  const byDay = ship !== null && page?.ships ? page.checkout.shippingOptions.find((r) => r.id === ship && r.firstDay !== null) : undefined;
  const comes = (date: string) => byDay !== undefined && (byDay.days.length === 0 || byDay.days.some((d) => d === deliveryDayOf(date))) && !byDay.closedDays.includes(date);
  const dayProblem = !byDay?.firstDay || !deliveryDay
    ? null
    : deliveryDay < byDay.firstDay
      ? t('money.checkout.dayFrom', { date: dayInWords(byDay.firstDay) })
      : comes(deliveryDay)
        ? null
        : byDay.closedDays.includes(deliveryDay)
          ? t('money.checkout.dayClosed', { date: dayInWords(deliveryDay), next: dayInWords(Array.from({ length: 366 }, (_, n) => addDays(deliveryDay as LocalDate, n + 1)).find(comes)) })
        : t('money.checkout.dayNot', { days: DELIVERY_DAYS.filter((d) => byDay.days.includes(d)).map(dayName).join(', ') });

  const pay = async () => {
    if (!client || !checkoutId || !page) return;
    const priced = pricedAt.current;
    pricedAt.current = JSON.stringify(addressOf(address));
    setBusy(true);
    setError(null);
    setChanged(null);
    try {
      await keeping.current;
      const typed: Record<string, string> = {};
      for (const [field, value] of Object.entries(payer)) if (value.trim() !== '' || field === 'phone') typed[field] = value.trim();
      const to = page.ships && ship !== 'pickup' ? addressOf(address) : null;
      const shipping = !page.ships ? {} : ship === 'pickup' ? { pickup: true } : ship ? { shippingRateId: ship } : {};
      const customer = { ...(page.askPayer ? typed : {}), ...(to ? { address: to } : {}) };
      const common = {
        id: checkoutId,
        ...(page.askPayer || to ? { customer } : {}),
        ...shipping,
        ...(byDay ? { deliveryDay } : {}),
        ...(giftLines.length > 0 ? { gifts: giftsOf(giftLines, presents) } : {}),
        confirmTotal: page.checkout.total,
        confirmItems: page.checkout.lines.map(({ id, quantity }) => ({ lineId: id, quantity })),
        ...(trial ? { confirmTrials: trials } : {}),
        ...(gift && giftCard ? { giftCardCode: gift.code, confirmGiftCard: giftCard } : {}),
      };
      if (page.askPayer) await creditReferral(client, typed['email']);
      if (rest > 0 && way !== 'card') {
        await client.call('payments.checkouts.complete', { ...common, method: way });
        const again = await client.call('payments.checkout-pages.get', { checkoutId });
        setPage({ ...again, check: null });
        setBusy(false);
        return;
      }
      const card = cardNeeded ? await tokenizeCard(frame.current, t('money.card.fieldsSilent')) : null;
      const placing = { ...common, ...(card ? { card } : {}), confirmAgreement: page.agreement ?? '', ...(fee ? { confirmFee: fee } : {}) };
      let done = await client.call('payments.checkouts.complete', placing);
      while (done.order === null && done.checks[0]) {
        const refused = await bankRefusal(done.checks[0].url);
        if (refused !== null) throw new Error(refused);
        done = await client.call('payments.checkouts.complete', { ...placing, checked: true });
      }
      if (done.checks[0]) return await confirm(client, page, done.checks[0].url);
      await paid(client, { ...page, checkout: done.checkout, fieldsUrl: null }, done.payment);
    } catch (caught) {
      pricedAt.current = priced;
      const refusal: ToolCallError | null = caught instanceof ToolCallError ? caught : null;
      if (refusal && ['confirmTotal', 'confirmTrials', 'confirmAgreement', 'confirmFee', 'giftCardCode', 'items', 'shippingRateId', 'deliveryDay'].some((path) => refusal.fieldMessage(path) !== null)) {
        if (page.askPayer) await client.call('payments.checkouts.update', { id: checkoutId, ...trimmed(payer) }).catch(() => null);
        const again = await readPage(client).catch(() => null);
        if (again) setPage(again);
        setChanged(again && refusal.fieldMessage('confirmTotal') !== null ? 'total' : 'order');
        if (gift && refusal.fieldMessage('giftCardCode') !== null) {
          const held = await client.call('payments.checkouts.update', { id: checkoutId, code: gift.code }).catch(() => null);
          setGift(held?.giftCard ? { code: gift.code, balance: held.giftCard.balance } : null);
        }
      }
      setError(ownDates(said(caught)));
    }
    setBusy(false);
  };

  const c = page?.checkout;
  const payable = page !== null && c !== undefined && check === null && page.check === null && page.awaiting === null && ['open', 'abandoned', 'failed'].includes(c.status);
  const missingOption = (lineId: string | null) => page?.choices.some((choice) => choice.lineId === lineId && optionMissing(choice)) === true;
  const notices = [...new Set([...(c?.changes ?? []), ...told].filter((n) => !missingOption(n.lineId)).map((n) => ownDates(n.message)))];
  const paidParts = page?.paid ?? null;
  const pickups = c?.shippingOptions.filter((r) => r.kind === 'pickup') ?? [];
  const shipNeeds = (): MessageKey | null => {
    if (!page?.ships || c === undefined || ship === 'pickup') return null;
    const lacks = addressNeeds(address);
    if (lacks) return lacks;
    if (ship !== null || pricing) return byDay && (!deliveryDay || dayProblem) ? 'money.checkout.needs.day' : null;
    return deliveries(c).length === 0 ? 'money.checkout.noShipping' : 'money.checkout.needs.option';
  };
  const pickupName = (label: string) => {
    const plain = (words: string) => words.toLowerCase().replace(/[\s:-]/g, '');
    return plain(label).includes(plain(t('money.checkout.pickup', { label: '' }))) ? label : t('money.checkout.pickup', { label });
  };
  const soldOut = c?.lines.length === 0;
  const needs = unready ? (page?.choices.some(optionMissing) ? 'money.checkout.chooseOption' : 'money.checkout.soldOut') : shipNeeds();
  return (
    <VisitorPage title={t('money.checkout.title')} testId="checkout-pay" theme={page?.theme} business={pageBusiness(page)}>
      {failure ? (
        <LinkFailed error={failure} title={t('money.checkout.notFound')} description={t('money.checkout.notFoundDescription')} />
      ) : page === null || c === undefined ? (
        <p className="text-body text-text-muted">{t('money.checkout.loading')}</p>
      ) : (
        <div className="flex flex-col gap-3">
          {payable && page.onSale && notices.length > 0 ? <Notice tone="warning" title={t(soldOut ? 'money.checkout.soldOut' : 'money.checkout.changed')} description={[...notices, ...(soldOut && c.status !== 'failed' ? [t('money.checkout.notCharged')] : [])].join(' ')} data-testid="checkout-changes" /> : null}
          <CheckoutItems page={page} busy={busy} onChange={(item) => void change({ items: [item] })} />
          {payable && page.onSale && !unready ? <CodeField key={`${c.couponCode ?? ''}:${gift?.code ?? ''}`} busy={busy} problem={codeProblem} onApply={(code) => void change({ code })} /> : null}
          {c.lines.length === 0 ? null : (
            <CheckoutTotals
              page={page}
              fee={payable ? (page.fieldsUrl ? fee : null) : paidParts && paidParts.fee.amountMicros > 0 ? paidParts.fee : null}
              giftCard={payable ? giftCard : paidParts && paidParts.giftCard.amountMicros > 0 ? paidParts.giftCard : null}
              open={payable}
              busy={busy}
              onRemove={removeCode}
            />
          )}
          {payable && page.onSale && soldOut && fromStore() ? (
            <Button variant="primary" onClick={() => window.history.back()} data-testid="checkout-back">
              {t('money.checkout.backToStore')}
            </Button>
          ) : null}
          {check ? (
            <div className="flex flex-col gap-3">
              <Notice tone="info" title={t('money.check.title')} />
              <BankCheckFrame url={check} title={t('money.check.title')} frame={checkFrame} />
            </div>
          ) : page.check && client ? (
            <div className="flex flex-col gap-3">
              {error ? <Notice tone="danger" title={t('money.checkout.refused')} description={error} /> : null}
              <Button variant="primary" disabled={busy} onClick={() => page.check && void confirm(client, page, page.check.url)}>
                {t('money.check.title')}
              </Button>
            </div>
          ) : page.awaiting ? (
            <div className="flex flex-col gap-2" data-testid="checkout-awaiting">
              {error ? <Notice tone="danger" title={t('money.checkout.refused')} description={error} /> : null}
              <Notice tone="info" title={t('money.checkout.awaiting', { method: t(`money.method.${page.awaiting.method}` as MessageKey) })} description={page.orderNumber ? t('money.checkout.placedNumber', { number: page.orderNumber }) : t('money.checkout.awaitingDescription')} />
              {page.awaiting.instructions ? <p className="text-body whitespace-pre-line text-text">{figuresKept(page.awaiting.instructions)}</p> : null}
            </div>
          ) : payable && !page.onSale ? (
            <Notice tone="info" title={t('money.checkout.notOnSale')} data-testid="checkout-not-on-sale" />
          ) : c.status === 'closed' ? (
            <Notice tone="warning" title={t('money.checkout.closedTitle')} description={t('money.checkout.closedDescription', { business: page.business })} data-testid="checkout-closed" />
          ) : paidStatus(c.status) ? (
            <div className="flex flex-col gap-3">
              <PaidNotice page={page} presents={page.presents} />
              {page.orderNumber ? <p className="text-body text-text">{t('money.checkout.orderNumber', { number: page.orderNumber })}</p> : null}
              {added ? <Notice tone="success" title={t('money.checkout.upsellAdded', { name: added })} /> : null}
              {error ? <Notice tone="danger" title={t('money.checkout.refused')} description={error} /> : null}
              {page.upsells.length > 0 ? (
                <ul className="flex flex-col gap-2 border-t border-border pt-3" data-testid="checkout-upsells">
                  <li className="text-body text-text-muted">{t('money.checkout.upsellIntro')}</li>
                  {page.upsells.map((u) => (
                    <li key={u.priceId} className="flex flex-col gap-3 rounded-md border border-border p-3 text-body">
                      <span className="flex items-start justify-between gap-3">
                        <bdi className="min-w-0 break-words text-body-medium text-text">{u.name}</bdi>
                        <span className="shrink-0 text-end">
                          {u.trial ? `${t('money.checkout.trial', { days: u.trial.days })} · ${t('money.checkout.from', { date: day(u.trial.paysFrom) })} ` : ''}
                          {u.recurring?.payments
                            ? t('money.price.payments', { count: u.recurring.payments, amount: money(u.amount) })
                            : u.interval
                              ? t('money.checkout.upsellEvery', { amount: money(u.trial?.then ?? u.amount), interval: u.interval })
                              : money(u.amount)}
                        </span>
                      </span>
                      {u.opens ? <span className="text-small text-text-muted">{t('money.checkout.opens', { date: day(u.opens.on) })}</span> : null}
                      <Button variant="primary" className="w-full" disabled={busy} onClick={() => void addUpsell(u)} data-testid="checkout-upsell-add">
                        {t('money.checkout.upsellAdd', { amount: money(u.amount) })}
                      </Button>
                    </li>
                  ))}
                </ul>
              ) : null}
              {page.returnUrl ? (
                <Button variant={page.upsells.length > 0 ? 'ghost' : 'primary'} disabled={busy} onClick={() => page.returnUrl && window.location.assign(page.returnUrl)} data-testid="checkout-continue">
                  {t(page.upsells.length > 0 ? 'money.checkout.upsellNo' : 'money.checkout.back')}
                </Button>
              ) : null}
            </div>
          ) : c.lines.length === 0 ? null : (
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
              {giftLines.map((l) => (
                <GiftFields key={l.id} id={l.id} name={giftLines.length > 1 ? l.description : null} value={presents[l.id] ?? null} onChange={(next) => setPresents((had) => ({ ...Object.fromEntries(Object.entries(had).filter(([id]) => id !== l.id)), ...(next ? { [l.id]: next } : {}) }))} />
              ))}
              {page.ships ? (
                <fieldset className="flex flex-col gap-3" data-testid="checkout-shipping">
                  <legend className="pb-1 text-body-medium text-text">{t('money.checkout.delivery')}</legend>
                  {pickups.length > 0 ? <ShipChoice id="ship-deliver" checked={ship !== 'pickup'} onChoose={() => void choose(null, address, true)} label={t('money.checkout.deliver')} testId="checkout-deliver" /> : null}
                  {pickups.map((r) => (
                    <ShipChoice key={r.id} id={`ship-${r.id}`} checked={ship === 'pickup'} onChoose={() => void choose('pickup')} label={pickupName(r.label)} />
                  ))}
                  {ship === 'pickup' ? null : (
                    <>
                      {typing ? (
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
                            <Label htmlFor="ship-postal">{countryWords(t('money.checkout.postalCode'), address.country)}</Label>
                            <Input id="ship-postal" autoComplete="postal-code" value={address.postalCode} onChange={(e) => setAddress({ ...address, postalCode: e.target.value })} />
                          </div>
                          <div className="flex flex-col gap-1">
                            <Label htmlFor="ship-region">{countryWords(t('money.checkout.region'), address.country)}</Label>
                            <Input id="ship-region" autoComplete="address-level1" value={address.region} onChange={(e) => setAddress({ ...address, region: e.target.value })} />
                          </div>
                          <CountryPicker
                            id="ship-country"
                            value={address.country}
                            onChange={(country) => {
                              setAddress({ ...address, country });
                              void choose(null, { ...address, country });
                            }}
                            testId="ship-country"
                          />
                        </div>
                      ) : (
                        <div className="flex items-start justify-between gap-3" data-testid="ship-to">
                          <span className="min-w-0 text-body text-text"><bdi>{addressLines({ ...address, lines: [address.line] }, countryName).join(', ')}</bdi></span>
                          <Button size="sm" variant="ghost" onClick={() => setTyping(true)} data-testid="ship-change">
                            {t('money.checkout.changeAddress')}
                          </Button>
                        </div>
                      )}
                      {addressOf(address) === null
                        ? null
                        : deliveries(c).map((r) => (
                            <ShipChoice
                              key={r.id}
                              id={`ship-${r.id}`}
                              name="rate"
                              checked={ship === r.id}
                              onChoose={() => void choose(r.id)}
                              label={
                                r.freeAbove !== null && c.subtotal.amountMicros - c.discount.amountMicros >= r.freeAbove.amountMicros
                                  ? `${r.label} · ${t('money.checkout.freeShipping')}`
                                  : r.amount
                                    ? `${r.label} · ${money(r.amount)}`
                                    : r.label
                              }
                            />
                          ))}
                      {byDay?.firstDay ? (
                        <div className="flex flex-col gap-1">
                          <Label htmlFor="ship-day">{t('money.checkout.day')}</Label>
                          <Input id="ship-day" type="date" required min={byDay.firstDay} max={addDays(byDay.firstDay as LocalDate, 365)} value={deliveryDay} onChange={(e) => setDeliveryDay(e.target.value)} aria-describedby={dayProblem ? 'ship-day-problem' : undefined} data-testid="checkout-day" />
                          {dayProblem ? <p id="ship-day-problem" role="alert" className="text-small text-danger">{dayProblem}</p> : null}
                        </div>
                      ) : null}
                    </>
                  )}
                </fieldset>
              ) : null}
              {page.manualMethods.length > 0 && rest > 0 ? (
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
              {rest <= 0 && !cardNeeded ? null : way !== 'card' ? (
                <p className="text-body whitespace-pre-line text-text-secondary" data-testid="checkout-instructions">
                  {figuresKept(page.manualMethods.find((m) => m.method === way)?.instructions ?? '')}
                </p>
              ) : page.fieldsUrl ? (
                <CardFieldsFrame url={page.fieldsUrl} title={t('money.checkout.fields')} frame={frame} />
              ) : page.manualMethods.length === 0 ? (
                <Notice tone="danger" title={t('money.checkout.closed')} />
              ) : null}
              {error ? changed ? <Notice tone="warning" title={error} /> : <Notice tone="danger" title={t('money.checkout.refused')} description={error} /> : null}
              {page.agreement ? <p dir="auto" className="text-body text-text-muted">{ownDates(page.agreement)}</p> : null}
              <Button
                variant="primary"
                type="submit"
                disabled={busy || pricing || needs !== null || (cardNeeded && !page.fieldsUrl)}
                data-testid="checkout-submit"
              >
                {needs
                  ? t(needs)
                  : trial && c.total.amountMicros === 0
                    ? t('money.checkout.startTrial')
                    : way !== 'card' || !toPay || rest <= 0
                    ? t('money.checkout.placeOrder', { total: money(toPay ?? c.total) })
                    : changed === 'total'
                      ? t('money.checkout.payNew', { total: money(toPay) })
                      : (payWords(page.theme, money(toPay)) ?? t('money.checkout.pay', { total: money(toPay) }))}
              </Button>
            </form>
          )}
        </div>
      )}
    </VisitorPage>
  );
}

const giftsOf = (lines: Checkout['lines'], presents: Record<string, Gift>) =>
  lines.flatMap((l) => {
    const g = presents[l.id];
    return g ? [{ lineId: l.id, name: g.name.trim(), email: g.email.trim(), ...(g.message.trim() ? { message: g.message.trim() } : {}), ...(g.sendOn ? { sendOn: g.sendOn } : {}) }] : [];
  });

function GiftFields({ id, name, value, onChange }: { id: string; name: string | null; value: Gift | null; onChange: (next: Gift | null) => void }) {
  const { t, prefs } = useApp();
  const today = dateOf(Date.now(), prefs.timeZone);
  const field = (key: keyof Gift) => ({ id: `gift-${key}-${id}`, value: value?.[key] ?? '', onChange: (e: { target: { value: string } }) => value && onChange({ ...value, [key]: e.target.value }) });
  return (
    <fieldset className="grid grid-cols-2 gap-3" data-testid="checkout-gift">
      {name ? <legend className="pb-1 text-body-medium text-text">{name}</legend> : null}
      <div className="col-span-2 flex items-center gap-2">
        <Checkbox id={`gift-${id}`} checked={value !== null} onCheckedChange={(on) => onChange(on === true ? { name: '', email: '', message: '', sendOn: '' } : null)} data-testid="checkout-is-gift" />
        <Label htmlFor={`gift-${id}`}>{t('money.checkout.gift')}</Label>
      </div>
      {value === null ? null : (
        <>
          <div className="col-span-2 flex flex-col gap-1">
            <Label htmlFor={`gift-name-${id}`}>{t('money.checkout.giftName')}</Label>
            <Input {...field('name')} required maxLength={100} data-testid="checkout-gift-name" />
          </div>
          <div className="col-span-2 flex flex-col gap-1">
            <Label htmlFor={`gift-email-${id}`}>{t('money.checkout.giftEmail')}</Label>
            <Input {...field('email')} type="email" required data-testid="checkout-gift-email" />
          </div>
          <div className="col-span-2 flex flex-col gap-1">
            <Label htmlFor={`gift-message-${id}`}>{t('money.checkout.giftMessage')}</Label>
            <Textarea {...field('message')} rows={3} maxLength={200} data-testid="checkout-gift-message" />
          </div>
          <div className="col-span-2 flex flex-col gap-1">
            <Label htmlFor={`gift-sendOn-${id}`}>{t('money.checkout.giftDate')}</Label>
            <Input {...field('sendOn')} type="date" min={today} max={addDays(today, 365)} data-testid="checkout-gift-date" />
          </div>
        </>
      )}
    </fieldset>
  );
}

function ShipChoice({ id, name = 'ship', checked, onChoose, label, testId = 'checkout-ship-option' }: { id: string; name?: string; checked: boolean; onChoose: () => void; label: string; testId?: string }) {
  return (
    <div className="flex items-center gap-2">
      <input type="radio" id={id} name={name} className="accent-accent" checked={checked} onChange={onChoose} data-testid={testId} />
      <Label htmlFor={id}>{label}</Label>
    </div>
  );
}
