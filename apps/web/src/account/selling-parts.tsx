// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, Icon, PageHeader } from '@mados/ui';
import { Minus, Plus } from 'lucide-react';
import type { ReactNode } from 'react';
import { useApp } from '../app-context.tsx';
import { MoneyInput } from '../shared/money-input.tsx';
import type { Money } from './parts.tsx';

export function useUnitPrice(): (value: Money) => string {
  const { format } = useApp();
  return (value) => format.unitPrice(value.amountMicros, value.currency);
}

export function SellingFrame({ testId, title, description, actions, children }: { testId: string; title: string; description?: string; actions?: ReactNode; children: ReactNode }) {
  return (
    <div className="flex min-h-full flex-col" data-testid={testId}>
      <div className="mx-auto flex w-full max-w-320 flex-col gap-4 px-4 pt-4 pb-8 md:px-6">
        <PageHeader className="p-0 md:px-0" title={title} description={description} actions={actions} />
        {children}
      </div>
    </div>
  );
}

export function ListFoot({ children }: { children: ReactNode }) {
  return <div className="flex items-center justify-center border-t border-border px-4 py-3">{children}</div>;
}

const STEP = 1_000_000;

export function PriceStepper({
  value,
  onChange,
  currency,
  label,
  lessLabel,
  moreLabel,
  testId,
}: {
  value: number | null;
  onChange: (next: number | null) => void;
  currency: string;
  label: string;
  lessLabel: string;
  moreLabel: string;
  testId?: string;
}) {
  return (
    <div className="flex min-w-0 items-center gap-1" data-testid={testId}>
      <MoneyInput value={value} onChange={onChange} currency={currency} label={label} className="min-w-0 flex-1" />
      <Button size="icon" aria-label={lessLabel} disabled={value === null || value <= 0} onClick={() => onChange(Math.max(0, (value ?? 0) - STEP))}>
        <Icon icon={Minus} size="sm" />
      </Button>
      <Button size="icon" aria-label={moreLabel} onClick={() => onChange((value ?? 0) + STEP)}>
        <Icon icon={Plus} size="sm" />
      </Button>
    </div>
  );
}

export function Figure({ label, children, tone = 'plain', testId }: { label: string; children: ReactNode; tone?: 'plain' | 'good' | 'bad'; testId?: string }) {
  return (
    <div className="flex min-w-0 flex-col gap-2">
      <span className="text-body-medium text-text">{label}</span>
      <span
        className={cn(
          'flex h-control min-w-0 items-center gap-1 truncate rounded-md border border-border bg-surface-subtle px-2.5 font-mono text-mono',
          tone === 'good' && 'text-success',
          tone === 'bad' && 'text-danger',
          tone === 'plain' && 'text-text-secondary',
        )}
        data-testid={testId}
      >
        {children}
      </span>
    </div>
  );
}
