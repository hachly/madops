// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Composition } from './compose.ts';

export interface Install {
  accountId: string;
  brandId: string;
}

export async function ensureInstall(composition: Composition, appHost: string): Promise<Install> {
  const migrator = composition.pools.migrator;
  let install = (await migrator.query<{ id: string; brand_id: string | null }>("SELECT a.id, (SELECT b.id FROM brands b WHERE b.account_id = a.id AND b.is_default) AS brand_id FROM accounts a WHERE a.kind = 'install'")).rows[0];
  if (!install) {
    const made = await migrator.query<{ id: string }>("INSERT INTO accounts (id, name, kind) VALUES (gen_random_uuid(), 'madOps', 'install') ON CONFLICT DO NOTHING RETURNING id");
    const id = made.rows[0]?.id ?? (await migrator.query<{ id: string }>("SELECT id FROM accounts WHERE kind = 'install'")).rows[0]?.id;
    if (!id) throw new Error('the install Account could not be made');
    install = { id, brand_id: null };
  }
  if (!install.brand_id) {
    const brand = await migrator.query<{ id: string }>("INSERT INTO brands (account_id, id, name, is_default) VALUES ($1, gen_random_uuid(), 'madOps', true) RETURNING id", [install.id]);
    install = { ...install, brand_id: brand.rows[0]?.id ?? null };
  }
  const brandId = install.brand_id;
  if (!brandId) throw new Error("the install Account's Brand could not be made");
  const { rows: served } = await migrator.query('SELECT 1 FROM identity.hosts WHERE host = $1 AND removed_at IS NULL', [appHost]);
  if (served.length === 0) await composition.provisionHost({ accountId: install.id, brandId, host: appHost });
  return { accountId: install.id, brandId };
}
