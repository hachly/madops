// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent } from '@mados/ui';
import { useBlocker } from '@tanstack/react-router';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useApp } from '../app-context.tsx';

interface GuardOptions {
  closing?: () => boolean;
  place?: (search: Record<string, unknown>) => unknown;
  settled?: boolean;
  save?: () => Promise<boolean>;
  description?: string | undefined;
}

interface LeaveGuard {
  question: ReactNode;
  ask: (leave: () => void) => void;
  release: () => void;
}

export function useLeaveGuard(unsaved: () => boolean | Promise<boolean>, { closing, place, settled = false, save, description }: GuardOptions = {}): LeaveGuard {
  const { t } = useApp();
  const latest = useRef({ unsaved, closing, place });
  latest.current = { unsaved, closing, place };
  const released = useRef(false);
  const [waiting, setWaiting] = useState<(() => void) | null>(null);
  const blocker = useBlocker({
    shouldBlockFn: ({ current, next }) => {
      const now = latest.current;
      const placeOf = (search: object) => now.place?.(search as Record<string, unknown>);
      const moves = current.pathname !== next.pathname || placeOf(current.search) !== placeOf(next.search);
      return moves && !released.current && now.unsaved();
    },
    enableBeforeUnload: () => !released.current && (latest.current.closing ?? latest.current.unsaved)() === true,
    withResolver: true,
  });
  useEffect(() => {
    if (blocker.status === 'blocked' && settled) blocker.proceed();
  }, [blocker, settled]);
  const go = waiting ?? (blocker.status === 'blocked' && !settled ? blocker.proceed : null);
  const stay = () => {
    setWaiting(null);
    blocker.reset?.();
  };
  const leave = () => {
    setWaiting(null);
    go?.();
  };
  return {
    ask: (then) => (!released.current && unsaved() === true ? setWaiting(() => then) : then()),
    release: () => {
      released.current = true;
    },
    question: (
      <Dialog open={go !== null} onOpenChange={(open) => (open ? null : stay())}>
        <DialogContent title={t('leave.title')} {...(description ? { description } : {})} closeLabel={t('shell.close')} data-testid="editor-leave">
          <div className="flex flex-wrap justify-end gap-2">
            <Button variant="ghost" onClick={stay} data-testid="editor-keep">
              {t('leave.stay')}
            </Button>
            <Button variant="danger" onClick={leave} data-testid="editor-discard">
              {t('leave.discard')}
            </Button>
            {save ? (
              <Button variant="primary" onClick={() => void save().then((saved) => (saved ? leave() : stay()))} data-testid="editor-save-leave">
                {t('leave.save')}
              </Button>
            ) : null}
          </div>
        </DialogContent>
      </Dialog>
    ),
  };
}
