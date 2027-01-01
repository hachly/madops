// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import * as z from 'zod';

export * from './wall-clock.ts';

export const BoundedLocalDate = z.iso.date();

export const BoundedInstant = z.iso.datetime();

export const BoundedOffsetInstant = z.iso.datetime({ offset: true });
