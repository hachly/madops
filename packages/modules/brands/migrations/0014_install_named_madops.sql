-- Copyright (c) 2026 Hachly Limited and contributors
-- SPDX-License-Identifier: AGPL-3.0-only
-- Additional terms: see LICENSE-EXCEPTION.md and NOTICE

-- madOS is now madOps. The install's own Account and its default Brand take the new name, but
-- only where they still carry the old default: a name an Operator chose stays as it is.
UPDATE public.accounts SET name = 'madOps' WHERE kind = 'install' AND name = 'madOS';

UPDATE public.brands b SET name = 'madOps'
  FROM public.accounts a
 WHERE a.id = b.account_id AND a.kind = 'install' AND b.is_default AND b.name = 'madOS';
