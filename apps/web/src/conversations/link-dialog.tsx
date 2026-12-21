// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useMemo, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { usePipelines } from '../opportunities/shared.tsx';
import { companyKind, contactKind, customObjectKind, opportunityKind, projectKind } from '../records/kinds.ts';
import { CONVERSATION_LINK_READS } from '../records/page/conversation-links.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import type { RecordKindConfig } from '../records/types.ts';
import { RecordPicker } from '../shared/record-picker.tsx';

export function LinkToRecordDialog({ conversationId, messageId, onClose }: { conversationId: string; messageId: string | null; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const pipelines = usePipelines();
  const objects = useToolQuery('custom-objects.list', {});
  const kinds = useMemo<RecordKindConfig[]>(
    () => [companyKind, opportunityKind(pipelines.data?.pipelines ?? []), projectKind, contactKind, ...(objects.data?.objects ?? []).filter((o) => o.deletedAt === null).map(customObjectKind)],
    [pipelines.data, objects.data],
  );
  const [kindName, setKindName] = useState(companyKind.kind);
  const [recordId, setRecordId] = useState<string | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const kind = kinds.find((k) => k.kind === kindName) ?? companyKind;
  const link = async () => {
    if (!recordId) return;
    setError(null);
    const made = await change({
      tool: 'records.conversation-links.add',
      input: { conversationId, recordId, ...(messageId ? { messageIds: [messageId] } : {}) },
      done: messageId ? t('conversations.link.messageLinked') : t('conversations.link.linked'),
      after: () => api.cache.invalidate(...CONVERSATION_LINK_READS),
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (made) onClose();
  };
  return (
    <Dialog open onOpenChange={(open) => (open ? null : onClose())}>
      <DialogContent
        title={messageId ? t('conversations.link.messageTitle') : t('conversations.link.title')}
        closeLabel={t('shell.close')}
        data-testid="link-record-dialog"
      >
        <form
          className="flex flex-col gap-1"
          onSubmit={(e) => {
            e.preventDefault();
            void link();
          }}
        >
          {error ? <Notice tone="danger" title={t('conversations.link.refused')} description={error.message} /> : null}
          <FieldRow label={t('conversations.link.kind')} htmlFor="link-kind">
            <Select value={kindName} onValueChange={(next) => (setKindName(next), setRecordId(null))}>
              <SelectTrigger id="link-kind" data-testid="link-kind">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {kinds.map((k) => (
                  <SelectItem key={k.kind} value={k.kind} data-testid={`link-kind-${k.kind}`}>
                    {k.names?.one ?? t(k.words.one)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          <FieldRow label={t('conversations.link.record')} htmlFor="link-record">
            <RecordPicker key={kind.kind} id="link-record" kind={kind} label={t('conversations.link.record')} value={recordId} onChange={(id) => setRecordId(id)} />
          </FieldRow>
          <div className="flex justify-end gap-2 pt-3">
            <Button type="button" variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={!recordId} data-testid="link-record-save">
              {t('conversations.link.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
