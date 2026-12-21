// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { type Dispatcher } from '@mados/engine';

export interface HarnessDispatcher {
  readonly dispatcher: Dispatcher;
  settle(): Promise<void>;
  move(ms: number): Promise<void>;
  stop(): Promise<void>;
}
