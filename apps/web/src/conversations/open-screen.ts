// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useEffect } from 'react';
import { ReadCache, useApi, useToolQuery } from '../api/api-context.tsx';
import { preloadable } from '../routes/intent.ts';
import { loadConversation } from '../routes/screens.ts';
import { threadInput } from './types.ts';

export const { View: Open, prepare: prepareOpen } = preloadable(async () => (await loadConversation()).Open);

export function useOpenConversation(conversationId: string, channel: string | undefined, preview = false) {
  const api = useApi();
  const opened = useToolQuery('conversations.get', preview ? { id: conversationId, markRead: false } : { id: conversationId });
  const isEmail = channel === 'email' || channel === 'feedback';
  useEffect(() => {
    const input = threadInput(conversationId);
    api.cache.prepare(ReadCache.key('conversations.messages.list', input), () => api.call('conversations.messages.list', input));
    if (isEmail) api.cache.prepare(ReadCache.key('email-domains.list', {}), () => api.call('email-domains.list', {}));
  }, [api, conversationId, isEmail]);
  return opened;
}
