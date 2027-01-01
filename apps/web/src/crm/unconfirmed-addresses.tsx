// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import { Button } from '@mados/ui';
import { useState } from 'react';
import { useApp } from '../app-context.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import type { RecordRow } from '../records/types.ts';

export function UnconfirmedAddresses({ row, canConfirm, onChanged }: { row: RecordRow; canConfirm: boolean; onChanged: () => void }) {
  const { t } = useApp();
  const change = useChange();
  const [busy, setBusy] = useState(false);
  const waiting = Array.isArray(row['unconfirmed']) ? row['unconfirmed'].filter((address) => typeof address === 'string') : [];

  const confirm = (address: string) => {
    setBusy(true);
    void change({
      tool: 'contacts.addresses.confirm',
      input: { id: row.id, address },
      done: t('crm.unconfirmed.done'),
      after: () => onChanged(),
    }).finally(() => setBusy(false));
  };

  return waiting.map((address) => (
    <span key={address} className="flex flex-col items-start gap-1 text-small text-text-muted" data-testid="unconfirmed-address">
      <span className="break-words">{t('crm.unconfirmed.note', { address: address.includes('@') ? address : displayPhone(address) })}</span>
      {canConfirm ? (
        <Button size="sm" variant="secondary" disabled={busy} onClick={() => confirm(address)} data-testid="confirm-address">
          {t('crm.unconfirmed.confirm')}
        </Button>
      ) : null}
    </span>
  ));
}
