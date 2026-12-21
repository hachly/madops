// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, FieldRow, Icon, Input, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { Banknote, BellRing, Percent, Plus, Truck } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsList, SettingsSection, SettingsToggle } from '../../settings/section.tsx';
import { CountriesPicker, CountryPicker, useCountryName } from '../../shared/country-picker.tsx';
import { MoneyInput } from '../../shared/money-input.tsx';
import { ReadState, useMoney } from '../common.tsx';
import { useSubAccountCurrency } from './commerce-data.ts';
import { CurrencyWait } from './invoice-preview.tsx';
import { InvoiceSettingsCards } from './invoice-settings.tsx';
import { PAYMENT_READS, type PaymentSettings, type ShippingRate, type TaxRate } from './types.ts';

const bpsOf = (text: string): number | null => {
  const value = Number(text.trim().replace(',', '.'));
  return text.trim() === '' || !Number.isFinite(value) ? null : Math.round(value * 100);
};

const daysOf = (text: string): number[] | null => {
  const parts = text.split(/[\s,]+/).filter(Boolean);
  return parts.every((p) => /^-?\d+$/.test(p)) ? parts.map(Number) : null;
};

function SwitchRow({ id, label, description, checked, onChange, disabled }: { id: string; label: string; description?: string; checked: boolean; onChange: (value: boolean) => void; disabled: boolean }) {
  return <SettingsToggle htmlFor={id} label={label} {...(description ? { hint: description } : {})} control={<Switch id={id} checked={checked} onCheckedChange={onChange} disabled={disabled} data-testid={id} />} />;
}

function FormDialog({ open, title, onClose, onSubmit, error, busy, ready, submit, testId, children }: {
  open: boolean;
  title: string;
  onClose: () => void;
  onSubmit: () => void;
  error: ToolCallError | null;
  busy: boolean;
  ready: boolean;
  submit: string;
  testId: string;
  children: ReactNode;
}) {
  const { t } = useApp();
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={title} closeLabel={t('shell.close')} data-testid={testId}>
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            onSubmit();
          }}
        >
          {error ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.message} /> : null}
          {children}
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={busy || !ready} data-testid={`${testId}-submit`}>
              {submit}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function useForm(onClose: () => void) {
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const run = async (save: (onError: (e: ToolCallError) => boolean) => Promise<{ ok: boolean }>) => {
    setBusy(true);
    setError(null);
    const result = await save((e) => {
      setError(e);
      return true;
    });
    setBusy(false);
    if (result.ok) onClose();
  };
  return { error, busy, run, clear: () => setError(null) };
}

