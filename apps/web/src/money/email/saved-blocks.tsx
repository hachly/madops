// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, EmptyState, FieldRow, Icon, Input, Notice } from '@mados/ui';
import { Bookmark, Pencil, Unlink } from 'lucide-react';
import { useState } from 'react';
import type { ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../common.tsx';
import type { Dragged } from './canvas.tsx';
import type { Block } from './email-document.ts';

export type SavedBlock = ToolOutput<'email-blocks.list'>['blocks'][number];

export const SAVED_READS = ['email-blocks.list'] as const;

export const placement = (blockId: string): Block => ({ type: 'block', props: { blockId } });

export const holdsPlacement = (block: Block): boolean => block.type === 'block' || (block.children ?? []).some(holdsPlacement);

export function SavedList({ blocks, onAdd, onDrag }: { blocks: readonly SavedBlock[] | null; onAdd: (blocks: Block[]) => void; onDrag: (dragged: Dragged | null) => void }) {
  const { t } = useApp();
  if (blocks === null) return null;
  if (blocks.length === 0) {
    return <EmptyState icon={Bookmark} size="card" title={t('money.email.reusable.emptyTitle')} className="m-3" />;
  }
  return (
    <ul className="flex flex-col gap-2 p-3" data-testid="saved-blocks">
      {blocks.map((b) => (
        <li key={b.id}>
          <button
            type="button"
            draggable
            className="flex w-full cursor-grab items-center gap-1.5 rounded-md border border-border bg-surface px-3 py-2 text-start text-body-medium text-text transition-colors hover:border-accent focus-visible:outline-2 focus-visible:outline-focus active:cursor-grabbing"
            onClick={() => onAdd([placement(b.id)])}
            onDragStart={(e) => {
              e.dataTransfer.setData('text/plain', b.name);
              e.dataTransfer.effectAllowed = 'copy';
              onDrag({ kind: 'new', type: 'block', blocks: [placement(b.id)] });
            }}
            onDragEnd={() => onDrag(null)}
            aria-label={t('money.email.canvas.addTile', { block: b.name })}
            data-testid={`saved-block-${b.id}`}
          >
            <Icon icon={Bookmark} size="sm" className="text-text-muted" />
            {b.name}
          </button>
        </li>
      ))}
    </ul>
  );
}

export function SaveBlockDialog({ block, onClose, onSaved }: { block: Block | null; onClose: () => void; onSaved: (saved: SavedBlock) => void }) {
  const { t } = useApp();
  const act = useAct();
  const [name, setName] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const save = async () => {
    if (!block) return;
    setBusy(true);
    setError(null);
    const out = await act({
      tool: 'email-blocks.create',
      input: { name: name.trim(), document: [block] },
      done: (b) => t('money.email.reusable.created', { name: b.name }),
      refresh: SAVED_READS,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
    if (out) {
      setName('');
      onSaved(out);
    }
  };
  return (
    <Dialog open={block !== null} onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('money.email.reusable.saveTitle')} closeLabel={t('shell.close')} data-testid="save-block-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {error?.beyond('name') ? <Notice tone="danger" title={t('money.email.refused')} description={error.beyond('name')} /> : null}
          <FieldRow label={t('money.email.name')} htmlFor="save-block-name" error={error?.fieldMessage('name') ?? null}>
            <Input id="save-block-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} data-testid="save-block-name" />
          </FieldRow>
          <div className="flex justify-end gap-2 pt-2">
            <Button type="button" variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={busy || !name.trim()} data-testid="save-block-submit">
              <Icon icon={Bookmark} size="sm" />
              {t('money.email.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function PlacementPanel({ saved, onEditEverywhere, onDetach, busy }: { saved: SavedBlock | null; onEditEverywhere: () => void; onDetach: () => void; busy: boolean }) {
  const { t } = useApp();
  if (!saved) return <Notice tone="warning" title={t('money.email.canvas.placedMissing')} />;
  return (
    <div className="flex flex-col gap-3" data-testid="placement-panel">
      <p className="text-body-medium text-text">{saved.name}</p>
      <Button onClick={onEditEverywhere} data-testid="placement-edit">
        <Icon icon={Pencil} size="sm" />
        {t('money.email.reusable.editEverywhere')}
      </Button>
      <Button variant="ghost" disabled={busy} onClick={onDetach} data-testid="placement-detach">
        <Icon icon={Unlink} size="sm" />
        {t('money.email.reusable.detach')}
      </Button>
    </div>
  );
}
