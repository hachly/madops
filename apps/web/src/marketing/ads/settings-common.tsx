// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Icon, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Tag } from '@mados/ui';
import type { LucideIcon } from 'lucide-react';
import type { ReactNode } from 'react';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { AD_READS, type AdAccountRow } from './common.tsx';

export const SETTINGS_READS = [...AD_READS, 'ad-accounts.datasets', 'ad-conversions.list', 'ad-leads.forms.list'] as const;

export function PartCard({ icon, title, description, actions, children, testId }: { icon: LucideIcon; title: string; description?: string; actions?: ReactNode; children: ReactNode; testId: string }) {
  return (
    <section className="flex min-w-0 flex-1 flex-col gap-4 rounded-lg border border-border bg-surface p-4" data-testid={testId}>
      <header className="flex flex-col gap-3 md:flex-row md:items-start md:justify-between md:gap-4">
        <div className="flex min-w-0 items-start gap-2">
          <Icon icon={icon} className="mt-0.5 shrink-0 text-text-muted" />
          <div className="flex min-w-0 flex-col gap-0.5">
            <h2 className="text-heading text-text">{title}</h2>
            {description ? <p className="text-body text-text-muted">{description}</p> : null}
          </div>
        </div>
        {actions ? <div className="flex flex-wrap items-center gap-2 md:shrink-0 md:flex-nowrap">{actions}</div> : null}
      </header>
      {children}
    </section>
  );
}

export function TableBox({ children }: { children: ReactNode }) {
  return <div className="overflow-x-auto rounded-md border border-border">{children}</div>;
}

const ACCOUNT_COLOUR: Record<AdAccountRow['status'], string | null> = { connected: 'green', 'needs-reconnect': 'orange', disconnected: null };

export function AccountStatus({ status }: { status: AdAccountRow['status'] }) {
  const { t } = useApp();
  return (
    <Tag colour={ACCOUNT_COLOUR[status]} data-status={status}>
      {t(`ads.settings.status.${status}` as MessageKey)}
    </Tag>
  );
}

export function AccountChooser({ accounts, value, onChange, testId }: { accounts: readonly AdAccountRow[]; value: string; onChange: (id: string) => void; testId: string }) {
  const { t } = useApp();
  if (accounts.length < 2) return null;
  return (
    <Select value={value} onValueChange={onChange}>
      <SelectTrigger className="w-60 max-w-full" aria-label={t('ads.settings.account')} data-testid={testId}>
        <SelectValue placeholder={t('ads.settings.pickAccount')} />
      </SelectTrigger>
      <SelectContent>
        {accounts.map((a) => (
          <SelectItem key={a.id} value={a.id}>
            {a.name}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
