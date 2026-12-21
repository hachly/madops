// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useApi } from '../api/api-context.tsx';
import type { ToolInput, ToolName, ToolOutput } from '../api/tools.generated.ts';
import { useChange } from '../records/page/side-cards.tsx';
import { CONVERSATION_READS } from './types.ts';

export function useConversationChange() {
  const api = useApi();
  const change = useChange();
  return <N extends ToolName>(tool: N, input: ToolInput<N>, done: string, answered?: (result: ToolOutput<N>) => void) =>
    change({
      tool,
      input,
      done,
      after: (result) => {
        if (result !== null) answered?.(result);
        api.cache.invalidate(...CONVERSATION_READS, 'tickets.get');
      },
    });
}
