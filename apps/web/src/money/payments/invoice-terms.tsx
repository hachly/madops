// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addDays, localDate } from '@mados/shared/local-time';
import { Button, Icon, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Plus, Trash2, X } from 'lucide-react';
import { useApp } from '../../app-context.tsx';
import { addMicros } from '../../i18n/format.ts';
import { MoneyInput } from '../../shared/money-input.tsx';
import { useMoney, type Money } from '../common.tsx';

export function bpsOf(text: string): number | null {
  const value = Number(text.trim().replace(',', '.'));
  if (text.trim() === '' || !Number.isFinite(value)) return null;
  const bps = Math.round(value * 100);
  return bps >= 1 && bps <= 10_000 ? bps : null;
}

export const percentText = (bps: number): string => String(bps / 100);

export const ratePercent = (bps: number, locale: string): string => new Intl.NumberFormat(locale, { maximumFractionDigits: 4 }).format(bps / 100);

export function useTaxRows(): (taxes: readonly { rate: number; base: Money; amount: Money }[], included: boolean) => { label: string; amount: Money }[] {
  const { t, prefs } = useApp();
  const money = useMoney();
  return (taxes, included) => {
    const label = t(included ? 'money.invoice.includesTax' : 'money.checkout.tax');
    return taxes.map(({ rate, base, amount }) => ({ label: t('money.invoice.taxBase', { label, rate: ratePercent(rate * 100, prefs.locale), base: money(base) }), amount }));
  };
}

function digitsOf(currency: string): number {
  try {
    return new Intl.NumberFormat('en', { style: 'currency', currency }).resolvedOptions().maximumFractionDigits ?? 2;
  } catch {
    return 2;
  }
}

export function shareOf(micros: number, bps: number, currency: string): number {
  const unit = 10n ** BigInt(6 - Math.min(6, digitsOf(currency)));
  const raw = BigInt(Math.round(micros)) * BigInt(bps);
  const units = (raw / 10_000n + unit / 2n) / unit;
  return Number(units * unit);
}

export type DiscountDraft = { kind: 'percent'; text: string } | { kind: 'amount'; micros: number | null };

export function discountDraftOf(saved: { amount: Money | null; bps: number | null } | null): DiscountDraft | null {
  if (!saved) return null;
  return saved.bps !== null ? { kind: 'percent', text: percentText(saved.bps) } : { kind: 'amount', micros: saved.amount?.amountMicros ?? null };
}

export function discountInput(d: DiscountDraft | null, currency: string): { bps: number } | { amount: { amountMicros: number; currency: string } } | null | undefined {
  if (d === null) return null;
  if (d.kind === 'percent') {
    const bps = bpsOf(d.text);
    return bps === null ? undefined : { bps };
  }
  return d.micros === null || d.micros <= 0 ? undefined : { amount: { amountMicros: d.micros, currency } };
}

export function discountOff(d: DiscountDraft | null, subtotal: number, currency: string): number {
  if (d === null) return 0;
  if (d.kind === 'percent') {
    const bps = bpsOf(d.text);
    return bps === null ? 0 : shareOf(subtotal, bps, currency);
  }
  return Math.min(subtotal, Math.max(0, d.micros ?? 0));
}

function KindPick({ value, onChange, currency, disabled, label, testId }: { value: 'percent' | 'amount'; onChange: (kind: 'percent' | 'amount') => void; currency: string; disabled: boolean; label: string; testId: string }) {
  const { t } = useApp();
  return (
    <Select value={value} disabled={disabled} onValueChange={(v) => onChange(v === 'amount' ? 'amount' : 'percent')}>
      <SelectTrigger className="w-24 shrink-0" aria-label={label} data-testid={testId}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value="percent">{t('money.terms.percent')}</SelectItem>
        <SelectItem value="amount">{currency}</SelectItem>
      </SelectContent>
    </Select>
  );
}

