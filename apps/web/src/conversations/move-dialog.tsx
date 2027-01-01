// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import { Button, ChoiceCards, Dialog, DialogContent, FieldRow, Notice } from '@mados/ui';
import { useNavigate } from '@tanstack/react-router';
import { MessageSquare, MessagesSquare } from 'lucide-react';
import { useState } from 'react';
import { useApi } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { contactKind } from '../records/kinds.ts';
import { useChange } from '../records/page/side-cards.tsx';
import type { RecordRow } from '../records/types.ts';
import { RecordPicker } from '../shared/record-picker.tsx';
import { placeMessage } from './thread-read.ts';
import { CONVERSATION_READS, type Message } from './types.ts';

export const reachOf = (row: RecordRow): string | undefined => [row['phone'], row['email']].find((value): value is string => typeof value === 'string' && value !== '');

export function MoveMessageDialog({ message, onClose }: { message: Message; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const navigate = useNavigate();
  const [contact, setContact] = useState<RecordRow | null>(null);
  const [much, setMuch] = useState<'one' | 'later'>('one');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const address = message.direction === 'outbound' ? message.to[0] : message.from;
  const move = async () => {
    if (!contact) return;
    setError(null);
    setBusy(true);
    const moved = await change({
      tool: 'conversations.messages.move',
      input: { id: message.id, contactId: contact.id, ...(much === 'later' ? { andLater: true } : {}) },
      done: t('conversations.move.done', { name: contactKind.name(contact) || t('records.unnamed') }),
      after: (result) => {
        for (const id of result?.messageIds ?? []) placeMessage(api, { id, deletedAt: message.at });
        api.cache.invalidate(...CONVERSATION_READS, 'tickets.get', 'records.timeline.list', 'files.list');
      },
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
    if (!moved) return;
    onClose();
    if (moved.emptied) void navigate({ to: '/s/$subAccountId/conversations/$conversationId', params: { subAccountId: api.subAccountId, conversationId: moved.conversationId } });
  };
  return (
    <Dialog open onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent title={t('conversations.move.title')} closeLabel={t('shell.close')} data-testid="move-message-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void move();
          }}
        >
          {error ? <Notice tone="danger" title={t('conversations.move.refused')} description={error.message} /> : null}
          <FieldRow label={t('conversations.move.who')} htmlFor="move-contact">
            <RecordPicker id="move-contact" kind={contactKind} label={t('conversations.move.who')} value={contact?.id ?? null} hint={reachOf} onChange={(_, row) => setContact(row)} />
          </FieldRow>
          {address ? (
            <ChoiceCards
              rows
              label={t('conversations.move.howMuch')}
              value={much}
              onValueChange={(next) => setMuch(next as 'one' | 'later')}
              itemTestId={(value) => `move-${value}`}
              options={[
                { value: 'one', icon: MessageSquare, title: t('conversations.move.one') },
                { value: 'later', icon: MessagesSquare, title: t('conversations.move.later'), description: t('conversations.move.laterHint', { address: displayPhone(address) }) },
              ]}
            />
          ) : null}
          <div className="flex justify-end gap-2 pt-1">
            <Button type="button" variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={!contact || busy} data-testid="move-message-save">
              {t('conversations.move.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
