-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

UPDATE public.accounts SET name = 'madOps' WHERE kind = 'install' AND name = 'madOS';

UPDATE public.brands b SET name = 'madOps'
  FROM public.accounts a
 WHERE a.id = b.account_id AND a.kind = 'install' AND b.is_default AND b.name = 'madOS';