export function DiscountField({ value, onChange, currency, disabled, error, of = 'discount' }: { value: DiscountDraft; onChange: (d: DiscountDraft | null) => void; currency: string; disabled: boolean; error: string | null; of?: 'discount' | 'deposit' }) {
  const { t } = useApp();
  const testId = of === 'deposit' ? 'estimate-deposit' : 'invoice-discount';
  return (
    <div className="flex flex-col gap-1" data-testid={testId}>
      <div className="flex items-center gap-2">
        <KindPick
          value={value.kind}
          onChange={(kind) => onChange(kind === 'percent' ? { kind, text: '' } : { kind, micros: null })}
          currency={currency}
          disabled={disabled}
          label={t(`money.terms.${of}Kind`)}
          testId={`${testId}-kind`}
        />
        {value.kind === 'percent' ? (
          <Input className="w-24" inputMode="decimal" aria-label={t(`money.terms.${of}Percent`)} disabled={disabled} value={value.text} onChange={(e) => onChange({ kind: 'percent', text: e.target.value })} data-testid={`${testId}-value`} />
        ) : (
          <MoneyInput className="w-32" label={t(`money.terms.${of}Amount`)} value={value.micros} onChange={(micros) => onChange({ kind: 'amount', micros })} currency={currency} disabled={disabled} />
        )}
        <Button size="icon-sm" variant="ghost" aria-label={t(of === 'deposit' ? 'money.terms.removeDeposit' : 'money.terms.removeDiscount')} disabled={disabled} onClick={() => onChange(null)}>
          <Icon icon={X} size="sm" />
        </Button>
      </div>
      {error ? <p className="text-small text-danger">{error}</p> : null}
    </div>
  );
}

export interface PartDraft {
  key: string;
  dueOn: string;
  text: string;
  micros: number | null;
}
export interface ScheduleDraft {
  kind: 'percent' | 'amount';
  parts: PartDraft[];
}

const part = (dueOn: string, text: string, micros: number | null): PartDraft => ({ key: crypto.randomUUID(), dueOn, text, micros });

export const dayAfter = (day: string, days: number): string => addDays(localDate(day), days);

export const newSchedule = (dueOn: string): ScheduleDraft => ({ kind: 'percent', parts: [part(dueOn, '50', null), part(dayAfter(dueOn, 30), '50', null)] });

export function scheduleDraftOf(saved: readonly { dueOn: string; amount: Money; fee: Money; bps: number | null }[] | null): ScheduleDraft | null {
  if (!saved || saved.length === 0) return null;
  if (saved.every((p) => p.bps !== null)) return { kind: 'percent', parts: saved.map((p) => part(p.dueOn, percentText(p.bps ?? 0), null)) };
  return { kind: 'amount', parts: saved.map((p) => part(p.dueOn, '', addMicros(p.amount.amountMicros, -p.fee.amountMicros))) };
}

type PartInput = { dueOn: string; bps: number } | { dueOn: string; amount: { amountMicros: number; currency: string } };

export function scheduleInput(s: ScheduleDraft | null, currency: string): PartInput[] | null | undefined {
  if (s === null) return null;
  const out: PartInput[] = [];
  for (const p of s.parts) {
    if (!p.dueOn) return undefined;
    if (s.kind === 'percent') {
      const bps = bpsOf(p.text);
      if (bps === null) return undefined;
      out.push({ dueOn: p.dueOn, bps });
    } else {
      if (p.micros === null || p.micros <= 0) return undefined;
      out.push({ dueOn: p.dueOn, amount: { amountMicros: p.micros, currency } });
    }
  }
  return out;
}

export function partAmounts(s: ScheduleDraft, total: number, currency: string): number[] {
  if (s.kind === 'amount') return s.parts.map((p) => p.micros ?? 0);
  const shares = s.parts.map((p) => shareOf(total, bpsOf(p.text) ?? 0, currency));
  const last = shares.length - 1;
  if (last >= 0 && s.parts.every((p) => bpsOf(p.text) !== null) && s.parts.reduce((sum, p) => sum + (bpsOf(p.text) ?? 0), 0) === 10_000) shares[last] = addMicros(total, -addMicros(...shares.slice(0, last)));
  return shares;
}

