// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';

export type PaidBy = Pick<ToolInput<'payments.invoices.record-payment'>, 'method' | 'methodName'>;

const PAID_BY = ['cash', 'card-in-person', 'bank-transfer', 'check'] as const;
const OWN = 'own:';

export function usePaidByWord(): (payment: { method: string; methodName?: string | null }) => string {
  const { t } = useApp();
  return ({ method, methodName }) => methodName ?? (t(`money.method.${method}` as MessageKey) || method);
}

export const paidBy = (value: string): PaidBy => (value.startsWith(OWN) ? { method: 'other', methodName: value.slice(OWN.length) } : { method: value as PaidBy['method'] });

export function PaidBySelect({ id, value, onChange, more = [] }: { id: string; value: string; onChange: (value: string) => void; more?: readonly { value: string; label: string }[] }) {
  const word = usePaidByWord();
  const own = useToolQuery('payments.manual-methods.get', {}).data?.ownNames ?? [];
  const options = [...more, ...PAID_BY.map((method) => ({ value: method, label: word({ method }) })), ...own.map((name) => ({ value: OWN + name, label: name })), { value: 'other', label: word({ method: 'other' }) }];
  return (
    <Select value={value} onValueChange={onChange}>
      <SelectTrigger id={id} data-testid={id}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {options.map((o) => (
          <SelectItem key={o.value} value={o.value}>
            {o.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
