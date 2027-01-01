// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import * as z from 'zod';
export const Colour = z.string().regex(/^#[0-9a-fA-F]{6}$/);
export const Colours = z.object({ primary: Colour, accent: Colour.optional(), background: Colour.optional() });
export type Colours = z.output<typeof Colours>;

export const LAYOUTS = ['side', 'top'] as const;
export const Layout = z.object({ kind: z.enum(LAYOUTS), collapsed: z.boolean() });
export type Layout = z.output<typeof Layout>;
