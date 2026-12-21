// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ToolErrorBody } from './errors.ts';

export const ORIGIN_REFUSED = 'This cannot be called from a page on';

export const refusedForOrigin = (error: ToolErrorBody): boolean => error.code === 'forbidden' && error.message.startsWith(ORIGIN_REFUSED);