export function ScheduleField({ value, onChange, total, currency, disabled, error, money }: {
  value: ScheduleDraft;
  onChange: (s: ScheduleDraft | null) => void;
  total: number;
  currency: string;
  disabled: boolean;
  error: string | null;
  money: (m: Money) => string;
}) {
  const { t } = useApp();
  const amounts = partAmounts(value, total, currency);
  const sum = addMicros(...amounts);
  const shares = value.parts.reduce((s, p) => s + (bpsOf(p.text) ?? 0), 0);
  const off = value.kind === 'percent' ? shares !== 10_000 : sum !== total;
  const set = (key: string, change: Partial<PartDraft>) => onChange({ ...value, parts: value.parts.map((p) => (p.key === key ? { ...p, ...change } : p)) });
  const lastDay = value.parts.at(-1)?.dueOn ?? '';
  return (
    <div className="flex flex-col gap-3 rounded-md border border-border p-4" data-testid="invoice-schedule">
      <div className="flex items-center justify-between gap-2">
        <span className="text-body-medium text-text">{t('money.terms.schedule')}</span>
        <div className="flex items-center gap-2">
          <KindPick
            value={value.kind}
            onChange={(kind) => onChange({ kind, parts: value.parts.map((p) => ({ ...p, text: kind === 'percent' ? p.text : '', micros: kind === 'amount' ? p.micros : null })) })}
            currency={currency}
            disabled={disabled}
            label={t('money.terms.scheduleKind')}
            testId="invoice-schedule-kind"
          />
          <Button size="icon-sm" variant="ghost" aria-label={t('money.terms.removeSchedule')} disabled={disabled} onClick={() => onChange(null)}>
            <Icon icon={X} size="sm" />
          </Button>
        </div>
      </div>
      <ol className="flex flex-col gap-2">
        {value.parts.map((p, i) => (
          <li key={p.key} className="flex items-center gap-2" data-testid={`invoice-schedule-part-${i}`}>
            <span className="w-12 shrink-0 text-small text-text-secondary">{t('money.terms.partN', { n: i + 1 })}</span>
            <Input type="date" className="min-w-0 flex-1 sm:w-40 sm:flex-none" aria-label={t('money.terms.partDue', { n: i + 1 })} value={p.dueOn} disabled={disabled} onChange={(e) => set(p.key, { dueOn: e.target.value })} />
            {value.kind === 'percent' ? (
              <Input className="w-20 shrink-0" inputMode="decimal" aria-label={t('money.terms.partPercent', { n: i + 1 })} value={p.text} disabled={disabled} onChange={(e) => set(p.key, { text: e.target.value })} />
            ) : (
              <MoneyInput className="w-28 shrink-0 sm:w-32" label={t('money.terms.partAmount', { n: i + 1 })} value={p.micros} onChange={(micros) => set(p.key, { micros })} currency={currency} disabled={disabled} />
            )}
            {value.kind === 'percent' ? <span className="hidden font-mono text-mono text-text-secondary sm:inline">{money({ amountMicros: amounts[i] ?? 0, currency })}</span> : null}
            <Button size="icon-sm" variant="ghost" aria-label={t('money.terms.removePart', { n: i + 1 })} disabled={disabled || value.parts.length <= 2} onClick={() => onChange({ ...value, parts: value.parts.filter((x) => x.key !== p.key) })}>
              <Icon icon={Trash2} size="sm" />
            </Button>
          </li>
        ))}
      </ol>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <Button size="sm" variant="ghost" disabled={disabled || value.parts.length >= 24} onClick={() => onChange({ ...value, parts: [...value.parts, part(lastDay ? dayAfter(lastDay, 30) : '', '', null)] })} data-testid="invoice-schedule-add">
          <Icon icon={Plus} size="sm" />
          {t('money.terms.addPart')}
        </Button>
        <span className={off ? 'text-small text-danger' : 'text-small text-text-muted'} data-testid="invoice-schedule-sum">
          {value.kind === 'percent'
            ? t('money.terms.sharesSum', { percent: percentText(shares) })
            : t('money.terms.amountsSum', { sum: money({ amountMicros: sum, currency }), total: money({ amountMicros: total, currency }) })}
        </span>
      </div>
      {error ? <p className="text-small text-danger">{error}</p> : null}
    </div>
  );
}