export function TaxesSection() {
  const { t, format } = useApp();
  const countryName = useCountryName();
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const settings = useToolQuery('payments.settings.get', {});
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<TaxRate | null>(null);
  const readOnly = refused !== null;
  const set = (input: object, done: MessageKey) => void change({ tool: 'payments.settings.update', input, manage: true, done: () => t(done), refresh: PAYMENT_READS });
  return (
    <SettingsSection width="form" data-testid="payment-taxes">
      <SectionHeader
        title={t('settings.section.payment-taxes')}
        actions={
          <Button variant="primary" disabled={readOnly} onClick={() => setAdding(true)} data-testid="tax-add">
            <Icon icon={Plus} size="sm" />
            {t('money.tax.add')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      <ReadState query={settings} empty={() => false} icon={Percent} emptyTitle={t('money.tax.empty')} testId="payment-taxes">
        {(d) => (
          <>
            <SettingsCard title={t('money.tax.howTitle')}>
              <SettingsCardBody>
                <SwitchRow
                  id="tax-prices-include"
                  label={t('money.tax.pricesInclude')}
                  checked={d.pricesIncludeTax}
                  disabled={readOnly}
                  onChange={(v) => set({ pricesIncludeTax: v }, 'money.tax.saved')}
                />
                <SwitchRow
                  id="tax-automatic"
                  label={t('money.tax.automatic')}
                  checked={d.automaticTax}
                  disabled={readOnly}
                  onChange={(v) => set({ automaticTax: v }, 'money.tax.saved')}
                />
              </SettingsCardBody>
            </SettingsCard>
            {d.taxRates.length === 0 ? null : (
              <SettingsCard title={t('money.tax.rates')}>
                <Table data-testid="tax-rates">
                  <TableHeader>
                    <TableRow>
                      <TableHead className="ps-6">{t('money.tax.label')}</TableHead>
                      <TableHead>{t('money.tax.rate')}</TableHead>
                      <TableHead>{t('money.tax.region')}</TableHead>
                      <TableHead>{t('money.coupon.appliesTo')}</TableHead>
                      <TableHead className="w-28 pe-6">
                        <span className="sr-only">{t('money.payments.actions')}</span>
                      </TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {d.taxRates.map((r) => (
                      <TableRow key={r.id} data-testid={`tax-row-${r.label}`}>
                        <TableCell className="ps-6">{r.label}</TableCell>
                        <TableCell>
                          <Mono>{t('money.coupon.percentValue', { value: format.number(r.rateBps / 100) })}</Mono>
                        </TableCell>
                        <TableCell>{r.region ? [r.region.city, r.region.region, countryName(r.region.country)].filter(Boolean).join(', ') : t('money.tax.everywhere')}</TableCell>
                        <TableCell>{r.productIds.length === 0 ? t('money.coupon.allProducts') : t('money.coupon.someProducts', { count: format.number(r.productIds.length) })}</TableCell>
                        <TableCell className="pe-6 text-end">
                          <Button size="sm" variant="ghost" disabled={readOnly} onClick={() => setEditing(r)} data-testid="tax-edit">
                            {t('money.tax.changeRate')}
                          </Button>
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </SettingsCard>
            )}
          </>
        )}
      </ReadState>
      <TaxDialog open={adding} rate={null} onClose={() => setAdding(false)} />
      <TaxDialog open={editing !== null} rate={editing} onClose={() => setEditing(null)} />
    </SettingsSection>
  );
}

function TaxDialog({ open, rate, onClose }: { open: boolean; rate: TaxRate | null; onClose: () => void }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const [seen, setSeen] = useState<string | null>(null);
  const [label, setLabel] = useState('');
  const [percent, setPercent] = useState('');
  const [country, setCountry] = useState('');
  const form = useForm(onClose);
  const stamp = open ? (rate?.id ?? 'new') : null;
  if (stamp !== seen) {
    setSeen(stamp);
    setLabel(rate?.label ?? '');
    setPercent(rate ? format.number(rate.rateBps / 100) : '');
    setCountry(rate?.region?.country ?? '');
    form.clear();
  }
  const bps = bpsOf(percent);
  const save = () => {
    if (bps === null) return;
    void form.run((onError) =>
      rate
        ? change({ tool: 'payments.settings.update', input: { taxRates: [{ id: rate.id, rateBps: bps }] }, manage: true, done: () => t('money.tax.saved'), refresh: PAYMENT_READS, onError })
        : change({
            tool: 'payments.taxes.create',
            input: { label: label.trim(), rateBps: bps, ...(country ? { region: { country } } : {}) },
            manage: true,
            done: (r: TaxRate) => t('money.tax.made', { label: r.label }),
            refresh: PAYMENT_READS,
            onError,
          }),
    );
  };
  return (
    <FormDialog
      open={open}
      title={rate ? t('money.tax.changeTitle', { label: rate.label }) : t('money.tax.add')}
      onClose={onClose}
      onSubmit={save}
      error={form.error}
      busy={form.busy}
      ready={bps !== null && (rate !== null || label.trim() !== '')}
      submit={rate ? t('money.product.save') : t('money.tax.create')}
      testId="tax-dialog"
    >
      {rate ? null : (
        <FieldRow label={t('money.tax.label')} htmlFor="tax-label">
          <Input id="tax-label" autoFocus value={label} onChange={(e) => setLabel(e.target.value)} data-testid="tax-label" />
        </FieldRow>
      )}
      <FieldRow label={t('money.tax.ratePercent')} htmlFor="tax-rate">
        <Input id="tax-rate" inputMode="decimal" value={percent} onChange={(e) => setPercent(e.target.value)} data-testid="tax-rate" />
      </FieldRow>
      {rate ? null : (
        <FieldRow label={t('money.tax.country')} htmlFor="tax-country">
          <CountryPicker id="tax-country" testId="tax-country" value={country} onChange={setCountry} empty={t('money.tax.everywhere')} />
        </FieldRow>
      )}
    </FormDialog>
  );
}

const SHIPPING_KINDS = ['flat', 'weight', 'total', 'pickup'] as const;

export function ShippingSection() {
  const { t, format } = useApp();
  const countryName = useCountryName();
  const money = useMoney();
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const list = useToolQuery('payments.shipping.list', { limit: 200 });
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<ShippingRate | null>(null);
  const readOnly = refused !== null;
  const turn = (r: ShippingRate, active: boolean) =>
    void change({ tool: 'payments.shipping.update', input: { id: r.id, active }, manage: true, done: () => t(active ? 'money.shipping.turnedOn' : 'money.shipping.turnedOff', { label: r.label }), refresh: PAYMENT_READS });
  return (
    <SettingsSection data-testid="payment-shipping">
      <SectionHeader
        title={t('settings.section.payment-shipping')}
        actions={
          <Button variant="primary" disabled={readOnly} onClick={() => setAdding(true)} data-testid="shipping-add">
            <Icon icon={Plus} size="sm" />
            {t('money.shipping.add')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      <SettingsList>
      <ReadState query={list} empty={(d) => d.shippingRates.length === 0} icon={Truck} emptyTitle={t('money.shipping.empty')} testId="shipping-rates">
        {(d) => (
            <Table data-testid="shipping-rates-table">
              <TableHeader>
                <TableRow>
                  <TableHead>{t('money.tax.label')}</TableHead>
                  <TableHead>{t('money.shipping.countries')}</TableHead>
                  <TableHead>{t('money.shipping.kind')}</TableHead>
                  <TableHead className="text-end">{t('money.shipping.amount')}</TableHead>
                  <TableHead className="text-end">{t('money.shipping.freeAbove')}</TableHead>
                  <TableHead className="w-20">{t('money.coupon.active')}</TableHead>
                  <TableHead className="w-20">
                    <span className="sr-only">{t('money.payments.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {d.shippingRates.map((r) => (
                  <TableRow key={r.id} data-testid={`shipping-row-${r.label}`}>
                    <TableCell>{r.label}</TableCell>
                    <TableCell>{r.countries.length === 0 ? t('money.tax.everywhere') : format.list(r.countries.map(countryName))}</TableCell>
                    <TableCell>
                      <Badge tone="neutral">{t(`money.shipping.kind.${r.kind}` as MessageKey)}</Badge>
                    </TableCell>
                    <TableCell className="text-end">
                      <Mono>{money(r.amount)}</Mono>
                    </TableCell>
                    <TableCell className="text-end">
                      <Mono>{money(r.freeAbove)}</Mono>
                    </TableCell>
                    <TableCell>
                      <Switch checked={r.active} disabled={readOnly} onCheckedChange={(v) => turn(r, v)} aria-label={t('money.shipping.activeFor', { label: r.label })} data-testid="shipping-active" />
                    </TableCell>
                    <TableCell className="text-end">
                      <Button size="sm" variant="ghost" disabled={readOnly} onClick={() => setEditing(r)} data-testid="shipping-edit">
                        {t('money.product.edit')}
                      </Button>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
        )}
      </ReadState>
      </SettingsList>
      <ShippingDialog open={adding} rate={null} onClose={() => setAdding(false)} />
      <ShippingDialog open={editing !== null} rate={editing} onClose={() => setEditing(null)} />
    </SettingsSection>
  );
}

function ShippingDialog({ open, rate, onClose }: { open: boolean; rate: ShippingRate | null; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [seen, setSeen] = useState<string | null>(null);
  const [label, setLabel] = useState('');
  const [countries, setCountries] = useState<string[]>([]);
  const [kind, setKind] = useState<(typeof SHIPPING_KINDS)[number]>('flat');
  const [amount, setAmount] = useState<number | null>(null);
  const [freeAbove, setFreeAbove] = useState<number | null>(null);
  const form = useForm(onClose);
  const stamp = open ? (rate?.id ?? 'new') : null;
  if (stamp !== seen) {
    setSeen(stamp);
    setLabel(rate?.label ?? '');
    setCountries(rate?.countries ?? []);
    setKind(rate?.kind ?? 'flat');
    setAmount(rate?.amount?.amountMicros ?? null);
    setFreeAbove(rate?.freeAbove?.amountMicros ?? null);
    form.clear();
  }
  const place = useSubAccountCurrency();
  const currency = rate?.amount?.currency ?? rate?.freeAbove?.currency ?? place.currency;
  const save = () => {
    if (currency === null) return;
    const inCurrency = (micros: number) => ({ amountMicros: micros, currency });
    void form.run((onError) =>
      rate
        ? change({
            tool: 'payments.shipping.update',
            input: { id: rate.id, ...(amount !== null ? { amount: inCurrency(amount) } : {}), freeAbove: freeAbove === null ? null : inCurrency(freeAbove) },
            manage: true,
            done: () => t('money.shipping.saved', { label: rate.label }),
            refresh: PAYMENT_READS,
            onError,
          })
        : change({
            tool: 'payments.shipping.create',
            input: {
              label: label.trim(),
              countries,
              kind,
              ...(amount !== null && kind !== 'pickup' ? { amount: inCurrency(amount) } : {}),
              ...(freeAbove !== null && kind !== 'pickup' ? { freeAbove: inCurrency(freeAbove) } : {}),
            },
            manage: true,
            done: (r: ShippingRate) => t('money.shipping.made', { label: r.label }),
            refresh: PAYMENT_READS,
            onError,
          }),
    );
  };
  return (
    <FormDialog
      open={open}
      title={rate ? t('money.shipping.editTitle', { label: rate.label }) : t('money.shipping.add')}
      onClose={onClose}
      onSubmit={save}
      error={form.error}
      busy={form.busy}
      ready={currency !== null && (rate !== null || label.trim() !== '')}
      submit={rate ? t('money.product.save') : t('money.shipping.create')}
      testId="shipping-dialog"
    >
      {rate ? null : (
        <>
          <FieldRow label={t('money.tax.label')} htmlFor="shipping-label">
            <Input id="shipping-label" autoFocus value={label} onChange={(e) => setLabel(e.target.value)} data-testid="shipping-label" />
          </FieldRow>
          <FieldRow label={t('money.shipping.countries')} htmlFor="shipping-countries">
            <CountriesPicker id="shipping-countries" testId="shipping-countries" value={countries} onChange={setCountries} empty={t('money.tax.everywhere')} />
          </FieldRow>
          <FieldRow label={t('money.shipping.kind')} htmlFor="shipping-kind">
            <Select value={kind} onValueChange={(v) => setKind(v as (typeof SHIPPING_KINDS)[number])}>
              <SelectTrigger id="shipping-kind">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {SHIPPING_KINDS.map((k) => (
                  <SelectItem key={k} value={k}>
                    {t(`money.shipping.kind.${k}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
        </>
      )}
      {kind === 'pickup' && rate === null ? null : currency === null ? (
        <CurrencyWait error={place.error} retry={place.retry} />
      ) : (
        <>
          <FieldRow label={t('money.shipping.amount')} htmlFor="shipping-amount">
            <MoneyInput id="shipping-amount" value={amount} onChange={setAmount} currency={currency} label={t('money.shipping.amount')} />
          </FieldRow>
          <FieldRow label={t('money.shipping.freeAbove')} htmlFor="shipping-free">
            <MoneyInput id="shipping-free" value={freeAbove} onChange={setFreeAbove} currency={currency} label={t('money.shipping.freeAbove')} />
          </FieldRow>
        </>
      )}
    </FormDialog>
  );
}

export function InvoiceRemindersSection() {
  const { t } = useApp();
  const settings = useToolQuery('payments.settings.get', {});
  return (
    <SettingsSection width="form" data-testid="payment-invoices">
      <SectionHeader title={t('settings.section.payment-invoices')} />
      <ReadOnlyNotice />
      <ReadState query={settings} empty={() => false} icon={BellRing} emptyTitle={t('money.reminders.title')} testId="payment-invoices">
        {(d) => (
          <div className="flex flex-col gap-10">
            <InvoiceSettingsCards settings={d} currency={d.currency} />
            <RemindersForm key={JSON.stringify([d.reminderDays, d.retries, d.guestCheckout])} settings={d} />
          </div>
        )}
      </ReadState>
    </SettingsSection>
  );
}

function RemindersForm({ settings }: { settings: PaymentSettings }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const readOnly = refused !== null;
  const [days, setDays] = useState(settings.reminderDays.map((n) => String(n)).join(', '));
  const [retryDays, setRetryDays] = useState(settings.retries.afterDays.map((n) => String(n)).join(', '));
  const [thenCancel, setThenCancel] = useState(settings.retries.thenCancel);
  const [guest, setGuest] = useState(settings.guestCheckout);
  const [error, setError] = useState<ToolCallError | null>(null);
  const reminders = daysOf(days);
  const retries = daysOf(retryDays);
  const ready = reminders !== null && retries !== null;
  const dirty =
    days !== settings.reminderDays.map((n) => String(n)).join(', ') ||
    retryDays !== settings.retries.afterDays.map((n) => String(n)).join(', ') ||
    thenCancel !== settings.retries.thenCancel ||
    guest !== settings.guestCheckout;
  const save = () => {
    setError(null);
    void change({
      tool: 'payments.settings.update',
      input: {
        reminderDays: reminders ?? [],
        retries: { afterDays: retries ?? [], thenCancel },
        guestCheckout: guest,
      },
      manage: true,
      done: () => t('money.reminders.saved'),
      refresh: PAYMENT_READS,
      onError: (e) => {
        setError(e);
        return true;
      },
    });
  };
  const field = (path: string) => error?.fieldMessage(path) ?? null;
  return (
    <form
      className="contents"
      onSubmit={(e) => {
        e.preventDefault();
        save();
      }}
    >
      <SettingsCard
        title={t('money.reminders.title')}
        footer={
          <Button variant="primary" type="submit" disabled={readOnly || !ready || !dirty} data-testid="reminders-save">
            {t('money.product.save')}
          </Button>
        }
      >
        <SettingsCardBody>
          {error && !error.body.fields?.length ? <Notice tone="danger" className="sm:col-span-2" title={t('settings.refusedTitle')} description={error.message} /> : null}
          <SettingsField label={t('money.reminders.days')} htmlFor="reminder-days" hint={t('money.reminders.daysHint')} error={field('reminderDays') ?? (reminders === null ? t('money.reminders.daysInvalid') : null)}>
            <Input id="reminder-days" disabled={readOnly} value={days} onChange={(e) => setDays(e.target.value)} data-testid="reminder-days" />
          </SettingsField>
          <SettingsField
            half
            label={t('money.reminders.retries')}
            htmlFor="retry-days"
            hint={t('money.reminders.retriesHint')}
            error={field('retries') ?? (retries === null ? t('money.reminders.daysInvalid') : null)}
          >
            <Input id="retry-days" disabled={readOnly} value={retryDays} onChange={(e) => setRetryDays(e.target.value)} data-testid="retry-days" />
          </SettingsField>
          <SettingsField half label={t('money.reminders.afterLast')} htmlFor="retry-then">
            <Select value={thenCancel ? 'cancel' : 'unpaid'} onValueChange={(v) => setThenCancel(v === 'cancel')} disabled={readOnly}>
              <SelectTrigger id="retry-then">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="cancel">{t('money.reminders.thenCancel')}</SelectItem>
                <SelectItem value="unpaid">{t('money.reminders.thenUnpaid')}</SelectItem>
              </SelectContent>
            </Select>
          </SettingsField>
          <SwitchRow id="guest-checkout" label={t('money.reminders.guest')} checked={guest} disabled={readOnly} onChange={setGuest} />
        </SettingsCardBody>
      </SettingsCard>
    </form>
  );
}

const MANUAL_METHODS = ['cash', 'check', 'bank-transfer'] as const;
type ManualMethod = (typeof MANUAL_METHODS)[number];
type ManualRow = { on: boolean; instructions: string };

export function ManualMethodsSection() {
  const { t } = useApp();
  const read = useToolQuery('payments.manual-methods.get', {});
  return (
    <SettingsSection width="form" data-testid="payment-manual-methods">
      <SectionHeader title={t('settings.section.payment-manual-methods')} />
      <ReadOnlyNotice />
      <ReadState query={read} empty={() => false} icon={Banknote} emptyTitle={t('settings.section.payment-manual-methods')} testId="manual-methods">
        {(d) => <ManualMethodsForm key={JSON.stringify([d.methods, d.releaseAfterDays])} methods={d.methods} releaseAfterDays={d.releaseAfterDays} />}
      </ReadState>
    </SettingsSection>
  );
}

function ManualMethodsForm({ methods, releaseAfterDays }: { methods: readonly { method: ManualMethod; on: boolean; instructions: string }[]; releaseAfterDays: number }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const readOnly = refused !== null;
  const first = Object.fromEntries(MANUAL_METHODS.map((m) => [m, { on: methods.find((x) => x.method === m)?.on ?? false, instructions: methods.find((x) => x.method === m)?.instructions ?? '' }])) as Record<ManualMethod, ManualRow>;
  const [rows, setRows] = useState(first);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [days, setDays] = useState(String(releaseAfterDays));
  const changed = MANUAL_METHODS.filter((m) => rows[m].on !== first[m].on || rows[m].instructions !== first[m].instructions);
  const daysNow = /^\d{1,3}$/.test(days.trim()) && Number(days.trim()) >= 1 && Number(days.trim()) <= 365 ? Number(days.trim()) : null;
  const daysChanged = daysNow !== releaseAfterDays;
  const set = (m: ManualMethod, change: Partial<ManualRow>) => setRows({ ...rows, [m]: { ...rows[m], ...change } });
  const save = () => {
    setError(null);
    void change({
      tool: 'payments.manual-methods.update',
      input: {
        ...(changed.length > 0 ? { methods: changed.map((m) => ({ method: m, on: rows[m].on, instructions: rows[m].instructions.trim() })) } : {}),
        ...(daysChanged && daysNow !== null ? { releaseAfterDays: daysNow } : {}),
      },
      manage: true,
      done: () => t('money.manual.saved'),
      refresh: ['payments.manual-methods.get', ...PAYMENT_READS],
      onError: (e) => {
        setError(e);
        return true;
      },
    });
  };
  return (
    <form
      className="contents"
      onSubmit={(e) => {
        e.preventDefault();
        save();
      }}
    >
      <SettingsCard
        footer={
          <Button variant="primary" type="submit" disabled={readOnly || daysNow === null || (changed.length === 0 && !daysChanged)} data-testid="manual-methods-save">
            {t('money.product.save')}
          </Button>
        }
      >
        <SettingsCardBody>
          {error ? <Notice tone="danger" className="sm:col-span-2" title={t('settings.refusedTitle')} description={error.message} /> : null}
          {MANUAL_METHODS.map((m, i) => (
            <div key={m} className={i === 0 ? 'flex flex-col gap-3 sm:col-span-2' : 'flex flex-col gap-3 border-t border-border pt-5 sm:col-span-2'} data-testid={`manual-${m}`}>
              <SwitchRow id={`manual-${m}-on`} label={t(`money.manual.method.${m}` as MessageKey)} checked={rows[m].on} disabled={readOnly} onChange={(on) => set(m, { on })} />
              {rows[m].on ? (
                <SettingsField label={t('money.manual.instructions')} htmlFor={`manual-${m}-text`} error={error?.fieldMessage(`methods.${changed.indexOf(m)}.instructions`) ?? null}>
                  <Textarea id={`manual-${m}-text`} rows={3} value={rows[m].instructions} disabled={readOnly} placeholder={t(`money.manual.placeholder.${m}` as MessageKey)} onChange={(e) => set(m, { instructions: e.target.value })} data-testid={`manual-${m}-text`} />
                </SettingsField>
              ) : null}
            </div>
          ))}
          <div className="flex flex-col gap-3 border-t border-border pt-5 sm:col-span-2">
            <SettingsField label={t('money.manual.releaseDays')} htmlFor="manual-release-days" error={error?.fieldMessage('releaseAfterDays') ?? (daysNow === null ? t('money.manual.releaseDaysInvalid') : null)}>
              <Input id="manual-release-days" inputMode="numeric" className="w-24" disabled={readOnly} value={days} onChange={(e) => setDays(e.target.value)} data-testid="manual-release-days" />
            </SettingsField>
          </div>
        </SettingsCardBody>
      </SettingsCard>
    </form>
  );
}
