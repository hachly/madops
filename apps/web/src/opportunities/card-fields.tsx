// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent, Label } from '@mados/ui';
import { useState } from 'react';
import { useApi } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import type { FieldRef } from '../records/values.tsx';

const CARD_STANDARD = [
  'value',
  'expectedCloseDate',
  'tags',
  'status',
  'source',
  'lostReason',
  'closedOn',
  'stageEnteredAt',
  'statusChangedAt',
  'updatedAt',
  'closeDateSlips',
  'closeDateSlipDays',
  'forecastProbability',
  'daysSinceStageChange',
  'daysSinceStatusChange',
  'daysSinceUpdate',
] as const;

export const CARD_COUNTS = ['taskCount', 'noteCount'] as const;
export type CardCount = (typeof CARD_COUNTS)[number];

export function isCardCount(key: string): key is CardCount {
  return (CARD_COUNTS as readonly string[]).includes(key);
}

const COUNT_LABELS = { taskCount: 'opportunities.cardFields.taskCount', noteCount: 'opportunities.cardFields.noteCount' } as const;

export function countRef(key: CardCount): FieldRef {
  return { source: 'standard', field: { key, label: COUNT_LABELS[key], type: 'text', editable: false, defaultColumn: false, sortable: false, filter: false } };
}

export function CardFieldsDialog({ open, chosen, fields, onClose }: { open: boolean; chosen: readonly string[]; fields: readonly FieldRef[]; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const [draft, setDraft] = useState<string[] | null>(null);
  const [busy, setBusy] = useState(false);
  const picked = draft ?? [...chosen];
  const offered = [
    ...CARD_STANDARD.map((key) => fields.find((ref) => ref.source === 'standard' && ref.field.key === key)),
    ...CARD_COUNTS.map(countRef),
    ...fields.filter((ref) => ref.source === 'custom' && ref.field.type !== 'file' && (!ref.field.key.startsWith('linked.') || ref.field.key.startsWith('linked.contact.'))),
  ].filter((ref): ref is FieldRef => ref !== undefined);
  const labelOf = (ref: FieldRef) => (ref.source === 'standard' ? t(ref.field.label) : ref.field.name);

  const close = () => {
    setDraft(null);
    onClose();
  };
  const save = async () => {
    setBusy(true);
    const done = await change({
      tool: 'opportunities.board.cards.set',
      input: { fields: picked },
      done: t('opportunities.cardFields.saved'),
      after: () => api.cache.invalidate('opportunities.list'),
    });
    setBusy(false);
    if (done) close();
  };

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : close())}>
      <DialogContent title={t('opportunities.cardFields.title')} closeLabel={t('shell.close')} data-testid="card-fields-dialog">
        <ul className="flex flex-col gap-1" aria-label={t('opportunities.cardFields.title')}>
          {offered.map((ref) => {
            const key = ref.field.key;
            const id = `card-field-${key}`;
            return (
              <li key={key} className="flex h-row items-center gap-3 rounded-sm px-1 hover:bg-hover">
                <Checkbox
                  id={id}
                  checked={picked.includes(key)}
                  onCheckedChange={(on) => setDraft(on === true ? [...picked.filter((k) => k !== key), key] : picked.filter((k) => k !== key))}
                  data-testid="card-field"
                  data-key={key}
                />
                <Label htmlFor={id} className="min-w-0 flex-1 truncate text-body text-text">
                  {labelOf(ref)}
                </Label>
              </li>
            );
          })}
        </ul>
        {picked.length === 0 ? <p className="text-small text-text-muted">{t('opportunities.cardFields.none')}</p> : null}
        <div className="flex justify-end gap-2">
          <Button variant="ghost" onClick={close}>
            {t('records.cancel')}
          </Button>
          <Button variant="primary" disabled={busy || draft === null || picked.length === 0} onClick={() => void save()} data-testid="card-fields-save">
            {t('opportunities.panel.save')}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