export interface LateFeeDraft {
  kind: 'amount' | 'percent';
  micros: number | null;
  text: string;
  repeat: 'once' | 'day' | 'month';
  everyCount: string;
  graceDays: string;
  max: number | null;
}

export const newLateFee = (): LateFeeDraft => ({ kind: 'percent', micros: null, text: '5', repeat: 'once', everyCount: '1', graceDays: '0', max: null });

export function lateFeeDraftOf(saved: { kind: 'none' | 'amount' | 'percent'; amount: Money | null; bps: number | null; graceDays: number; every: { count: number; unit: 'day' | 'month' } | null; max: Money | null } | null): LateFeeDraft | null {
  if (!saved || saved.kind === 'none') return null;
  return {
    kind: saved.kind,
    micros: saved.amount?.amountMicros ?? null,
    text: saved.bps !== null ? percentText(saved.bps) : '',
    repeat: saved.every?.unit ?? 'once',
    everyCount: String(saved.every?.count ?? 1),
    graceDays: String(saved.graceDays),
    max: saved.max?.amountMicros ?? null,
  };
}

const whole = (text: string): number | null => (/^\d+$/.test(text.trim()) ? Number(text.trim()) : null);

type FeeTerms = { graceDays: number; every: { count: number; unit: 'day' | 'month' } | null; max: { amountMicros: number; currency: string } | null };
type LateFeeInput = { kind: 'none' } | ({ kind: 'amount'; amount: { amountMicros: number; currency: string } } & FeeTerms) | ({ kind: 'percent'; bps: number } & FeeTerms);

export function lateFeeInput(f: LateFeeDraft | null, currency: string, off: boolean): LateFeeInput | null | undefined {
  if (off) return { kind: 'none' };
  if (f === null) return null;
  const graceDays = whole(f.graceDays);
  const count = whole(f.everyCount);
  if (graceDays === null || (f.repeat !== 'once' && (count === null || count < 1))) return undefined;
  const terms: FeeTerms = { graceDays, every: f.repeat === 'once' || count === null ? null : { count, unit: f.repeat }, max: f.max !== null && f.max > 0 ? { amountMicros: f.max, currency } : null };
  if (f.kind === 'amount') return f.micros === null || f.micros <= 0 ? undefined : { kind: 'amount', amount: { amountMicros: f.micros, currency }, ...terms };
  const bps = bpsOf(f.text);
  return bps === null ? undefined : { kind: 'percent', bps, ...terms };
}

export function LateFeeField({ value, onChange, currency, disabled, error }: { value: LateFeeDraft; onChange: (f: LateFeeDraft) => void; currency: string; disabled: boolean; error: string | null }) {
  const { t } = useApp();
  const set = (change: Partial<LateFeeDraft>) => onChange({ ...value, ...change });
  return (
    <div className="flex flex-col gap-3 ps-7" data-testid="invoice-late-fee">
      <div className="flex flex-wrap items-center gap-2">
        <KindPick value={value.kind} onChange={(kind) => set({ kind })} currency={currency} disabled={disabled} label={t('money.terms.feeKind')} testId="invoice-late-fee-kind" />
        {value.kind === 'percent' ? (
          <>
            <Input className="w-20" inputMode="decimal" aria-label={t('money.terms.feePercent')} value={value.text} disabled={disabled} onChange={(e) => set({ text: e.target.value })} data-testid="invoice-late-fee-value" />
            <span className="text-body text-text-secondary">{t('money.terms.ofRemaining')}</span>
          </>
        ) : (
          <MoneyInput className="w-32" label={t('money.terms.feeAmount')} value={value.micros} onChange={(micros) => set({ micros })} currency={currency} disabled={disabled} />
        )}
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-body text-text-secondary">{t('money.terms.charge')}</span>
        <Select value={value.repeat} disabled={disabled} onValueChange={(v) => set({ repeat: v === 'day' || v === 'month' ? v : 'once' })}>
          <SelectTrigger className="w-52" aria-label={t('money.terms.feeRepeat')} data-testid="invoice-late-fee-repeat">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="once">{t('money.terms.once')}</SelectItem>
            <SelectItem value="day">{t('money.terms.everyDays')}</SelectItem>
            <SelectItem value="month">{t('money.terms.everyMonths')}</SelectItem>
          </SelectContent>
        </Select>
        {value.repeat !== 'once' ? <Input className="w-16" inputMode="numeric" aria-label={t('money.terms.feeEvery')} value={value.everyCount} disabled={disabled} onChange={(e) => set({ everyCount: e.target.value })} /> : null}
      </div>
      <div className="grid gap-3 sm:grid-cols-2">
        <label className="flex flex-col gap-1.5 text-body-medium text-text">
          {t('money.terms.grace')}
          <Input inputMode="numeric" value={value.graceDays} disabled={disabled} onChange={(e) => set({ graceDays: e.target.value })} data-testid="invoice-late-fee-grace" />
        </label>
        <div className="flex flex-col gap-1.5">
          <span className="text-body-medium text-text">{t('money.terms.feeMax')}</span>
          <MoneyInput label={t('money.terms.feeMax')} value={value.max} onChange={(max) => set({ max })} currency={currency} disabled={disabled} />
        </div>
      </div>
      {error ? <p className="text-small text-danger">{error}</p> : null}
    </div>
  );
}

