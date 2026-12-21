// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { CONVERSATION_READS } from '../../conversations/types.ts';
import { numberLabel } from './types.ts';
import { useToast } from '../../shell/toasts.tsx';
import { displayPhone } from '@mados/shared/phone';

export interface DropRecording {
  id: string;
  name: string;
  script: string;
}

const DEFAULT_NUMBER = 'default';

export function DropDialog({ contactId, open, onClose }: { contactId: string; open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const recordings = useToolQuery('voicemail-drops.recordings.list', { limit: 100 });
  const numbers = useToolQuery('phone-numbers.list', {});
  const [picked, setPicked] = useState<string | null>(null);
  const [from, setFrom] = useState<string>(DEFAULT_NUMBER);
  const [problem, setProblem] = useState<string | null>(null);
  const [sending, setSending] = useState(false);
  const list = recordings.data?.recordings ?? [];
  const recordingId = picked ?? list[0]?.id ?? null;
  const callers = (numbers.data?.numbers ?? []).filter((n) => n.status === 'active' && n.canCall);
  const selectedLine = from === DEFAULT_NUMBER ? callers.find((n) => n.default) ?? callers[0] : callers.find((n) => n.id === from);
  const callControl = selectedLine?.voiceMode === 'telnyx-call-control';
  const chosen = list.find((r) => r.id === recordingId);

  const send = async () => {
    if (!recordingId || numbers.loading || callControl) return;
    setProblem(null);
    setSending(true);
    try {
      const { data } = await api.change('voicemail-drops.send', { contactId, recordingId, ...(from === DEFAULT_NUMBER ? {} : { channelAccountId: from }) });
      api.cache.invalidate(...CONVERSATION_READS);
      if (data.status === 'blocked' || data.status === 'failed') {
        setProblem(data.statusDetail ?? t('messaging.drop.notLeft'));
        return;
      }
      toast({ message: t('messaging.drop.sent', { name: chosen?.name ?? '' }) });
      onClose();
    } catch (error) {
      setProblem(error instanceof ToolCallError ? error.message : String(error));
    } finally {
      setSending(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={t('messaging.drop.title')} closeLabel={t('shell.close')} className="max-w-lg">
        <div className="flex flex-col gap-3" data-testid="drop-dialog">
          {callControl ? <p className="text-small text-text-secondary">{t(callers.some((n) => n.voiceMode !== 'telnyx-call-control') ? 'messaging.drop.callControl' : 'messaging.drop.telnyxOnly')}</p> : null}
          {recordings.data && list.length === 0 && !callControl ? <Notice tone="info" title={t('messaging.drop.none')} description={t('messaging.drop.noneHint')} /> : null}
          {list.length ? (
            <>
              <FieldRow label={t('messaging.drop.recording')}>
                <Select value={recordingId ?? undefined} onValueChange={setPicked}>
                  <SelectTrigger aria-label={t('messaging.drop.recording')} data-testid="drop-recording">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {list.map((r) => (
                      <SelectItem key={r.id} value={r.id}>
                        {r.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
              {chosen ? <p className="rounded-md border border-border bg-surface-subtle px-3 py-2 text-small text-text-secondary">{chosen.script}</p> : null}
              <FieldRow label={t('messaging.drop.from')}>
                <Select value={from} onValueChange={setFrom}>
                  <SelectTrigger aria-label={t('messaging.drop.from')} data-testid="drop-from">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={DEFAULT_NUMBER}>{t('messaging.drop.defaultNumber')}</SelectItem>
                    {callers.map((n) => (
                      <SelectItem key={n.id} value={n.id}>
                        {numberLabel(n.name, displayPhone(n.number), (name) => t('messaging.ivr.numberOption', { name, number: displayPhone(n.number) }))}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
              <p className="text-caption text-text-muted">{t('messaging.drop.hint')}</p>
            </>
          ) : null}
          {problem ? <Notice tone="danger" title={t('messaging.drop.notLeft')} description={problem} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!recordingId || numbers.loading || callControl || sending} onClick={() => void send()} data-testid="drop-send">
              {t('messaging.drop.send')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
