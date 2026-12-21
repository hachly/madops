// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { UNSET_NEUTRAL_DOMAIN, canonicalSystemEmails, productName, type SystemEmailOverrides } from '@mados/shared';
import type { Pool } from 'pg';
import { neutralHostFor, systemSender, type SystemSender } from './store.ts';
export { neutralHostFor };

const DEFAULT_NEUTRAL_DOMAIN = UNSET_NEUTRAL_DOMAIN;

export function brandSender(options: { migrator: Pool; neutralDomain?: string; key?: Buffer; imageOrigin?: string }): (accountId: string, subAccountId: string | null, brandId?: string) => Promise<SystemSender | null> {
  const neutralDomain = options.neutralDomain ?? DEFAULT_NEUTRAL_DOMAIN;
  const images = options.key === undefined ? {} : { key: options.key, imageOrigin: options.imageOrigin ?? `https://images.${neutralDomain}` };
  return (accountId, subAccountId, brandId) => systemSender(options.migrator, { neutralDomain, ...images }, accountId, subAccountId, brandId);
}

export function brandSystemEmails(options: { migrator: Pool }): (accountId: string, brandId: string) => Promise<SystemEmailOverrides> {
  return async (accountId, brandId) => {
    const { rows } = await options.migrator.query<{ system_emails: unknown }>(
      `SELECT s.system_emails FROM brand_settings s JOIN brand_plan_access p USING (account_id, brand_id)
        WHERE s.account_id = $1 AND s.brand_id = $2 AND s.deleted_at IS NULL AND p.full_branding`,
      [accountId, brandId],
    );
    return canonicalSystemEmails(rows[0]?.system_emails);
  };
}

export function brandPaymentAccount(options: { migrator: Pool }): (accountId: string, subAccountId: string) => Promise<string | null> {
  return async (accountId, subAccountId) => {
    const { rows } = await options.migrator.query<{ id: string | null }>(
      `SELECT s.payment_account_id::text AS id FROM public.sub_accounts sa
         JOIN brand_settings s ON s.account_id = sa.account_id AND s.brand_id = sa.brand_id AND s.deleted_at IS NULL
        WHERE sa.id = $1 AND sa.account_id = $2`,
      [subAccountId, accountId],
    );
    return rows[0]?.id ?? null;
  };
}

export function signInRecipient(migrator: Pool, installHosts: readonly string[]): (ask: { origin: string | null; subAccountId: string; userId: string | null }) => Promise<{ product: string; subAccount: string; account: string; user: string | null } | null> {
  return async (ask) => {
    const host = ask.origin === null ? null : new URL(ask.origin).host;
    if (host !== null && installHosts.includes(host)) return null;
    const { rows } = await migrator.query<{ held: boolean; product: string | null; sub_account: string | null; account: string | null; started_by: string | null }>(
      `SELECT EXISTS (SELECT 1 FROM public.brand_settings s WHERE s.neutral_host = $3 AND s.deleted_at IS NULL) AS held,
              b.name AS product, sa.name AS sub_account, a.name AS account, u.name || ' (' || u.email || ')' AS started_by
         FROM (SELECT $1::uuid AS id) asked
         LEFT JOIN public.sub_accounts sa ON sa.id = asked.id
         LEFT JOIN public.accounts a ON a.id = sa.account_id
         LEFT JOIN public.brands b ON b.account_id = sa.account_id AND b.id = sa.brand_id
         LEFT JOIN public.users u ON u.account_id = sa.account_id AND u.id = $2::uuid`,
      [ask.subAccountId, ask.userId, host],
    );
    const row = rows[0];
    if (row?.held) return null;
    return { product: row?.product ?? productName(), subAccount: row?.sub_account ?? 'Unknown', account: row?.account ?? 'Unknown', user: row?.started_by ?? null };
  };
}
