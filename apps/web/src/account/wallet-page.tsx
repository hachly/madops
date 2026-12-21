// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Badge,
  Button,
  Card,
  Checkbox,
  Combobox,
  Dialog,
  DialogContent,
  EmptyState,
  FieldRow,
  Icon,
  Input,
  Mono,
  Notice,
  PageHeader,
  fold,
  Stat,
  Switch,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from '@mados/ui';
import { useNavigate, useParams, useRouterState, useSearch } from '@tanstack/react-router';
import { CreditCard, Download, Gauge, Plus, Receipt, Wallet } from 'lucide-react';
import { type CSSProperties, type ReactNode, useEffect, useMemo, useRef, useState } from 'react';
import { Bar, BarChart, CartesianGrid, ResponsiveContainer, Tooltip, XAxis, YAxis } from 'recharts';
import { track } from '../api/analytics.ts';
import { ReadCache, useApi, useOptionalApi, useToolQuery, type Query } from '../api/api-context.tsx';
import { useAllowed, useBoot } from '../api/boot.ts';
import { Pager, useCursorPages } from '../money/payments/list-parts.tsx';
import { useApp } from '../app-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { ToolCallError } from '../api/tools.ts';
import { addMicros } from '../i18n/format.ts';
import type { MessageKey } from '../i18n/translator.ts';
import { ModulePage } from '../pages/module-page.tsx';
import { roundTicks } from '../money/reporting/charts.tsx';
import { saveBlob } from '../money/common.tsx';
import { useIntent, type Intent } from '../shared/act.tsx';
import { useCountryName } from '../shared/country-picker.tsx';
import { MoneyInput } from '../shared/money-input.tsx';
import { AccountScope, useStaff } from '../shell/scope.tsx';
import { useToast } from '../shell/toasts.tsx';
import { BILLING_HREF, BillingCardDialog } from './billing-settings.tsx';
import { CardFields, KeepCardCountry, useCardStep } from './billing-card.tsx';
import { AppLink, errorOf, FormDialog, Loaded, SkeletonRows, type Money } from './parts.tsx';
import { type WalletSearch } from './search.ts';

interface AutoRecharge {
  subAccountId: string | null;
  on: boolean;
  threshold: Money;
  amount: Money;
  monthlyLimit: Money;
  usedThisMonth: Money;
  stoppedReason: string | null;
}

interface AccountWalletView {
  balance: Money;
  row: Money;
  reserved: Money;
  owed?: Money;
  slices: { subAccountId: string; available: Money; reserved: Money }[];
  paused: boolean;
  promotional: { unspent: Money; writtenOff: boolean };
  topUpLimit: { daily: Money; usedToday: Money; resetsAt: string };
  topUpsWaiting: NonNullable<ToolOutput<'wallet.get'>['account']>['topUpsWaiting'];
  autoRecharge: AutoRecharge | null;
  alertLevel?: Money | null;
}

interface Cap {
  subAccountId: string;
  daily: Money | null;
  monthly: Money | null;
  spentToday: Money | null;
  spentThisMonth: Money | null;
  resetsAt: string;
  clientTopUpsPerDay: Money | null;
}

const usd = (amountMicros: number): Money => ({ amountMicros, currency: 'USD' });
const QUICK = [10, 50, 100, 500];

type Formats = ReturnType<typeof useApp>['format'];

function amountOf(format: Formats, { amountMicros, currency }: Money): { shown: string; exact: string | undefined } {
  const shown = format.micros(amountMicros, currency);
  const exact = format.unitPrice(amountMicros, currency);
  return { shown, exact: exact === shown ? undefined : exact };
}

function WalletAmount({ value }: { value: Money | null }) {
  const { format } = useApp();
  if (!value) return <Mono className="whitespace-nowrap">—</Mono>;
  const { shown, exact } = amountOf(format, value);
  return <Mono className="whitespace-nowrap" title={exact}>{shown}</Mono>;
}

export function WalletScreen() {
  const { subAccountId } = useParams({ strict: false });
  const search: WalletSearch = useSearch({ strict: false });
  const api = useOptionalApi();
  const { staff, probe } = useStaff();
  if (!api || !subAccountId) return <ModulePage module="home" />;
  const clientWallet = <WalletAccess><ClientWalletPage subAccountId={subAccountId} /></WalletAccess>;
  if (search.clientWallet) return clientWallet;
  return (
    <>
      {probe}
      {staff === null ? (
        <div className="px-4 py-5 md:px-6">
          <SkeletonRows rows={4} />
        </div>
      ) : staff ? (
        <KeepCardCountry>
          <AccountScope>
            <AccountWalletPage focus={subAccountId} />
          </AccountScope>
        </KeepCardCountry>
      ) : (
        clientWallet
      )}
    </>
  );
}

function TopUpDialog({ open, onClose, wallet, back, intent }: { open: boolean; onClose: () => void; wallet: AccountWalletView; back: string | undefined; intent: Intent }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const navigate = useNavigate();
  const [amount, setAmount] = useState<number | null>(50_000_000);
  const waiting = wallet.topUpsWaiting[0];
  const [another, setAnother] = useState(false);
  useEffect(() => {
    if (open && intent.pending() === null) setAnother(false);
  }, [open, intent]);
  useEffect(() => {
    if (open) track('wallet-top-up.opened', { wallet: 'account' });
  }, [open]);
  return (
    <FormDialog
      open={open}
      onClose={onClose}
      testId="top-up"
      title={t('wallet.topUp.title')}
      submit={amount ? t('wallet.topUp.submit', { amount: format.micros(amount, 'USD') }) : t('wallet.topUp.title')}
      disabled={!amount || amount <= 0}
      fields={['amount']}
      onSubmit={async () => {
        if (!amount) return null;
        const sent = topUpTry(intent, { amount: usd(amount), ...(another ? { another: true } : {}) });
        try {
          const { data } = await api.change('wallet.topups.create', sent.input, { operationId: sent.operationId });
          track('wallet-top-up.completed', { wallet: 'account' });
          intent.after();
          setAnother(false);
          api.cache.invalidate('wallet.get', 'wallet.receipts.list', 'needs-attention.list');
          toast({ message: t('wallet.topUp.done', { amount: format.micros(data.topUp.amount.amountMicros, data.topUp.amount.currency) }) });
          if (back !== undefined) void navigate({ href: back });
          return null;
        } catch (caught) {
          const error = errorOf(caught);
          const kept = keptTry(error, sent.changedFrom, setAmount, (was) => t('wallet.topUp.changed', { amount: format.micros(was.amountMicros, was.currency) }));
          if (kept !== null) return kept;
          intent.after(error);
          if (error.code === 'operation_in_progress') api.cache.invalidate('wallet.get');
          return error;
        }
      }}
    >
      {(error) => (
        <>
          <div className="flex flex-wrap gap-2">
            {QUICK.map((n) => (
              <Button key={n} size="sm" variant={amount === n * 1_000_000 ? 'primary' : 'secondary'} onClick={() => setAmount(n * 1_000_000)}>
                {format.micros(n * 1_000_000, 'USD')}
              </Button>
            ))}
          </div>
          <FieldRow label={t('wallet.amount')} htmlFor="top-up-amount" error={error?.fieldMessage('amount') ?? null}>
            <MoneyInput id="top-up-amount" value={amount} onChange={setAmount} currency="USD" />
          </FieldRow>
          {waiting !== undefined || another ? (
            <label className="flex items-center gap-2 text-body text-text">
              <Checkbox id="top-up-another" checked={another} onCheckedChange={(on) => setAnother(on === true)} data-testid="top-up-another" />
              {waiting !== undefined ? t('wallet.topUp.another', { amount: format.micros(waiting.amount.amountMicros, waiting.amount.currency) }) : t('wallet.topUp.anotherWaiting')}
            </label>
          ) : null}
          <TopUpCard back={back} />
          <p className="text-small text-text-muted">{t('wallet.topUp.final')}</p>
        </>
      )}
    </FormDialog>
  );
}

const tryKey = (input: object): string => JSON.stringify(Object.entries(input).filter(([name]) => name !== 'another'));

function topUpTry<I extends { amount: Money; another?: boolean }>(intent: Intent, input: I): { input: I; operationId: string; changedFrom: I | null } {
  const held = intent.pending();
  const was = held !== null && typeof held.input === 'object' && held.input !== null ? (held.input as I) : null;
  if (held !== null && was !== null && (was.another === true || input.another !== true)) {
    const same = tryKey(was) === tryKey(input);
    return { input: same ? was : input, operationId: held.id, changedFrom: same ? null : was };
  }
  intent.forget();
  return { input, operationId: intent.operationFor(input), changedFrom: null };
}

