// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ReactNode } from 'react';
import { InTimeZone } from '../app-context.tsx';
import { useBusinessZone } from './business-zone.ts';

export function InBusinessZone({ children }: { children: ReactNode }) {
  const { zone, loading } = useBusinessZone();
  return loading ? null : <InTimeZone zone={zone}>{children}</InTimeZone>;
}
