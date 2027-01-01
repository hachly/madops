// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Suspense, type ComponentProps } from 'react';
import { preloadable } from '../../routes/intent.ts';
import type { EmailWays as Ways } from './email-ways.tsx';

const { View, prepare } = preloadable(async () => (await import('./email-ways.tsx')).EmailWays);

export { prepare as prepareEmailField };

export function EmailField(props: ComponentProps<typeof Ways>) {
  return (
    <Suspense fallback={<div className="min-h-40" aria-busy />}>
      <View {...props} />
    </Suspense>
  );
}
