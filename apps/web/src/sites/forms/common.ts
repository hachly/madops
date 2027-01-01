// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { FormField } from '@mados/shared/form-fields';
import { useToolQuery } from '../../api/api-context.tsx';
import type { Form } from './types.ts';

export const FORM_READS = ['sites.forms.get', 'sites.forms.check', 'sites.projects.get', 'sites.projects.list', 'sites.submissions.list'] as const;

export function usePaidInto(form: Form, fields: readonly FormField[]): { paymentAccountId?: string } {
  const missing = form.paymentAccountId === null && fields.some((f) => f.type === 'payment');
  const accounts = (useToolQuery('payments.accounts.list', missing ? {} : null).data?.accounts ?? []).filter((a) => a.status !== 'disconnected');
  const account = missing ? (accounts.find((a) => a.isDefault) ?? accounts[0]) : undefined;
  return account ? { paymentAccountId: account.id } : {};
}
