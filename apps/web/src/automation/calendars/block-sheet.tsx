// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Dialog, DialogContent, Icon, Mono, Notice } from '@mados/ui';
import { CalendarOff, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../shared/act.tsx';
import { PersonName } from '../../shared/people.tsx';
import { useVisitTime } from '../../shared/visit-time.ts';
import { wallClock } from './calendar-layout.ts';
import { StillBooked } from './still-booked.tsx';
import type { CalendarRow } from './types.ts';

export interface BlockShown {
  id: string;
  title: string;
  userId: string | null;
  calendarId: string | null;
  resourceId: string | null;
  start: string;
  end: string;
  repeats: boolean;
  fixed: boolean;
}

export function BlockSheet({ block, calendars, onClose }: { block: BlockShown | null; calendars: readonly CalendarRow[]; onClose: () => void }) {
  const { t, prefs, format } = useApp();
  const act = useAct();
  const visitTime = useVisitTime();
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const remove = async () => {
    if (!block) return;
    setBusy(true);
    setError(null);
    const removed = await act({
      tool: 'calendars.blocks.delete',
      input: { id: block.id },
      done: () => t('calendars.block.deleted'),
      refresh: ['calendars.blocks.list', 'calendars.slots.list'],
      onError: (refused) => (setError(refused.message), true),
    });
    setBusy(false);
    if (removed) onClose();
  };
  const calendar = calendars.find((c) => c.id === block?.calendarId);
  const two = block && calendars.filter((c) => c === calendar || [...c.assignment.userIds, ...(c.resources?.resourceIds ?? [])].includes(block.userId ?? block.resourceId ?? '')).map((c) => visitTime(c.id, block.start, block.end)).find(Boolean);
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
            {two ? <Mono className="text-body text-text">{two.there}</Mono> : null}
            <p className="text-body text-text-secondary">
              {block.userId ? <PersonName userId={block.userId} /> : calendar ? t('calendars.block.wholeCalendar', { name: calendar.name }) : null}
            </p>
            {block.fixed && block.userId ? null : (
              <StillBooked from={wallClock(block.start, prefs.timeZone).date} to={wallClock(block.end, prefs.timeZone).date} zone={prefs.timeZone} block={block} ownOnly={block.fixed} data-testid="block-booked" />
            )}
            {error ? <Notice tone="danger" title={t('calendars.booking.refused')} description={error} /> : null}
            {block.fixed ? null : (
              <div className="flex justify-end gap-2">
                <Button variant="danger" disabled={busy} onClick={() => void remove()} data-testid="block-delete">
                  <Icon icon={Trash2} size="sm" />
                  {block.repeats ? t('calendars.block.deleteSeries') : t('calendars.block.delete')}
                </Button>
              </div>
            )}
          </div>
        ) : null}
      </DialogContent>
    </Dialog>
  );
}
