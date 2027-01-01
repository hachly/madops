// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Icon, Mono, Notice, Skeleton } from '@mados/ui';
import { useNavigate } from '@tanstack/react-router';
import { LoaderCircle } from 'lucide-react';
import { useState, type ComponentProps, type FormEvent, type ReactNode } from 'react';
import type { ToolOutput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { addMicros } from '../i18n/format.ts';
import { ReadError } from '../settings/access.tsx';

export { errorOf } from '../api/tools.ts';

export interface Money {
  amountMicros: number;
  currency: string;
}

export function Amount({ value, className }: { value: Money | null | undefined; className?: string }) {
  const { format } = useApp();
  if (!value) return <Mono className={className}>—</Mono>;
  return <Mono className={className}>{format.micros(value.amountMicros, value.currency)}</Mono>;
}

type PlanTerms = Pick<ToolOutput<'client-plans.list'>['plans'][number], 'price' | 'interval' | 'perSeat' | 'setupFee' | 'trialDays'>;

export function PlanStart({ plan, trialUsed = false }: { plan: PlanTerms | undefined; trialUsed?: boolean }) {
  const { t, format } = useApp();
  if (!plan) return null;
  const money = (value: Money) => format.micros(value.amountMicros, value.currency);
  const price = `${money(plan.price)}/${t(`agency.plans.per.${plan.interval}`)}`;
  const seat = plan.perSeat ? t('agency.plans.perSeatText') : null;
  const fee = plan.setupFee?.amountMicros ? t('agency.plans.setupFeeText', { amount: money(plan.setupFee) }) : null;
  const trial = plan.trialDays === 0 ? null : trialUsed ? t('agency.plans.noTrial') : t('account.billing.choose.trialDays', { days: format.number(plan.trialDays) });
  const said = [[price, seat, fee].filter(Boolean).join(' '), trial].filter(Boolean).join(' · ');
  return <p className="pt-1 text-small text-text-secondary" data-testid="plan-start">{said}</p>;
}

export function sumByCurrency(amounts: readonly Money[]): Money[] {
  const by = new Map<string, number>();
  for (const m of amounts) by.set(m.currency, addMicros(by.get(m.currency) ?? 0, m.amountMicros));
  return [...by].map(([currency, amountMicros]) => ({ currency, amountMicros }));
}

export function moneyText(format: ReturnType<typeof useApp>['format'], amounts: readonly Money[], zeroCurrency = 'USD'): string {
  if (amounts.length === 0) return format.micros(0, zeroCurrency);
  return amounts.map((m) => format.micros(m.amountMicros, m.currency)).join(' + ');
}

export function Loaded<T>({ query, rows = 3, children }: { query: { data: T | undefined; error: ToolCallError | null; loading: boolean; refresh: () => Promise<void> }; rows?: number; children: (data: T) => ReactNode }) {
  if (query.data !== undefined) return <>{children(query.data)}</>;
  if (query.error) return <ReadError error={query.error} onRetry={() => void query.refresh()} />;
  return <SkeletonRows rows={rows} />;
}

export function SkeletonRows({ rows = 3 }: { rows?: number }) {
  return (
    <div className="flex flex-col gap-3 py-2" aria-busy="true">
      {Array.from({ length: rows }, (_, i) => (
        <Skeleton key={i} className={i % 2 ? 'w-1/2' : 'w-2/3'} />
      ))}
    </div>
  );
}

export interface FormDialogProps {
  open: boolean;
  onClose: () => void;
  title: string;
  description?: string;
  submit: string;
  onSubmit: () => Promise<ToolCallError | null>;
  disabled?: boolean;
  children: (error: ToolCallError | null) => ReactNode;
  fields?: readonly string[];
  testId: string;
  tone?: 'primary' | 'danger';
  keepOpen?: boolean;
  wide?: boolean;
}

export function FormDialog({ open, onClose, title, description, submit, onSubmit, disabled = false, children, fields = [], testId, tone = 'primary', keepOpen = false, wide = false }: FormDialogProps) {
  const { t } = useApp();
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) setError(null);
  }
  const shownByField = error !== null && fields.some((f) => error.fieldMessage(f) !== null);
  const send = (e: FormEvent) => {
    e.preventDefault();
    if (busy || disabled) return;
    setBusy(true);
    void onSubmit().then((refused) => {
      setBusy(false);
      setError(refused);
      if (!refused && !keepOpen) onClose();
    });
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={title} {...(description ? { description } : {})} closeLabel={t('shell.close')} {...(wide ? { className: 'sm:max-w-4xl' } : {})} data-testid={testId}>
        <form className="flex flex-col gap-3" onSubmit={send}>
          {error && !shownByField ? <Notice tone="danger" title={error.message} /> : null}
          {children(error)}
          <div className="flex justify-end gap-2 pt-1">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant={tone === 'danger' ? 'danger' : 'primary'} type="submit" disabled={disabled || busy} aria-busy={busy || undefined} data-testid={`${testId}-submit`}>
              {busy ? <Icon icon={LoaderCircle} size="sm" className="animate-spin" /> : null}
              {submit}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function SecretOnce({ title, value, testId }: { title: string; value: string; testId: string }) {
  const { t } = useApp();
  return (
    <Notice
      tone="warning"
      title={title}
      data-testid={testId}
      description={
        <span className="flex flex-col gap-2">
          {t('keys.secretOnce')}
          <Mono className="break-all" data-testid={`${testId}-value`}>
            {value}
          </Mono>
        </span>
      }
      action={
        <Button size="sm" onClick={() => void navigator.clipboard.writeText(value)}>
          {t('snapshots.copy')}
        </Button>
      }
    />
  );
}

export function AppLink({ href, onClick, ...props }: ComponentProps<'a'> & { href: string }) {
  const navigate = useNavigate();
  return (
    <a
      href={href}
      onClick={(e) => {
        onClick?.(e);
        if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
        e.preventDefault();
        void navigate({ href });
      }}
      {...props}
    />
  );
}
