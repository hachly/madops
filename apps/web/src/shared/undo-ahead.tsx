// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent } from '@mados/ui';
import { createContext, useCallback, useContext, useState, type ReactNode } from 'react';
import type { Api } from '../api/api-context.tsx';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { undoEntry, type UndoChoice, type UndoResult } from '../records/undo.ts';
import { InTheWayList, inTheWay } from './in-the-way.tsx';

type Answer = 'cancel' | 'keep' | null;
type Ask = (lines: string[], changed: boolean) => Promise<Answer>;

const AskContext = createContext<Ask | null>(null);

export function UndoAheadProvider({ children }: { children: ReactNode }) {
  const { t } = useApp();
  const [asked, setAsked] = useState<{ lines: string[]; changed: boolean; answer: (answer: Answer) => void } | null>(null);
  const ask = useCallback<Ask>((lines, changed) => new Promise((resolve) => setAsked((open) => { open?.answer(null); return { lines, changed, answer: resolve }; })), []);
  const close = (answer: Answer) => {
    asked?.answer(answer);
    setAsked(null);
  };
  return (
    <AskContext.Provider value={ask}>
      {children}
      <Dialog open={asked !== null} onOpenChange={(open) => (open ? null : close(null))}>
        <DialogContent title={t('records.undo')} description={t('records.bulk.ahead')} closeLabel={t('shell.close')} data-testid="undo-ahead">
          <div className="flex flex-col gap-3">
            <InTheWayList lines={asked?.lines ?? []} changed={asked?.changed} />
            <div className="flex flex-wrap justify-end gap-2">
              <Button onClick={() => close('keep')} data-testid="undo-ahead-keep">
                {t('records.bulk.ahead.keep')}
              </Button>
              <Button variant="danger" onClick={() => close('cancel')} data-testid="undo-ahead-cancel">
                {t('records.ahead.cancel')}
              </Button>
            </div>
          </div>
        </DialogContent>
      </Dialog>
    </AskContext.Provider>
  );
}

export function useUndoEntry(): (api: Api, entryId: string, tool?: string) => Promise<UndoResult | null> {
  const ask = useContext(AskContext);
  return useCallback(
    async (api, entryId, tool) => {
      let choice: UndoChoice = {};
      for (;;) {
        try {
          return await undoEntry(api, entryId, tool, choice);
        } catch (error) {
          const lines = error instanceof ToolCallError ? inTheWay(error, 'appointments') : null;
          if (!ask || !lines) throw error;
          const appointments = await ask(lines, choice.appointments !== undefined);
          if (appointments === null) return null;
          choice = appointments === 'cancel' ? { appointments, appointmentsShown: lines } : { appointments };
        }
      }
    },
    [ask],
  );
}
