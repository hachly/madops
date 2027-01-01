// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Dialog, DialogContent, FieldRow } from '@mados/ui';
import { useState } from 'react';
import { useApp } from '../app-context.tsx';
import { reachOf } from '../conversations/move-dialog.tsx';
import { contactKind } from '../records/kinds.ts';
import { RecordPicker } from '../shared/record-picker.tsx';
import { MergeDialog } from './merge-dialog.tsx';

export function SamePersonDialog({ contactId, otherId, subAccountId, onClose, onMerged }: { contactId: string; otherId?: string; subAccountId: string; onClose: () => void; onMerged?: (keptId: string) => void }) {
  const { t } = useApp();
  const [other, setOther] = useState<string | null>(otherId ?? null);
  const [same, setSame] = useState(false);
  if (other !== null) return <MergeDialog kind={contactKind} subAccountId={subAccountId} ids={[other, contactId]} onClose={onClose} {...(onMerged ? { onMerged } : {})} />;
  return (
    <Dialog open onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('crm.samePerson.title')} closeLabel={t('shell.close')} data-testid="same-person-dialog">
        <FieldRow label={t('crm.samePerson.who')} htmlFor="same-person" error={same ? t('crm.samePerson.itself') : null}>
          <RecordPicker
            id="same-person"
            kind={contactKind}
            label={t('crm.samePerson.who')}
            value={null}
            hint={reachOf}
            onChange={(id) => {
              setSame(id === contactId);
              if (id !== contactId) setOther(id);
            }}
          />
        </FieldRow>
      </DialogContent>
    </Dialog>
  );
}