export interface TipsDraft {
  kind: 'percent' | 'amount';
  text: string;
  amounts: (number | null)[];
}

export const newTips = (): TipsDraft => ({ kind: 'percent', text: '5, 10, 15', amounts: [null, null, null] });

export function tipsDraftOf(saved: { percentBps: number[] | null; amounts: Money[] | null } | null): TipsDraft | null {
  if (!saved) return null;
  if (saved.percentBps) return { kind: 'percent', text: saved.percentBps.map(percentText).join(', '), amounts: [null, null, null] };
  const amounts: (number | null)[] = (saved.amounts ?? []).map((a) => a.amountMicros);
  while (amounts.length < 3) amounts.push(null);
  return { kind: 'amount', text: '', amounts };
}

export function tipsInput(tp: TipsDraft | null, currency: string): { percentBps: number[] } | { amounts: { amountMicros: number; currency: string }[] } | null | undefined {
  if (tp === null) return null;
  if (tp.kind === 'percent') {
    const parts = tp.text.split(/[\s,;]+/).filter((x) => x !== '');
    const bps = parts.map(bpsOf);
    return bps.length >= 1 && bps.length <= 3 && bps.every((b) => b !== null) ? { percentBps: bps.filter((b) => b !== null) } : undefined;
  }
  const amounts = tp.amounts.filter((a): a is number => a !== null && a > 0);
  return amounts.length >= 1 ? { amounts: amounts.map((amountMicros) => ({ amountMicros, currency })) } : undefined;
}

export function TipsField({ value, onChange, currency, disabled, error }: { value: TipsDraft; onChange: (tp: TipsDraft) => void; currency: string; disabled: boolean; error: string | null }) {
  const { t } = useApp();
  return (
    <div className="flex flex-col gap-2 ps-7" data-testid="invoice-tips">
      <div className="flex flex-wrap items-center gap-2">
        <KindPick value={value.kind} onChange={(kind) => onChange({ ...value, kind })} currency={currency} disabled={disabled} label={t('money.terms.tipsKind')} testId="invoice-tips-kind" />
        {value.kind === 'percent' ? (
          <Input className="w-40" aria-label={t('money.terms.tipsValues')} placeholder="5, 10, 15" value={value.text} disabled={disabled} onChange={(e) => onChange({ ...value, text: e.target.value })} data-testid="invoice-tips-values" />
        ) : (
          value.amounts.map((a, i) => (
            <MoneyInput key={i} className="w-28" label={t('money.terms.tipN', { n: i + 1 })} value={a} onChange={(micros) => onChange({ ...value, amounts: value.amounts.map((x, j) => (j === i ? micros : x)) })} currency={currency} disabled={disabled} />
          ))
        )}
      </div>
      <p className="text-small text-text-muted">{t('money.terms.tipsHint')}</p>
      {error ? <p className="text-small text-danger">{error}</p> : null}
    </div>
  );
}
