// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input, Popover, PopoverContent, PopoverTrigger, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Gauge } from 'lucide-react';
import { useId, useState } from 'react';
import { useApp } from '../app-context.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import type { RecordRow } from '../records/types.ts';

const ACTIONS = ['add', 'subtract', 'set'] as const;
type Action = (typeof ACTIONS)[number];

export function EngagementScore({ row, canModify, onChanged }: { row: RecordRow; canModify: boolean; onChanged: () => void }) {
  const { t, format } = useApp();
  const change = useChange();
  const ids = useId();
  const [open, setOpen] = useState(false);
  const [action, setAction] = useState<Action>('add');
  const [points, setPoints] = useState('10');
  const [busy, setBusy] = useState(false);
  const [answered, setAnswered] = useState<number | null>(null);
  const kept = row['engagementScore'];
  const [read, setRead] = useState(kept);
  if (read !== kept) {
    setRead(kept);
    setAnswered(null);
  }
  if (typeof kept !== 'number') return null;
  const score = answered ?? kept;
  const amount = /^-?\d+$/.test(points.trim()) ? Number(points.trim()) : null;

  const apply = () => {
    if (amount === null) return;
    setBusy(true);
    const next = action === 'set' ? amount : score + (action === 'add' ? amount : -amount);
    void change({
      tool: 'contacts.engagement-score.modify',
      input: { id: row.id, action, points: amount },
      done: t('crm.engagementScore.changed', { score: format.number(next) }),
      after: (answer) => {
        setAnswered(answer ? answer.engagementScore : null);
        if (answer) setOpen(false);
        onChanged();
      },
    }).finally(() => setBusy(false));
  };

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button variant="ghost" size="sm" className="gap-1 px-1.5 text-text-secondary" aria-label={t('crm.engagementScore.label', { score: format.number(score) })} data-testid="engagement-score">
          <Gauge aria-hidden />
          <span className="tabular-nums text-text" data-testid="engagement-score-value">
            {format.number(score)}
          </span>
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="flex w-72 max-w-full flex-col gap-3" aria-label={t('crm.engagementScore.title')} data-testid="engagement-score-panel">
        <div className="flex items-baseline justify-between gap-2">
          <span className="text-heading text-text">{t('crm.engagementScore.title')}</span>
          <span className="text-title-md tabular-nums text-text">{format.number(score)}</span>
        </div>
        {canModify ? (
          <div className="flex flex-col gap-2">
            <div className="flex gap-2">
              <Select value={action} disabled={busy} onValueChange={(value) => setAction(value as Action)}>
                <SelectTrigger className="flex-1" id={`${ids}-action`} aria-label={t('crm.engagementScore.action')} data-testid="engagement-score-action">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {ACTIONS.map((a) => (
                    <SelectItem key={a} value={a}>
                      {t(`crm.engagementScore.action.${a}`)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <Input
                className="w-24"
                inputMode="numeric"
                aria-label={t(action === 'set' ? 'crm.engagementScore.score' : 'crm.engagementScore.points')}
                value={points}
                disabled={busy}
                onChange={(e) => setPoints(e.target.value.replace(/[^0-9-]/g, '').slice(0, 8))}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') apply();
                }}
                data-testid="engagement-score-points"
              />
            </div>
            <Button variant="primary" size="sm" disabled={busy || amount === null} onClick={apply} data-testid="engagement-score-apply">
              {t('crm.engagementScore.apply')}
            </Button>
          </div>
        ) : null}
      </PopoverContent>
    </Popover>
  );
}