function keptTry(error: ToolCallError, changedFrom: { amount: Money } | null, restore: (micros: number) => void, say: (amount: Money) => string): ToolCallError | null {
  if (error.code !== 'operation_conflict' || changedFrom === null) return null;
  restore(changedFrom.amount.amountMicros);
  return new ToolCallError({ code: error.code, message: say(changedFrom.amount) });
}

type Waiting = AccountWalletView['topUpsWaiting'][number];
type Checked = ToolOutput<'wallet.topups.check'>;

function WaitingTopUps({ waiting, canTopUp, check, intent, refresh }: { waiting: readonly Waiting[]; canTopUp: boolean; check: (id: string) => Promise<Checked>; intent: Intent; refresh: readonly string[] }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [checking, setChecking] = useState(false);
  const onCheck = async (w: Waiting) => {
    setChecking(true);
    try {
      const out = await check(w.id);
      if (out.state !== 'waiting' && w.operationId !== null && intent.pending()?.id === w.operationId) intent.forget();
      toast(
        out.state === 'posted'
          ? { message: t('wallet.topUp.done', { amount: format.micros(out.amount.amountMicros, out.amount.currency) }) }
          : { message: out.why ?? '', ...(out.state === 'declined' ? { tone: 'danger' as const } : {}) },
      );
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setChecking(false);
      api.cache.invalidate(...refresh);
    }
  };
  return waiting.map((w) => (
    <Notice
      key={w.id}
      tone="warning"
      title={t('wallet.topUp.waiting', { amount: format.micros(w.amount.amountMicros, w.amount.currency) })}
      description={t('wallet.topUp.waitingDescription')}
      action={
        canTopUp ? (
          <Button size="sm" variant="secondary" disabled={checking} onClick={() => void onCheck(w)} data-testid="top-up-check">
            {t('wallet.topUp.check')}
          </Button>
        ) : undefined
      }
      data-testid="top-up-waiting"
    />
  ));
}

function TopUpCard({ back }: { back: string | undefined }) {
  const { t } = useApp();
  const billing = useToolQuery('billing.get', {});
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const b = billing.data;
  if (!b?.enabled) return null;
  const again = `${pathname}?${new URLSearchParams({ topUp: 'true', ...(back === undefined ? {} : { back }) }).toString()}`;
  const href = `${BILLING_HREF}?${new URLSearchParams({ card: 'true', back: again }).toString()}`;
  const link = (
    <AppLink href={href} className="text-text-accent hover:underline" data-testid="top-up-card-link">
      {b.card ? t('wallet.topUp.changeCard') : t('wallet.topUp.addCard')}
    </AppLink>
  );
  return b.card ? (
    <p className="flex flex-wrap items-center gap-x-2 text-small text-text-secondary" data-testid="top-up-card">
      {t('wallet.topUp.chargedTo', { brand: b.card.brand.charAt(0).toUpperCase() + b.card.brand.slice(1), last4: b.card.last4 })}
      {link}
    </p>
  ) : (
    <Notice tone="warning" title={t('wallet.topUp.noCard')} action={link} data-testid="top-up-card" />
  );
}

