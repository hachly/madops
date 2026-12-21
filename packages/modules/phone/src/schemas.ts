// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import * as z from 'zod';

export const Ability = z.enum(['sms', 'mms', 'voice']);
export type Ability = z.output<typeof Ability>;
export const NumberType = z.enum(['local', 'mobile', 'toll-free']);
export type NumberType = z.output<typeof NumberType>;
