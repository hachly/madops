// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, Icon, Mono, Notice } from '@mados/ui';
import { CalendarOff, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useApi } from '../../api/api-context.tsx';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { PersonName } from '../../shared/people.tsx';
import { useToast } from '../../shell/toasts.tsx';
import type { CalendarRow } from './types.ts';

export interface BlockShown {
  id: string;
  title: string;
  userId: string | null;
  calendarId: string | null;
  start: string;
  end: string;
  repeats: boolean;
}

export function BlockSheet({ block, calendars, onClose }: { block: BlockShown | null; calendars: readonly CalendarRow[]; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const remove = async () => {
    if (!block) return;
    setBusy(true);
    setError(null);
    try {
      const { entryId } = await api.change('calendars.blocks.delete', { id: block.id });
      api.cache.invalidate('calendars.blocks.list', 'calendars.slots.list');
      toast({
        message: t('calendars.block.deleted'),
        ...(entryId ? { actionLabel: t('records.undo'), onAction: () => void api.call('activity-log.undo', { entryId }).then(() => api.cache.invalidate('calendars.blocks.list', 'calendars.slots.list')) } : {}),
      });
      onClose();
    } catch (caught) {
      setError(caught instanceof ToolCallError ? caught.message : String(caught));
    } finally {
      setBusy(false);
    }
  };
  const calendar = calendars.find((c) => c.id === block?.calendarId);
  return (
    <Dialog open={block !== null} onOpenChange={(open) => (open ? null : (setError(null), onClose()))}>
      <DialogContent title={block?.title || t('calendars.block.name')} closeLabel={t('shell.close')} data-testid="block-sheet">
        {block ? (
          <div className="flex flex-col gap-4">
            {block.title || block.repeats ? (
              <div className="flex flex-wrap items-center gap-2">
                {block.title ? (
                  <Badge tone="neutral">
                    <Icon icon={CalendarOff} size="xs" />
                    {t('calendars.block.name')}
                  </Badge>
                ) : null}
                {block.repeats ? <Badge tone="neutral">{t('calendars.drawer.repeats')}</Badge> : null}
              </div>
            ) : null}
            <Mono className="text-body text-text" data-testid="block-time">
              {format.dateTime(new Date(block.start))}
              {' – '}
              {format.zonedTime(new Date(block.end))}
            </Mono>
            <p className="text-body text-text-secondary">
              {block.userId ? <PersonName userId={block.userId} /> : calendar ? t('calendars.block.wholeCalendar', { name: calendar.name }) : null}
            </p>
            {error ? <Notice tone="danger" title={t('calendars.booking.refused')} description={error} /> : null}
            <div className="flex justify-end gap-2">
              <Button variant="danger" disabled={busy} onClick={() => void remove()} data-testid="block-delete">
                <Icon icon={Trash2} size="sm" />
                {block.repeats ? t('calendars.block.deleteSeries') : t('calendars.block.delete')}
              </Button>
            </div>
          </div>
        ) : null}
      </DialogContent>
    </Dialog>
  );
}
