// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useState, type ReactNode } from 'react';
import { useApp } from '../app-context.tsx';
import { useAct } from '../money/common.tsx';
import { ConfirmDialog } from '../money/payments/list-parts.tsx';
import type { LiveAgent } from './types.ts';

type Going = Pick<LiveAgent, 'id' | 'name' | 'status'>;

export function useDeleteAgent(after?: () => void): { remove: (agent: Going) => void; dialog: ReactNode } {
  const { t } = useApp();
  const act = useAct();
  const [asking, setAsking] = useState<Going | null>(null);
  const go = async (agent: Going) => {
    setAsking(null);
    if (await act({ tool: 'live-ai-agents.delete', input: { id: agent.id }, done: () => t('ai.list.deleted', { name: agent.name }), refresh: ['live-ai-agents.list'] })) after?.();
  };
  return {
    remove: (agent) => (agent.status === 'live' ? setAsking(agent) : void go(agent)),
    dialog: asking ? (
      <ConfirmDialog
        open
        title={t('ai.agent.deleteLive.title', { name: asking.name })}
        description={t('ai.agent.deleteLive.description')}
        confirm={t('ai.list.delete')}
        keep={t('records.cancel')}
        onConfirm={() => void go(asking)}
        onClose={() => setAsking(null)}
        testId="delete-live-agent"
      />
    ) : null,
  };
}