function AutoRechargeDialog({ open, onClose, current, subAccountId }: { open: boolean; onClose: () => void; current: AutoRecharge | null; subAccountId?: string }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [on, setOn] = useState(current?.on ?? false);
  const [threshold, setThreshold] = useState<number | null>(current?.threshold.amountMicros ?? 20_000_000);
  const [amount, setAmount] = useState<number | null>(current?.amount.amountMicros ?? 50_000_000);
  const [limit, setLimit] = useState<number | null>(current?.monthlyLimit.amountMicros ?? 500_000_000);
  const currency = current?.amount.currency ?? 'USD';
  return (
    <FormDialog
      open={open}
      onClose={onClose}
      testId="auto-recharge"
      title={t('wallet.autoRecharge.title')}
      description={t('wallet.autoRecharge.description')}
      submit={t('wallet.save')}
      disabled={threshold === null || amount === null || limit === null}
      fields={['threshold', 'amount', 'monthlyLimit']}
      onSubmit={async () => {
        if (threshold === null || amount === null || limit === null) return null;
        try {
          await api.change('wallet.auto-recharge.update', {
            ...(subAccountId ? { subAccountId } : {}),
            on,
            threshold: { amountMicros: threshold, currency },
            amount: { amountMicros: amount, currency },
            monthlyLimit: { amountMicros: limit, currency },
          });
          api.cache.invalidate('wallet.get');
          toast({ message: t('wallet.saved') });
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          <label className="flex items-center gap-2 text-body text-text">
            <Switch checked={on} onCheckedChange={setOn} aria-label={t('wallet.autoRecharge.on')} />
            {t('wallet.autoRecharge.on')}
          </label>
          <FieldRow label={t('wallet.autoRecharge.threshold')} htmlFor="ar-threshold" error={error?.fieldMessage('threshold') ?? null}>
            <MoneyInput id="ar-threshold" value={threshold} onChange={setThreshold} currency={currency} />
          </FieldRow>
          <FieldRow label={t('wallet.autoRecharge.amount')} htmlFor="ar-amount" error={error?.fieldMessage('amount') ?? null}>
            <MoneyInput id="ar-amount" value={amount} onChange={setAmount} currency={currency} />
          </FieldRow>
          <FieldRow label={t('wallet.autoRecharge.limit')} htmlFor="ar-limit" error={error?.fieldMessage('monthlyLimit') ?? null}>
            <MoneyInput id="ar-limit" value={limit} onChange={setLimit} currency={currency} />
          </FieldRow>
        </>
      )}
    </FormDialog>
  );
}

function AlertDialog({ open, onClose, level }: { open: boolean; onClose: () => void; level: Money | null }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [value, setValue] = useState<number | null>(level?.amountMicros ?? null);
  return (
    <FormDialog
      open={open}
      onClose={onClose}
      testId="wallet-alert"
      title={t('wallet.alert.title')}
      description={t('wallet.alert.description')}
      submit={t('wallet.save')}
      fields={['level']}
      onSubmit={async () => {
        try {
          await api.change('wallet.alerts.update', { level: value === null ? null : usd(value) });
          api.cache.invalidate('wallet.get');
          toast({ message: value === null ? t('wallet.alert.off') : t('wallet.saved') });
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <FieldRow label={t('wallet.alert.level')} htmlFor="alert-level" error={error?.fieldMessage('level') ?? null}>
          <MoneyInput id="alert-level" value={value} onChange={setValue} currency="USD" />
        </FieldRow>
      )}
    </FormDialog>
  );
}

function CapsDialog({ cap, name, onClose }: { cap: Cap | null; name: string; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [daily, setDaily] = useState<number | null>(cap?.daily?.amountMicros ?? null);
  const [monthly, setMonthly] = useState<number | null>(cap?.monthly?.amountMicros ?? null);
  const [client, setClient] = useState<number | null>(cap?.clientTopUpsPerDay?.amountMicros ?? null);
  const [seen, setSeen] = useState(cap);
  if (cap !== seen) {
    setSeen(cap);
    setDaily(cap?.daily?.amountMicros ?? null);
    setMonthly(cap?.monthly?.amountMicros ?? null);
    setClient(cap?.clientTopUpsPerDay?.amountMicros ?? null);
  }
  return (
    <FormDialog
      open={cap !== null}
      onClose={onClose}
      testId="caps"
      title={t('wallet.caps.title', { name })}
      submit={t('wallet.save')}
      fields={['daily', 'monthly', 'clientTopUpsPerDay']}
      onSubmit={async () => {
        if (!cap) return null;
        try {
          await api.change('wallet.caps.update', {
            subAccountId: cap.subAccountId,
            daily: daily === null ? null : usd(daily),
            monthly: monthly === null ? null : usd(monthly),
            clientTopUpsPerDay: client === null ? null : usd(client),
          });
          api.cache.invalidate('wallet.caps.get');
          toast({ message: t('wallet.saved') });
          return null;
        } catch (caught) {
          return errorOf(caught);
        }
      }}
    >
      {(error) => (
        <>
          <FieldRow label={t('wallet.caps.daily')} htmlFor="cap-daily" error={error?.fieldMessage('daily') ?? null}>
            <MoneyInput id="cap-daily" value={daily} onChange={setDaily} currency="USD" />
          </FieldRow>
          <FieldRow label={t('wallet.caps.monthly')} htmlFor="cap-monthly" error={error?.fieldMessage('monthly') ?? null}>
            <MoneyInput id="cap-monthly" value={monthly} onChange={setMonthly} currency="USD" />
          </FieldRow>
          <FieldRow label={t('wallet.caps.clientTopUps')} htmlFor="cap-client" error={error?.fieldMessage('clientTopUpsPerDay') ?? null}>
            <MoneyInput id="cap-client" value={client} onChange={setClient} currency="USD" />
          </FieldRow>
          <p className="text-small text-text-muted">{t('wallet.caps.empty')}</p>
        </>
      )}
    </FormDialog>
  );
}

function ClientWalletRow({ id, name, slice, onCaps, focused, rebills }: { id: string; name: string; slice: Money | null; onCaps: (cap: Cap, name: string) => void; focused: boolean; rebills: boolean }) {
  const { t } = useApp();
  const cap = useToolQuery('wallet.caps.get', { subAccountId: id });
  const prices = useToolQuery('rebilling.get', rebills ? { subAccountId: id } : null);
  const isRebilled = prices.data ? prices.data.lines.some((l) => l.rebilled) : null;
  const own = useToolQuery('wallet.get', isRebilled ? { subAccountId: id } : null);
  const rebilled = own.data?.subAccountWallet ?? null;
  return (
    <TableRow data-testid={`client-wallet-${name}`} selected={focused}>
      <TableCell className="font-medium">{name}</TableCell>
      <TableCell>
        <WalletAmount value={slice ?? usd(0)} />
      </TableCell>
      <TableCell>{cap.data ? <WalletAmount value={cap.data.spentToday} /> : '…'}</TableCell>
      <TableCell>{cap.data ? (cap.data.daily ? <WalletAmount value={cap.data.daily} /> : <span className="text-text-muted">—</span>) : null}</TableCell>
      <TableCell>{cap.data ? (cap.data.monthly ? <WalletAmount value={cap.data.monthly} /> : <span className="text-text-muted">—</span>) : null}</TableCell>
      {rebills ? <TableCell>{rebilled ? <WalletAmount value={rebilled.available} /> : <span className="text-text-muted">{isRebilled === false || own.error || prices.error ? '—' : '…'}</span>}</TableCell> : null}
      <TableCell className="text-end">
        <Button size="sm" variant="ghost" disabled={!cap.data} onClick={() => cap.data && onCaps(cap.data, name)} data-testid={`caps-${name}`}>
          <Icon icon={Gauge} size="sm" />
          {t('wallet.caps.edit')}
        </Button>
      </TableCell>
    </TableRow>
  );
}

function itemWords(item: string, t: ReturnType<typeof useApp>['t'], countryName: (code: string) => string): string {
  const own = t(`wallet.item.${item}` as MessageKey);
  if (own) return own;
  const abroad = /^sms\.out\.([a-z]{2})$/.exec(item)?.[1];
  if (abroad !== undefined) return t('wallet.item.sms.out.country', { country: countryName(abroad.toUpperCase()) });
  const kind = /^(sms|mms)\.|^lookup$/.test(item) ? 'texts' : item.startsWith('voice.') ? 'calls' : item === 'ai' || item.startsWith('ai.') ? 'ai' : item.startsWith('email.') ? 'email' : /^(number|a2p)\./.test(item) ? 'numbers' : 'other';
  return t(`wallet.item.kind.${kind}` as MessageKey);
}

type UsageLine = ToolOutput<'wallet.usage.list'>['usage'][number];
type Held = ToolOutput<'wallet.reservations.list'>['reservations'][number];

const heldOn = (r: Pick<Held, 'slice' | 'subAccountWallet'>, ourPrices: boolean) => (ourPrices ? (r.slice ?? r.subAccountWallet) : (r.subAccountWallet ?? r.slice));

function HeldCard({ subAccountId, names, ourPrices }: { subAccountId: string | null; names: ReadonlyMap<string, string>; ourPrices: boolean }) {
  const { t, format } = useApp();
  const countryName = useCountryName();
  const held = useToolQuery('wallet.reservations.list', subAccountId ? { subAccountId } : {});
  const [open, setOpen] = useState<string | null>(null);
  if (held.error?.code === 'forbidden' || held.data?.reservations.length === 0) return null;
  return (
    <Card data-flat className="-mx-4" title={t('wallet.held.title')} data-testid="wallet-held">
      <div className="px-3 pb-3">
        <Loaded query={held} rows={2}>
          {(data) => (
            <Table data-testid="wallet-held-table">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('wallet.held.since')}</TableHead>
                  {subAccountId ? null : <TableHead>{t('wallet.usage.client')}</TableHead>}
                  <TableHead>{t('wallet.usage.item')}</TableHead>
                  <TableHead>{t('wallet.held.amount')}</TableHead>
                  <TableHead className="text-end">
                    <span className="sr-only">{t('wallet.held.open')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {data.reservations.map((r) => {
                  const on = heldOn(r, ourPrices);
                  return (
                    <TableRow key={r.id} data-testid="wallet-held-row">
                      <TableCell className="whitespace-nowrap text-text-muted">{format.dateTime(new Date(r.createdAt))}</TableCell>
                      {subAccountId ? null : <TableCell>{names.get(r.subAccountId) ?? <span className="text-text-muted">{t('wallet.spend.removed')}</span>}</TableCell>}
                      <TableCell>
                        <span data-item={r.item}>{itemWords(r.item, t, countryName)}</span>
                        {r.state === 'unknown' ? <Badge className="ms-2">{t('wallet.held.unknown')}</Badge> : null}
                      </TableCell>
                      <TableCell>{on ? <WalletAmount value={on.reserved} /> : <span className="text-text-muted">—</span>}</TableCell>
                      <TableCell className="text-end">
                        <Button size="sm" variant="ghost" onClick={() => setOpen(r.id)} data-testid="wallet-held-open">
                          {t('wallet.held.open')}
                        </Button>
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          )}
        </Loaded>
      </div>
      <HeldDialog id={open} ourPrices={ourPrices} onClose={() => setOpen(null)} />
    </Card>
  );
}

function HeldDialog({ id, ourPrices, onClose }: { id: string | null; ourPrices: boolean; onClose: () => void }) {
  const { t, format } = useApp();
  const countryName = useCountryName();
  const one = useToolQuery('wallet.reservations.get', id ? { id } : null);
  return (
    <Dialog open={id !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('wallet.held.detail')} closeLabel={t('shell.close')} data-testid="wallet-held-detail">
        <Loaded query={one} rows={3}>
          {(r) => {
            const on = heldOn(r, ourPrices);
            return (
              <dl className="grid grid-cols-2 gap-x-4 gap-y-2 text-body">
                <dt className="text-text-muted">{t('wallet.usage.item')}</dt>
                <dd className="text-text">{itemWords(r.item, t, countryName)}</dd>
                <dt className="text-text-muted">{t('wallet.usage.units')}</dt>
                <dd className="font-mono text-text">{format.number(r.units)}</dd>
                <dt className="text-text-muted">{t('wallet.held.state')}</dt>
                <dd className="text-text">{t(`wallet.held.state.${r.state}`)}</dd>
                <dt className="text-text-muted">{t('wallet.held.since')}</dt>
                <dd className="text-text">{format.dateTime(new Date(r.createdAt))}</dd>
                {on ? (
                  <>
                    <dt className="text-text-muted">{t('wallet.held.reserved')}</dt>
                    <dd>
                      <WalletAmount value={on.reserved} />
                    </dd>
                    <dt className="text-text-muted">{t('wallet.held.settled')}</dt>
                    <dd>
                      <WalletAmount value={on.settled} />
                    </dd>
                    <dt className="text-text-muted">{t('wallet.held.released')}</dt>
                    <dd>
                      <WalletAmount value={on.released} />
                    </dd>
                  </>
                ) : null}
              </dl>
            );
          }}
        </Loaded>
      </DialogContent>
    </Dialog>
  );
}

function UsageTable({ subAccountId, names, ourPrices }: { subAccountId: string | null; names: ReadonlyMap<string, string>; ourPrices: boolean }) {
  const { t, format } = useApp();
  const countryName = useCountryName();
  const api = useApi();
  const toast = useToast();
  const input = { limit: 50, released: false, ...(subAccountId ? { subAccountId } : {}) };
  const usage = useToolQuery('wallet.usage.list', input);
  const key = JSON.stringify([input, usage.data?.cursor ?? null]);
  const [more, setMore] = useState<{ key: string; lines: UsageLine[]; cursor: string | null }>({ key: '', lines: [], cursor: null });
  const [loading, setLoading] = useState(false);
  const extra = more.key === key ? more.lines : [];
  const next = more.key === key ? more.cursor : (usage.data?.cursor ?? null);
  const loadMore = async () => {
    if (next === null) return;
    setLoading(true);
    try {
      const page = await api.call('wallet.usage.list', { ...input, cursor: next });
      setMore({ key, lines: [...extra, ...page.usage], cursor: page.cursor });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setLoading(false);
    }
  };
  return (
    <Loaded query={usage}>
      {(first) => {
        const data = { ...first, usage: [...first.usage, ...extra.filter((line) => !first.usage.some((u) => u.id === line.id))] };
        return data.usage.length === 0 ? (
          <EmptyState icon={Receipt} title={t('wallet.usage.empty')} />
        ) : (
          <div className="flex flex-col gap-2">
            <p className="text-small text-text-muted">
              {t('wallet.usage.totals', { count: data.totals.count })}{' '}
              {ourPrices && data.totals.charge ? <WalletAmount value={data.totals.charge} /> : data.totals.clientCharge ? <WalletAmount value={data.totals.clientCharge} /> : null}
            </p>
            <Table data-testid="wallet-usage" className="max-md:[&_td]:px-2 max-md:[&_th]:px-2">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('wallet.usage.when')}</TableHead>
                  {subAccountId ? null : <TableHead>{t('wallet.usage.client')}</TableHead>}
                  <TableHead>{t('wallet.usage.item')}</TableHead>
                  <TableHead>{t('wallet.usage.units')}</TableHead>
                  {ourPrices ? <TableHead>{t('wallet.usage.cost')}</TableHead> : null}
                  <TableHead>{t('wallet.usage.charged')}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {data.usage.map((u) => (
                  <TableRow key={u.id}>
                    <TableCell className="whitespace-nowrap text-text-muted">{format.dateTime(new Date(u.happenedAt))}</TableCell>
                    {subAccountId ? null : <TableCell>{names.get(u.subAccountId) ?? <span className="text-text-muted">{t('wallet.spend.removed')}</span>}</TableCell>}
                    <TableCell>
                      <span data-item={u.item}>{itemWords(u.item, t, countryName)}</span>
                      {u.direction === 'inbound' ? <Badge className="ms-2">{t('wallet.usage.inbound')}</Badge> : null}
                    </TableCell>
                    <TableCell className="font-mono">{format.number(u.units)}</TableCell>
                    {ourPrices ? (
                      <TableCell>
                        <WalletAmount value={u.charge} />
                      </TableCell>
                    ) : null}
                    <TableCell>{u.clientCharge ? <WalletAmount value={u.clientCharge} /> : <span className="text-text-muted">—</span>}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
            {next !== null ? (
              <Button variant="ghost" className="self-start" onClick={() => void loadMore()} disabled={loading} data-testid="wallet-usage-more">
                {t('wallet.usage.more')}
              </Button>
            ) : null}
          </div>
        );
      }}
    </Loaded>
  );
}

function spendMonths(now: Date) {
  const day = (d: Date) => d.toISOString().slice(0, 10);
  const y = now.getUTCFullYear();
  const m = now.getUTCMonth();
  const lastStart = new Date(Date.UTC(y, m - 1, 1));
  const lastEnd = new Date(Date.UTC(y, m, 0));
  const sameDay = new Date(Date.UTC(y, m - 1, Math.min(now.getUTCDate(), lastEnd.getUTCDate())));
  return {
    month: new Date(Date.UTC(y, m, 15, 12)),
    current: { from: day(new Date(Date.UTC(y, m, 1))), to: day(now) },
    last: { from: day(lastStart), to: day(lastEnd) },
    sameDays: { from: day(lastStart), to: day(sameDay) },
    sameDaysRange: [lastStart, sameDay] as const,
  };
}

const CHART_MONTHS = 6;

function chartMonths(now: Date) {
  const y = now.getUTCFullYear();
  const m = now.getUTCMonth();
  const months = Array.from({ length: CHART_MONTHS }, (_, i) => new Date(Date.UTC(y, m - (CHART_MONTHS - 1) + i, 1)).toISOString().slice(0, 7));
  return { months, from: `${months[0] ?? ''}-01`, to: now.toISOString().slice(0, 10) };
}

const CHART_TICK = { fill: 'var(--text-muted)', fontSize: 11 };
const CENT = 10_000;

function SpendByMonth({ since, subAccountId }: { since: string | null; subAccountId: string | null }) {
  const { t, format, prefs } = useApp();
  const [range] = useState(() => chartMonths(new Date()));
  const summary = useToolQuery('wallet.usage.summary', { from: range.from, to: range.to, by: 'month', ...(subAccountId ? { subAccountId } : {}) });
  return (
    <Card title={t('wallet.spend.months')} data-testid="wallet-spend-months">
      <Loaded query={summary}>
        {(data) => {
          const byMonth = new Map(data.rows.map((r) => [r.key, r.charge?.amountMicros ?? 0]));
          const made = since === null ? '' : since.slice(0, 7);
          const first = range.months.findIndex((month) => month >= made || (byMonth.get(month) ?? 0) !== 0);
          const shown = range.months.slice(first < 0 ? range.months.length - 1 : first);
          const short = new Intl.DateTimeFormat(prefs.dateLocale, { month: 'short', year: '2-digit', timeZone: 'UTC' });
          const series = shown.map((month) => {
            const date = new Date(`${month}-01T00:00:00Z`);
            return { month, label: format.month(date), tick: short.format(date), value: byMonth.get(month) ?? 0 };
          });
          const amount = (value: number) => format.micros(value, 'USD');
          const top = series.reduce((max, p) => Math.max(max, p.value), 0);
          const whole = roundTicks(top, 'money').map(Math.round);
          const ticks = [...new Set(whole.every((v) => v % CENT === 0) ? whole : roundTicks(Math.ceil(top / CENT), 'count').map((c) => c * CENT))];
          const width = ticks.reduce((max, v) => Math.max(max, amount(v).length), 0) * 7 + 12;
          return (
            <figure className="h-64 p-3" data-testid="wallet-spend-months-chart" data-months={series.map((p) => `${p.month}=${String(p.value)}`).join(',')}>
              <div className="h-full" aria-hidden="true">
                <ResponsiveContainer width="100%" height="100%">
                  <BarChart data={series} accessibilityLayer={false} margin={{ top: 8, right: 4, bottom: 0, left: 0 }} barCategoryGap="20%">
                    <CartesianGrid stroke="var(--border)" vertical={false} />
                    <XAxis dataKey="tick" tick={CHART_TICK} tickLine={false} axisLine={false} interval="preserveStartEnd" tickMargin={8} />
                    <YAxis tick={CHART_TICK} tickLine={false} axisLine={false} width={width} tickFormatter={amount} ticks={ticks} domain={[0, ticks.at(-1) ?? 1]} interval={0} />
                    <Tooltip cursor={{ fill: 'var(--hover)' }} isAnimationActive={false} content={({ active, label }) => {
                      const point = active && series.find((p) => p.tick === label);
                      return point ? (
                        <div className="glass flex flex-col gap-1.5 rounded-md px-3 py-2" data-testid="chart-tooltip">
                          <span className="text-small text-text-muted">{point.label}</span>
                          <span className="text-body-medium text-text tabular-nums">{amount(point.value)}</span>
                        </div>
                      ) : null;
                    }} />
                    <Bar dataKey="value" fill="var(--chart-1)" radius={[4, 4, 0, 0]} maxBarSize={24} isAnimationActive={false} />
                  </BarChart>
                </ResponsiveContainer>
              </div>
              <table className="sr-only">
                <caption>{t('wallet.spend.monthsCaption', { count: series.length })}</caption>
                <tbody>
                  {series.map((p) => <tr key={p.month}><th scope="row">{p.label}</th><td>{amount(p.value)}</td></tr>)}
                </tbody>
              </table>
            </figure>
          );
        }}
      </Loaded>
    </Card>
  );
}

const shareOf = (part: number, whole: number): number => (whole > 0 ? (part / whole) * 100 : 0);

const REMOVED = 'removed';

interface SpendRow {
  key: string;
  now: number;
  last: number;
}

function foldRemoved(current: readonly SummaryRow[], last: readonly SummaryRow[], names: ReadonlyMap<string, string> | null): { rows: SpendRow[]; removed: number } {
  const rows = new Map<string, SpendRow>();
  const gone = new Set<string>();
  const add = (r: SummaryRow, field: 'now' | 'last') => {
    const removed = names !== null && !names.has(r.key);
    if (removed) gone.add(r.key);
    const key = removed ? REMOVED : r.key;
    const row = rows.get(key) ?? { key, now: 0, last: 0 };
    row[field] = addMicros(row[field], r.charge?.amountMicros ?? 0);
    rows.set(key, row);
  };
  for (const r of current) add(r, 'now');
  for (const r of last) add(r, 'last');
  const sorted = [...rows.values()].sort((a, b) => b.now - a.now || b.last - a.last || Number(a.key === REMOVED) - Number(b.key === REMOVED));
  return { rows: sorted, removed: gone.size };
}

type SummaryRow = ToolOutput<'wallet.usage.summary'>['rows'][number];

function SpendOverview({ names, single, since, subAccountId, subAccountName }: { names: ReadonlyMap<string, string> | null; single: boolean; since: string | null; subAccountId: string | null; subAccountName: string | null }) {
  const { t, format, prefs } = useApp();
  const percent = (value: number) => {
    if (value > 0 && value < 0.1) return t('wallet.spend.lessThan', { value: format.number(0.1) });
    if (value > 99.9 && value < 100) return t('wallet.spend.moreThan', { value: format.number(99.9) });
    return format.number(Math.round(value * 10) / 10);
  };
  const [months] = useState(() => spendMonths(new Date()));
  const scope = subAccountId ? { subAccountId } : {};
  const current = useToolQuery('wallet.usage.summary', { ...months.current, ...scope, by: 'sub-account' });
  const last = useToolQuery('wallet.usage.summary', { ...months.last, ...scope, by: 'sub-account' });
  const sameDays = useToolQuery('wallet.usage.summary', { ...months.sameDays, ...scope, by: 'month' });
  const kinds = useToolQuery('wallet.usage.summary', { ...months.current, ...scope, by: 'item' });
  const total = current.data?.total?.amountMicros ?? 0;
  const before = sameDays.data?.total?.amountMicros ?? null;
  const change = before !== null && before > 0 ? ((total - before) / before) * 100 : null;
  const folded = foldRemoved(current.data?.rows ?? [], last.data?.rows ?? [], names);
  const clientRows = folded.rows;
  const top = clientRows[0];
  const nameOf = (r: SpendRow): string | null => (r.key === REMOVED ? t('wallet.spend.removedGroup', { count: folded.removed }) : (names?.get(r.key) ?? null));
  const days = new Intl.DateTimeFormat(prefs.dateLocale, { day: 'numeric', month: 'short', timeZone: 'UTC' }).formatRange(...months.sameDaysRange);
  const totalShown = amountOf(format, usd(total));
  return (
    <section className="flex flex-col gap-4" data-testid="wallet-spend" aria-label={t('wallet.spend.title')}>
      <div className={single ? 'grid grid-cols-1 gap-4 md:grid-cols-2' : 'grid grid-cols-1 gap-4 md:grid-cols-3'}>
        <div className="flex min-w-0 flex-col" title={totalShown.exact}>
          <Stat className="flex-1" label={t('wallet.spend.thisMonth')} value={totalShown.shown} hint={subAccountName === null ? format.month(months.month) : t('wallet.spend.monthOf', { name: subAccountName, month: format.month(months.month) })} loading={!current.data && !current.error} />
        </div>
        <Stat
          label={t('wallet.spend.change')}
          value={change === null ? t('wallet.spend.none') : t(change === 0 ? 'wallet.spend.percent' : change > 0 ? 'wallet.spend.up' : 'wallet.spend.down', { value: percent(Math.abs(change)) })}
          {...(change === null || change === 0 || before === null
            ? {}
            : { change: { text: format.micros(Math.abs(total - before), 'USD'), direction: change >= 0 ? ('up' as const) : ('down' as const), tone: 'neutral' as const } })}
          {...(before === null ? {} : { hint: t('wallet.spend.changeHint', { days, amount: format.micros(before, 'USD') }) })}
          loading={(!current.data && !current.error) || (!sameDays.data && !sameDays.error)}
        />
        {single ? null : (
          <Stat
            label={t('wallet.spend.top')}
            value={top && top.now > 0 && total > 0 ? (nameOf(top) ?? '…') : t('wallet.spend.none')}
            {...(top && top.now > 0 && total > 0 ? { hint: t('wallet.spend.topHint', { share: percent(shareOf(top.now, total)) }) } : {})}
            loading={!current.data && !current.error}
          />
        )}
      </div>
      <SpendByMonth since={since} subAccountId={subAccountId} />
      <div className="grid grid-cols-1 gap-4 lg:grid-cols-3">
        {single ? null : (
        <Card title={t('wallet.spend.byClient')} className="lg:col-span-2" data-testid="wallet-spend-clients">
          <Loaded query={current}>
            {() =>
              clientRows.length === 0 ? (
                <EmptyState icon={Receipt} title={t('wallet.spend.empty')} />
              ) : (
                <Table className="max-md:[&_td]:px-2 max-md:[&_th]:px-2 max-md:[&_th]:whitespace-normal">
                  <TableHeader>
                    <TableRow>
                      <TableHead>{t('wallet.spend.client')}</TableHead>
                      <TableHead>{t('wallet.spend.this')}</TableHead>
                      <TableHead>{t('wallet.spend.last')}</TableHead>
                      <TableHead>{t('wallet.spend.share')}</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {clientRows.map((r) => {
                      const share = shareOf(r.now, total);
                      const name = nameOf(r);
                      return (
                        <TableRow key={r.key} data-testid={`wallet-spend-client-${r.key === REMOVED ? REMOVED : (name ?? r.key)}`}>
                          <TableCell className="font-medium">{r.key === REMOVED ? <span className="text-text-muted">{name}</span> : (name ?? <span className="text-text-muted">{names === null ? '…' : t('wallet.spend.removed')}</span>)}</TableCell>
                          <TableCell>
                            <WalletAmount value={usd(r.now)} />
                          </TableCell>
                          <TableCell>
                            <WalletAmount value={usd(r.last)} />
                          </TableCell>
                          <TableCell>
                            <span className="flex items-center gap-2">
                              <span className="hidden h-2 w-24 shrink-0 overflow-hidden rounded-full bg-chip md:block">
                                <span className="block h-full w-(--bar) rounded-full bg-accent" style={{ '--bar': `${String(share)}%` } as CSSProperties} />
                              </span>
                              <span className="font-mono text-mono-small text-text">{t('wallet.spend.percent', { value: percent(share) })}</span>
                            </span>
                          </TableCell>
                        </TableRow>
                      );
                    })}
                  </TableBody>
                </Table>
              )
            }
          </Loaded>
        </Card>
        )}
        <Card title={t('wallet.spend.byKind')} className={single ? 'lg:col-span-3' : undefined} data-testid="wallet-spend-kinds">
          <Loaded query={kinds}>
            {(data) =>
              data.rows.length === 0 ? (
                <EmptyState icon={Receipt} title={t('wallet.spend.empty')} />
              ) : (
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>{t('wallet.spend.kind')}</TableHead>
                      <TableHead>{t('wallet.spend.this')}</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {data.rows.map((r) => (
                      <TableRow key={r.key}>
                        <TableCell>{t(`wallet.item.kind.${r.key}` as MessageKey) || t('wallet.item.kind.other')}</TableCell>
                        <TableCell>
                          <WalletAmount value={r.charge ?? usd(0)} />
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              )
            }
          </Loaded>
        </Card>
      </div>
    </section>
  );
}

function Receipts() {
  const { t, format } = useApp();
  const receipts = useToolQuery('wallet.receipts.list', { limit: 50 });
  return (
    <Loaded query={receipts}>
      {(data) =>
        data.receipts.length === 0 ? (
          <EmptyState icon={Receipt} title={t('wallet.receipts.empty')} />
        ) : (
          <Table data-testid="wallet-receipts" className="max-md:[&_td]:px-2 max-md:[&_td]:py-2 max-md:[&_th]:px-2">
            <TableHeader>
              <TableRow>
                <TableHead>{t('wallet.receipts.date')}</TableHead>
                <TableHead>{t('wallet.receipts.kind')}</TableHead>
                <TableHead>{t('wallet.amount')}</TableHead>
                <TableHead>{t('wallet.receipts.tax')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {data.receipts.map((r) => {
                // Closed statements are issued at the start of the next UTC month.
                const live = r.kind === 'statement' && r.month === r.issuedAt.slice(0, 7);
                return (
                  <TableRow key={r.id}>
                    <TableCell className="text-text-muted max-md:whitespace-normal">
                      {live ? `${t('wallet.receipts.asOf')} ` : ''}{format.dateTime(new Date(r.issuedAt))}
                    </TableCell>
                    <TableCell className="max-md:whitespace-normal">
                      {r.kind === 'statement' ? t('wallet.receipts.statement', { month: r.month ?? '' }) : r.kind === 'topup' ? t('wallet.receipts.topUp') : t('wallet.receipts.clientTopUp')}
                    </TableCell>
                    <TableCell>
                      <WalletAmount value={r.amount} />
                    </TableCell>
                    <TableCell>
                      <WalletAmount value={r.tax} />
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        )
      }
    </Loaded>
  );
}

const CLIENTS_PER_PAGE = 10;

function UsageBusinessPicker({ value, names, onChange, disabled }: { value: string; names: ReadonlyMap<string, string>; onChange: (id: string) => void; disabled: boolean }) {
  const { t } = useApp();
  const [query, setQuery] = useState('');
  const [page, setPage] = useState(1);
  const filter = fold(query.trim());
  const options = useMemo(() => [
    { id: 'all', label: t('wallet.usage.allClients') },
    ...Array.from(names, ([id, label]) => ({ id, label })).sort((a, b) => a.label.localeCompare(b.label) || a.id.localeCompare(b.id)),
  ], [names, t]);
  const matches = options.filter(option => !filter || fold(option.label).includes(filter));
  const shownPage = Math.min(page, Math.max(1, Math.ceil(matches.length / CLIENTS_PER_PAGE)));
  const offset = (shownPage - 1) * CLIENTS_PER_PAGE;
  const selected = value === 'all' ? t('wallet.usage.allClients') : names.get(value) ?? t('wallet.spend.removed');
  return (
    <Combobox
      className="w-44 max-w-full sm:w-64"
      options={matches.slice(offset, offset + CLIENTS_PER_PAGE)}
      value={value}
      valueLabel={selected}
      disabled={disabled}
      onValueChange={id => onChange(id ?? 'all')}
      onQueryChange={q => { setQuery(q); setPage(1); }}
      text={{ label: t('wallet.usage.client'), placeholder: t('wallet.usage.allClients'), search: t('agency.clients.search'), empty: t('agency.clients.noMatch') }}
      testId="wallet-usage-business"
      footer={<Pager page={shownPage} nextCursor={offset + CLIENTS_PER_PAGE < matches.length ? String(shownPage + 1) : null}
        onNext={() => setPage(shownPage + 1)} onPrevious={() => setPage(shownPage - 1)} testId="wallet-usage-business-pages" />}
    />
  );
}

const NAMED = 3;

function NoWalletAccess() {
  const { t, format } = useApp();
  const people = useToolQuery('wallet.topups.people', {});
  const found = people.data?.people ?? [];
  const named = found.slice(0, NAMED).map((p) => t('wallet.access.person', { name: p.name, role: p.role }));
  const rest = found.length - named.length;
  const listed = format.list(rest > 0 ? [...named, t('wallet.access.others', { count: rest })] : named);
  return (
    <div className="flex flex-col" data-testid="wallet">
      <PageHeader title={t('wallet.title')} />
      <div className="px-4 py-4 md:px-6">
        {people.data === undefined && !people.error ? (
          <SkeletonRows rows={1} />
        ) : (
          <Notice
            tone="info"
            title={found.length > 0 ? t(people.data?.wallet === 'sub-account' ? 'wallet.access.whoHere' : 'wallet.access.who', { people: listed }) : t('wallet.access.title')}
            {...(found.length > 0 ? {} : { description: people.data?.wallet === 'sub-account' ? t('wallet.access.nobodyHere') : t('wallet.access.nobody') })}
            data-testid="wallet-no-access"
          />
        )}
      </div>
    </div>
  );
}

function WalletAccess({ children }: { children: ReactNode }) {
  const boot = useBoot();
  return (
    <Loaded query={boot}>
      {({ may }) => may.includes('wallet.get') ? children : <NoWalletAccess />}
    </Loaded>
  );
}

export function AccountWalletPage({ focus = null }: { focus?: string | null }) {
  return <WalletAccess><AccountWalletContent focus={focus} /></WalletAccess>;
}

function AccountWalletContent({ focus }: { focus: string | null }) {
  const { allowed } = useAllowed(['wallet.topups.create', 'billing.payment-methods.set', 'rebilling.get', 'billing.get']);
  const mayTopUp = allowed?.has('wallet.topups.create') === true;
  const billing = useToolQuery('billing.get', allowed?.has('billing.get') === true ? {} : null);
  const mayAddCard = allowed?.has('billing.payment-methods.set') === true;
  const canTopUp = mayTopUp && billing.data?.enabled === true;
  const needsCard = billing.data?.card === null;
  const savedCard = useRef(false);
  const { t, format } = useApp();
  const search: WalletSearch = useSearch({ strict: false });
  const boot = useBoot();
  const wallet = useToolQuery('wallet.get', {});
  const [clientSearch, setClientSearch] = useState('');
  const filter = fold(clientSearch.trim());
  const directory = boot.data?.may.includes('clients.list') ? boot.data.session.subAccounts : undefined;
  const active = useMemo(() => [...(directory ?? [])].sort((a, b) => Number(b.id === focus) - Number(a.id === focus) || a.name.localeCompare(b.name) || a.id.localeCompare(b.id)), [directory, focus]);
  const matches = active.filter(client => !filter || fold(client.name).includes(filter));
  const pages = useCursorPages(JSON.stringify([focus, filter, active.length]));
  const offset = Number(pages.cursor ?? 0);
  const [topUp, setTopUp] = useState(Boolean(search.topUp));
  const [autoOpen, setAutoOpen] = useState(false);
  const [alertOpen, setAlertOpen] = useState(false);
  const [caps, setCaps] = useState<{ cap: Cap; name: string } | null>(null);
  const [usageFor, setUsageFor] = useState<string>(focus ?? 'all');
  const api = useApi();
  const toast = useToast();
  const topUpIntent = useIntent();
  const [exporting, setExporting] = useState(false);
  const exportUsage = async () => {
    setExporting(true);
    try {
      const { data } = await api.change('wallet.usage.export', { released: false, ...(usageFor === 'all' ? {} : { subAccountId: usageFor }) });
      saveBlob(new Blob([data.csv], { type: 'text/csv' }), data.fileName);
      toast({ message: t('wallet.usage.exported', { count: format.number(data.count) }) });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setExporting(false);
    }
  };
  const trashed = useToolQuery('clients.trash.names', directory ? {} : null);
  const view = wallet.data?.account ?? null;
  const names = useMemo(() => new Map([...(view?.slices ?? []).map((s) => ({ id: s.subAccountId, name: s.name })), ...(trashed.data?.clients ?? []), ...active].map(c => [c.id, c.name])), [view?.slices, trashed.data, active]);
  const slices = useMemo(() => new Map(view?.slices.map(slice => [slice.subAccountId, slice.available])), [view?.slices]);
  const single = boot.data?.session.account.kind === 'single-business';
  const scoped = focus !== null && !single;
  const namesReady = directory === undefined ? view !== null : trashed.data !== undefined || Boolean(trashed.error);
  const shownClients = scoped ? active.filter((c) => c.id === focus) : matches.slice(offset, offset + CLIENTS_PER_PAGE);
  const balance = (money: Money) => amountOf(format, money);
  const planKnown = allowed?.has('billing.get') === true ? billing.data !== undefined : allowed !== undefined;
  const rebills = boot.data !== undefined && !single && planKnown && allowed?.has('rebilling.get') === true && billing.data?.plan?.rebilling !== false;

  return (
    <div className="flex flex-col" data-testid="wallet">
      <PageHeader
        title={t('wallet.title')}
        actions={
          view && canTopUp && (!needsCard || mayAddCard) ? (
            <Button variant="primary" onClick={() => setTopUp(true)} data-testid="top-up-open">
              <Icon icon={Plus} size="sm" />
              {t('wallet.topUp.title')}
            </Button>
          ) : undefined
        }
      />
      <div className="flex flex-col gap-4 px-4 py-4 md:px-6 md:pb-8">
        {((billing.data?.enabled === false && search.topUp) || (canTopUp && needsCard && !mayAddCard)) ? <Notice tone="info" title={t('wallet.topUp.unavailable')} data-testid="wallet-top-up-unavailable" /> : null}
        <Loaded query={wallet} rows={4}>
          {(data) =>
            !data.account ? (
              <EmptyState icon={Wallet} title={t('wallet.noAccess')} />
            ) : (
              <>
                {data.account.paused ? <Notice tone="danger" title={t('wallet.paused')} description={t('wallet.pausedDescription')} /> : null}
                <WaitingTopUps
                  waiting={data.account.topUpsWaiting}
                  canTopUp={canTopUp}
                  check={(id) => api.change('wallet.topups.check', { id }).then((r) => r.data)}
                  intent={topUpIntent}
                  refresh={['wallet.get', 'wallet.receipts.list', 'needs-attention.list']}
                />
                <SpendOverview names={namesReady ? names : null} single={single || scoped} since={boot.data?.session.account.createdAt ?? null} subAccountId={scoped ? focus : null} subAccountName={scoped ? (names.get(focus) ?? '…') : null} />
                <div className="grid grid-cols-1 gap-4 md:grid-cols-3">
                  <Card title={scoped ? t('wallet.balance.account') : t('wallet.balance')} data-testid="wallet-balance">
                    <div className="flex flex-col gap-1 p-4">
                      <span className="font-mono text-title-lg text-text" data-testid="wallet-balance-amount" title={balance(data.account.balance).exact}>
                        {balance(data.account.balance).shown}
                      </span>
                      {data.account.reserved.amountMicros > 0 ? (
                        <span className="text-small text-text-muted">
                          {t('wallet.reservedNote', { reserved: balance(data.account.reserved).shown })}
                        </span>
                      ) : null}
                      {data.account.owed && data.account.owed.amountMicros > 0 ? (
                        <span className="text-small text-danger" data-testid="wallet-owed">
                          {t('wallet.owedNote', { owed: balance(data.account.owed).shown })}
                        </span>
                      ) : null}
                      {data.account.promotional.unspent.amountMicros > 0 ? (
                        <span className="text-small text-text-muted">{t('wallet.promotional', { amount: balance(data.account.promotional.unspent).shown })}</span>
                      ) : null}
                    </div>
                  </Card>
                  <Card
                    title={t('wallet.autoRecharge.title')}
                    actions={
                      <Button size="sm" variant="ghost" onClick={() => setAutoOpen(true)} data-testid="auto-recharge-open">
                        {t('wallet.edit')}
                      </Button>
                    }
                  >
                    <div className="flex flex-col gap-1 p-4 text-body">
                      {data.account.autoRecharge?.on ? (
                        <>
                          <span className="text-text">
                            {t('wallet.autoRecharge.summary', {
                              amount: format.micros(data.account.autoRecharge.amount.amountMicros, 'USD'),
                              threshold: format.micros(data.account.autoRecharge.threshold.amountMicros, 'USD'),
                            })}
                          </span>
                          <span className="text-small text-text-muted">
                            {t('wallet.autoRecharge.used', {
                              used: format.micros(data.account.autoRecharge.usedThisMonth.amountMicros, 'USD'),
                              limit: format.micros(data.account.autoRecharge.monthlyLimit.amountMicros, 'USD'),
                            })}
                          </span>
                          {data.account.autoRecharge.stoppedReason ? <span className="text-small text-danger">{data.account.autoRecharge.stoppedReason}</span> : null}
                        </>
                      ) : (
                        <span className="text-text-muted">{t('wallet.autoRecharge.offNote')}</span>
                      )}
                    </div>
                  </Card>
                  <Card
                    title={t('wallet.alert.title')}
                    actions={
                      <Button size="sm" variant="ghost" onClick={() => setAlertOpen(true)} data-testid="wallet-alert-open">
                        {t('wallet.edit')}
                      </Button>
                    }
                  >
                    <div className="flex flex-col gap-1 p-4 text-body">
                      {data.account.alertLevel ? (
                        <span className="text-text">{t('wallet.alert.summary', { level: format.micros(data.account.alertLevel.amountMicros, 'USD') })}</span>
                      ) : (
                        <span className="text-text-muted">{t('wallet.alert.none')}</span>
                      )}
                    </div>
                  </Card>
                </div>
                {billing.data?.enabled && mayAddCard ? (
                  <BillingCardDialog
                    open={topUp && needsCard}
                    billing={billing.data}
                    onSaved={() => { savedCard.current = true; }}
                    onClose={() => {
                      if (!savedCard.current) setTopUp(false);
                      savedCard.current = false;
                    }}
                  />
                ) : null}
                <TopUpDialog open={topUp && canTopUp && !needsCard} onClose={() => setTopUp(false)} wallet={data.account} back={search.back} intent={topUpIntent} />
                <AutoRechargeDialog key={autoOpen ? 'open' : 'closed'} open={autoOpen} onClose={() => setAutoOpen(false)} current={data.account.autoRecharge} />
                <AlertDialog key={alertOpen ? 'a' : 'b'} open={alertOpen} onClose={() => setAlertOpen(false)} level={data.account.alertLevel ?? null} />
              </>
            )
          }
        </Loaded>

        {view ? <HeldCard subAccountId={focus} names={names} ourPrices /> : null}
        <Card data-flat className="-mx-4" title={scoped ? t('wallet.tab.clients.here') : t('wallet.tab.clients')} data-testid="wallet-section-clients">
          <Loaded query={boot}>
            {() => <>
              {!scoped && (active.length > CLIENTS_PER_PAGE || clientSearch) ? <Input className="m-3 w-auto" aria-label={t('agency.clients.search')} placeholder={t('agency.clients.search')} value={clientSearch} onChange={e => setClientSearch(e.target.value)} data-testid="wallet-client-search" /> : null}
              {active.length === 0 ? (
                <EmptyState icon={CreditCard} title={t('wallet.clients.empty')} />
              ) : matches.length === 0 ? <EmptyState icon={CreditCard} title={t('agency.clients.noMatch')} /> : (
                <Table data-testid="client-wallets">
                  <TableHeader>
                    <TableRow>
                      <TableHead>{t('wallet.clients.name')}</TableHead>
                      <TableHead>{t('wallet.clients.slice')}</TableHead>
                      <TableHead>{t('wallet.clients.today')}</TableHead>
                      <TableHead>{t('wallet.caps.daily')}</TableHead>
                      <TableHead>{t('wallet.caps.monthly')}</TableHead>
                      {rebills ? <TableHead>{t('wallet.clients.own')}</TableHead> : null}
                      <TableHead className="text-end">
                        <span className="sr-only">{t('wallet.caps.edit')}</span>
                      </TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {shownClients.map((c) => (
                        <ClientWalletRow
                          key={c.id}
                          id={c.id}
                          name={c.name}
                          focused={c.id === focus}
                          rebills={rebills}
                          slice={slices.get(c.id) ?? null}
                          onCaps={(cap, name) => setCaps({ cap, name })}
                        />
                      ))}
                  </TableBody>
                </Table>
              )}
              {scoped ? null : <Pager page={pages.page} nextCursor={offset + CLIENTS_PER_PAGE < matches.length ? String(offset + CLIENTS_PER_PAGE) : null} onNext={pages.next} onPrevious={pages.previous} testId="wallet-client" />}
            </>}
          </Loaded>
        </Card>
        <Card
          data-flat
          className="-mx-4 max-sm:[&>header]:flex-wrap max-sm:[&>header]:py-2"
          title={t('wallet.tab.usage')}
          data-testid="wallet-section-usage"
          actions={
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              <Button variant="secondary" onClick={() => void exportUsage()} disabled={exporting} data-testid="wallet-usage-export">
                <Icon icon={Download} size="sm" />
                {t('wallet.usage.export')}
              </Button>
              {scoped ? null : <UsageBusinessPicker value={usageFor} names={names} onChange={setUsageFor} disabled={wallet.loading} />}
            </div>
          }
        >
          <div className="px-3 pt-2 pb-3">
            <UsageTable subAccountId={usageFor === 'all' ? null : usageFor} names={names} ourPrices />
          </div>
        </Card>
        <Card data-flat className="-mx-4" title={scoped ? t('wallet.tab.receipts.account') : t('wallet.tab.receipts')} data-testid="wallet-section-receipts">
          <Receipts />
        </Card>
      </div>
      <CapsDialog cap={caps?.cap ?? null} name={caps?.name ?? ''} onClose={() => setCaps(null)} />
    </div>
  );
}

function TopUpCardOnFile({ subAccountId, current, canSet, forTopUp, cancelTopUp }: {
  subAccountId: string;
  current: Query<ToolOutput<'wallet.billing-card.get'>>;
  canSet: boolean;
  forTopUp: boolean;
  cancelTopUp: () => void;
}) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [editing, setEditing] = useState(false);
  const saved = useRef(false);
  const open = editing || (forTopUp && canSet);
  const fields = useToolQuery('payments.card-fields.get', open ? { subAccountId } : null);
  const step = useCardStep(open, { fieldsUrl: fields.data ? fields.data.url : fields.error ? null : undefined });
  if (current.error?.code === 'forbidden') return null;
  const card = current.data?.card ?? null;
  return (
    <Card
      title={t('wallet.billingCard.title')}
      actions={
        canSet ? (
          <Button size="sm" variant="ghost" onClick={() => setEditing(true)} data-testid="wallet-billing-card-open">
            {card ? t('account.billing.card.replace') : t('account.billing.card.add')}
          </Button>
        ) : undefined
      }
      data-testid="wallet-billing-card"
    >
      <div className="flex flex-col gap-1 p-4 text-body">
        {current.data ? (
          card ? (
            <span data-testid="wallet-billing-card-number">
              {t('account.billing.card.number', { brand: card.brand.charAt(0).toUpperCase() + card.brand.slice(1), last4: card.last4, expiry: `${String(card.expMonth).padStart(2, '0')}/${String(card.expYear).slice(-2)}` })}
            </span>
          ) : (
            <span className="text-text-muted">{t('account.billing.card.none')}</span>
          )
        ) : (
          <SkeletonRows rows={1} />
        )}
      </div>
      <FormDialog
        open={open}
        onClose={() => {
          setEditing(false);
          if (forTopUp && !saved.current) cancelTopUp();
          saved.current = false;
        }}
        testId="wallet-billing-card-dialog"
        title={card ? t('account.billing.card.replace') : t('account.billing.card.add')}
        submit={t('account.billing.card.save')}
        disabled={!step.fieldsUrl || step.check !== null}
        fields={['token']}
        onSubmit={async () => {
          try {
            const data = await step.withCard((token, operationId) => api.change('wallet.billing-card.set', { subAccountId, token }, { operationId }).then((r) => r.data));
            saved.current = data.card !== null;
            api.cache.invalidate('wallet.billing-card.get');
            api.cache.set(ReadCache.key('wallet.billing-card.get', { subAccountId }), data);
            toast({ message: data.card ? t('account.billing.card.saved', { card: `${data.card.brand} •••• ${data.card.last4}` }) : t('account.billing.card.savedPlain') });
            return null;
          } catch (caught) {
            return errorOf(caught);
          }
        }}
      >
        {(error) => (
          <>
            <CardFields step={step} />
            {error?.fieldMessage('token') ? <p className="text-small text-danger">{error.fieldMessage('token')}</p> : null}
            <p className="text-small text-text-muted">{t('account.billing.card.never')}</p>
          </>
        )}
      </FormDialog>
    </Card>
  );
}

function ClientWalletPage({ subAccountId }: { subAccountId: string }) {
  const { allowed } = useAllowed(['wallet.client-topups.create', 'wallet.billing-card.set']);
  const canTopUp = allowed?.has('wallet.client-topups.create') === true;
  const { t, format } = useApp();
  const api = useApi();
  const navigate = useNavigate();
  const wallet = useToolQuery('wallet.get', {});
  const search: WalletSearch = useSearch({ strict: false });
  const [open, setOpen] = useState(Boolean(search.topUp));
  const [amount, setAmount] = useState<number | null>(50_000_000);
  const topUpIntent = useIntent();
  const [another, setAnother] = useState(false);
  useEffect(() => {
    if (open && topUpIntent.pending() === null) setAnother(false);
  }, [open, topUpIntent]);
  const [notice, setNotice] = useState<string | null>(null);
  const own = wallet.data?.subAccountWallet ?? null;
  const waiting = own?.topUpsWaiting ?? [];
  const card = useToolQuery('wallet.billing-card.get', own ? { subAccountId } : null);
  const canSetCard = allowed?.has('wallet.billing-card.set') === true;
  const needsCard = card.data?.card === null;
  const canFund = canTopUp && (card.data !== undefined || card.error?.code === 'forbidden') && (!needsCard || canSetCard);
  const currency = own?.available.currency ?? 'USD';
  const topUpOpen = open && own !== null && canFund && !needsCard;
  useEffect(() => {
    if (topUpOpen) track('wallet-top-up.opened', { wallet: 'sub-account' });
  }, [topUpOpen]);
  return (
    <div className="flex flex-col" data-testid="wallet">
      <PageHeader
        title={t('wallet.title')}
        actions={
          own && canFund ? (
            <Button variant="primary" onClick={() => setOpen(true)} data-testid="top-up-open">
              <Icon icon={Plus} size="sm" />
              {t('wallet.topUp.title')}
            </Button>
          ) : undefined
        }
      />
      <div className="flex flex-col gap-4 px-4 pt-4 pb-8 md:px-6">
        {notice ? <Notice tone="success" title={notice} /> : null}
        <Loaded query={wallet}>
          {() =>
            own ? (
              <Card title={t('wallet.balance')} data-testid="wallet-balance">
                <div className="flex flex-col gap-1 p-4">
                  <span className="font-mono text-title-lg text-text" data-testid="wallet-balance-amount" title={amountOf(format, own.available).exact}>
                    {format.micros(own.available.amountMicros, own.available.currency)}
                  </span>
                  {own.reserved.amountMicros > 0 ? <span className="text-small text-text-muted">{t('wallet.reservedNote', { reserved: format.micros(own.reserved.amountMicros, own.reserved.currency) })}</span> : null}
                  {own.paused ? <Notice tone="danger" title={t('wallet.clientPaused')} /> : null}
                </div>
              </Card>
            ) : (
              <EmptyState icon={Wallet} title={t('wallet.agencyPays')} />
            )
          }
        </Loaded>
        <WaitingTopUps
          waiting={waiting}
          canTopUp={canTopUp}
          check={(id) => api.change('wallet.client-topups.check', { id }).then((r) => r.data)}
          intent={topUpIntent}
          refresh={['wallet.get', 'wallet.usage.list']}
        />
        {own ? <TopUpCardOnFile subAccountId={subAccountId} current={card} canSet={canSetCard} forTopUp={open && needsCard && canFund} cancelTopUp={() => setOpen(false)} /> : null}
        {own ? <HeldCard subAccountId={null} names={new Map()} ourPrices={false} /> : null}
        {wallet.error?.code === 'forbidden' ? null : (
          <Card data-flat className="-mx-4" title={t('wallet.tab.usage')}>
            <div className="px-3 pb-3">
              <UsageTable subAccountId={subAccountId} names={new Map()} ourPrices={false} />
            </div>
          </Card>
        )}
      </div>
      <FormDialog
        open={topUpOpen}
        onClose={() => setOpen(false)}
        testId="client-top-up"
        title={t('wallet.topUp.title')}
        submit={amount ? t('wallet.topUp.submit', { amount: format.micros(amount, currency) }) : t('wallet.topUp.title')}
        disabled={!amount}
        fields={['amount']}
        onSubmit={async () => {
          if (!amount) return null;
          const sent = topUpTry(topUpIntent, { subAccountId, amount: { amountMicros: amount, currency }, ...(another ? { another: true } : {}) });
          try {
            await api.change('wallet.client-topups.create', sent.input, { operationId: sent.operationId });
            track('wallet-top-up.completed', { wallet: 'sub-account' });
            topUpIntent.after();
            setAnother(false);
            api.cache.invalidate('wallet.get', 'wallet.usage.list');
            setNotice(t('wallet.topUp.done', { amount: format.micros(amount, currency) }));
            if (search.back !== undefined) void navigate({ href: search.back });
            return null;
          } catch (caught) {
            const error = errorOf(caught);
            const kept = keptTry(error, sent.changedFrom, setAmount, (was) => t('wallet.topUp.changed', { amount: format.micros(was.amountMicros, was.currency) }));
            if (kept !== null) return kept;
            topUpIntent.after(error);
            if (error.code === 'operation_in_progress') api.cache.invalidate('wallet.get');
            return error;
          }
        }}
      >
        {(error) => (
          <>
            <FieldRow label={t('wallet.amount')} htmlFor="client-top-up-amount" error={error?.fieldMessage('amount') ?? null}>
              <MoneyInput id="client-top-up-amount" value={amount} onChange={setAmount} currency={currency} />
            </FieldRow>
            {another || waiting.length > 0 || error?.code === 'operation_in_progress' ? (
              <label className="flex items-center gap-2 text-body text-text">
                <Checkbox id="client-top-up-another" checked={another} onCheckedChange={(on) => setAnother(on === true)} data-testid="client-top-up-another" />
                {t('wallet.topUp.anotherWaiting')}
              </label>
            ) : null}
            <p className="text-small text-text-muted">{t('wallet.topUp.final')}</p>
          </>
        )}
      </FormDialog>
    </div>
  );
}
