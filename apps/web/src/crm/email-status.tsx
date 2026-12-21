// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button } from '@mados/ui';
import { useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import type { RecordRow } from '../records/types.ts';

const TONE = { deliverable: 'success', undeliverable: 'danger', risky: 'warning', unknown: 'neutral' } as const;
type Status = keyof typeof TONE;

const statusOf = (value: unknown): Status | null => (typeof value === 'string' && value in TONE ? (value as Status) : null);

export function EmailStatus({ row, canVerify, onChanged }: { row: RecordRow; canVerify: boolean; onChanged: () => void }) {
  const { t } = useApp();
  const change = useChange();
  const settings = useToolQuery('contacts.settings.get', canVerify ? {} : null);
  const [busy, setBusy] = useState(false);
  const email = typeof row['email'] === 'string' && row['email'] !== '' ? row['email'] : null;
  if (email === null) return null;
  const status = statusOf(row['emailStatus']);
  const available = settings.data?.emailVerification.available === true;

  const verify = () => {
    setBusy(true);
    void change({
      tool: 'contacts.emails.verify',
      input: { ids: [row.id] },
      done: t('crm.emailStatus.checked'),
      after: () => onChanged(),
    }).finally(() => setBusy(false));
  };

  return (
    <span className="inline-flex items-center gap-1" data-testid="email-status">
      {status ? (
        <Badge tone={TONE[status]} data-status={status}>
          {t(`crm.emailStatus.${status}`)}
        </Badge>
      ) : null}
      {available && canVerify ? (
        <Button size="sm" variant="ghost" disabled={busy} onClick={verify} data-testid="email-verify">
          {t('crm.emailStatus.verify')}
        </Button>
      ) : null}
    </span>
  );
}
