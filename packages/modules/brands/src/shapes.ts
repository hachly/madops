// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import * as z from 'zod';
import { Colours, Layout } from '@mados/shared/brand-look';

export { Colours, Layout };

export const IMAGE_TYPES = ['image/png', 'image/svg+xml', 'image/jpeg', 'image/x-icon', 'image/webp'] as const;
export const IMAGE_MAX_BASE64 = 3_400_000;
export const Image = z.object({ contentType: z.enum(IMAGE_TYPES), contentBase64: z.string().min(1).max(IMAGE_MAX_BASE64, 'A picture can be at most 2.5 MB.') });
export type Image = z.output<typeof Image>;
