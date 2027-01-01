// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button } from '@mados/ui';
import { useSyncExternalStore } from 'react';
import { lostCalls } from '../api/visitor.ts';
import { useApp } from '../app-context.tsx';

export function LostConnection() {
  const { t } = useApp();
  const lost = useSyncExternalStore(lostCalls.watch, lostCalls.now);
  if (lost.length === 0) return null;
  const write = lost.some((call) => call.write);
  return (
    <div data-slot="toast" className="pointer-events-auto fixed inset-x-4 bottom-4 z-50 mx-auto flex max-w-100 flex-col gap-3 rounded-lg border border-border bg-surface p-4 shadow-dialog" data-testid="lost-connection">
      <div role="alert" className="flex flex-col gap-1">
        <p className="text-heading text-text">{t(write ? 'shared.connection.unsure' : 'shared.connection.lost')}</p>
        <p className="text-body text-text-secondary">{t(write ? 'shared.connection.unsureHint' : 'shared.connection.lostHint')}</p>
      </div>
      <Button variant="primary" className="self-start" disabled={lost.every((call) => call.again === null)} onClick={() => lost.forEach((call) => call.again?.())} data-testid="lost-connection-again">
        {t('shared.connection.again')}
      </Button>
    </div>
  );
}
