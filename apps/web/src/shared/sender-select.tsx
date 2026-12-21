// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useToolQuery } from '../api/api-context.tsx';

const NONE = 'none';

export function SenderSelect({
  value,
  onChange,
  disabled = false,
  id,
  defaultLabel,
  label,
  className,
}: {
  value: string;
  onChange: (address: string) => void;
  disabled?: boolean;
  id?: string;
  defaultLabel: string;
  label?: string;
  className?: string;
}) {
  const domains = useToolQuery('email-domains.list', {});
  const senders = (domains.data?.domains ?? []).flatMap((d) => d.senders).filter((s) => s.ready);
  return (
    <Select value={value || NONE} disabled={disabled || domains.loading} onValueChange={(v) => onChange(v === NONE ? '' : v)}>
      <SelectTrigger id={id} aria-label={label} aria-busy={domains.loading} className={className} data-testid="sender-select">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value={NONE}>{defaultLabel}</SelectItem>
        {senders.map((s) => (
          <SelectItem key={s.id} value={s.address}>
            {s.displayName ? `${s.displayName} <${s.address}>` : s.address}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
