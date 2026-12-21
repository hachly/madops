// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useSyncExternalStore } from 'react';
import { PHONE_QUERY } from './phone-query.ts';

export { PHONE_QUERY };

function subscribe(change: () => void): () => void {
  const query = window.matchMedia(PHONE_QUERY);
  query.addEventListener('change', change);
  return () => query.removeEventListener('change', change);
}

export function usePhone(): boolean {
  return useSyncExternalStore(
    subscribe,
    () => window.matchMedia(PHONE_QUERY).matches,
    () => false,
  );
}
