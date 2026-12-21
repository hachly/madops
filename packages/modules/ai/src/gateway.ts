// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { type ModelKind } from './ports.ts';

export type ModelChoice = Readonly<Record<ModelKind, string>>;
