// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent } from '@mados/ui';
import { UserX } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { ContactName, ReadState } from '../../money/common.tsx';

const SHOWN = 200;

export function NotDone({ jobId, count }: { jobId: string; count: number }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  const job = useToolQuery('records.bulk.get', open ? { id: jobId, results: true } : null);
  const left = (job.data?.results ?? []).filter((r) => r.outcome === 'skipped' || r.outcome === 'failed');
  if (count === 0) return null;
  return (
    <>
      <Button size="sm" variant="ghost" onClick={() => setOpen(true)} data-testid="not-done">
        {t('records.bulk.notDone')}
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent title={t('records.bulk.notDone.title')} closeLabel={t('shell.close')} data-testid="not-done-list">
          <ReadState query={job} empty={() => left.length === 0} icon={UserX} emptyTitle={t('marketing.results.noOne')} testId="not-done-list">
            {() => (
              <div className="flex flex-col gap-3">
                <ul className="flex max-h-80 flex-col divide-y divide-border overflow-y-auto rounded-md border border-border">
                  {left.slice(0, SHOWN).map((r) => (
                    <li key={r.recordId} className="flex flex-col px-2 py-1.5 text-body text-text">
                      <ContactName id={r.recordId} />
                      <span className="text-small text-text-secondary">{r.reason}</span>
                    </li>
                  ))}
                </ul>
                {left.length > SHOWN ? <p className="text-small text-text-muted">{t('marketing.more', { count: left.length - SHOWN })}</p> : null}
              </div>
            )}
          </ReadState>
        </DialogContent>
      </Dialog>
    </>
  );
}
