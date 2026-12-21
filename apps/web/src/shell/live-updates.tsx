// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useEffect } from 'react';
import { useApi } from '../api/api-context.tsx';
import { liveRefresh } from '../api/live-refresh.ts';
import { followLive } from '../api/live.ts';

export function LiveUpdates() {
  const { call, cache, subAccountId } = useApi();
  useEffect(() => {
    const refresh = liveRefresh(cache, () => document.hidden);
    document.addEventListener('visibilitychange', refresh.shown);
    const stop = followLive({
      tokens: () => call('live-updates.token', {}),
      onChange: (notice) => {
        refresh.changed(notice);
        if (notice) cache.noticed(notice);
      },
      onSubscribed: () => cache.noticed(null),
    });
    return () => {
      stop();
      refresh.stop();
      document.removeEventListener('visibilitychange', refresh.shown);
    };
  }, [call, cache, subAccountId]);
  return null;
}
