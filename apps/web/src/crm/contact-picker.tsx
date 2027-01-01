// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { Plus } from 'lucide-react';
import { useState } from 'react';
import { useApp } from '../app-context.tsx';
import { contactKind } from '../records/kinds.ts';
import { mayShow, useMay } from '../shared/may.tsx';
import { RecordPicker } from '../shared/record-picker.tsx';
import { AddRecordDialog } from './add-record.tsx';

export function ContactPicker({ id, value, onChange, onUndo, label }: { id?: string; value: string | null; onChange: (id: string | null) => void; onUndo: (id: string) => void; label: string }) {
  const { t } = useApp();
  const { subAccountId = '' } = useParams({ strict: false });
  const { may, probe } = useMay(['contacts.create'], { failedIsNone: true });
  const [adding, setAdding] = useState(false);
  const [picked, setPicked] = useState<{ id: string; label: string }>();
  const canCreate = mayShow(may, 'contacts.create');
  return (
    <>
      {probe}
      <RecordPicker
        {...(id ? { id } : {})}
        kind={contactKind}
        value={value}
        {...(picked?.id === value ? { valueLabel: picked.label } : {})}
        onChange={(chosen) => {
          setPicked(undefined);
          onChange(chosen);
        }}
        label={label}
        footer={canCreate ? (
          <Button type="button" variant="ghost" className="justify-start border-t border-border" onClick={() => setAdding(true)} data-testid="picker-new-contact">
            <Icon icon={Plus} size="sm" />
            {t('crm.add.button', { record: t(contactKind.words.one) })}
          </Button>
        ) : null}
      />
      {canCreate && adding ? (
        <AddRecordDialog
          kind={contactKind}
          subAccountId={subAccountId}
          open
          onClose={() => setAdding(false)}
          onPick={(row) => {
            setPicked({ id: row.id, label: contactKind.name(row) || t('records.unnamed') });
            onChange(row.id);
          }}
          onUndo={onUndo}
        />
      ) : null}
    </>
  );
}
