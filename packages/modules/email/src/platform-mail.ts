// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Pool } from 'pg';
import { parseNotice, type Notice } from './notices.ts';

export async function platformMailNotice(system: Pick<Pool, 'query'>, payload: string): Promise<void> {
  const notice = parseNotice(payload);
  if (notice !== null && (notice.type === 'bounced' || notice.type === 'complained')) await suppressPlatformMail(system, notice);
}

export interface PlatformMailSuppression {
  reason: 'bounce' | 'complaint';
  bounceKind: string | null;
  at: Date;
}

export async function suppressPlatformMail(system: Pick<Pool, 'query'>, notice: Notice): Promise<number> {
  const named = [...new Set((notice.recipients ?? []).map((a) => a.trim().toLowerCase()).filter((a) => a.indexOf('@') > 0))];
  if (notice.type === 'bounced' && notice.undetermined) {
    const listed = await undeterminedOften(system, named, notice.feedbackId ?? notice.id);
    if (listed.length === 0) return 0;
    await system.query(
      `INSERT INTO public.email_platform_mail_suppressions (address, reason, bounce_kind, event_id)
       SELECT unnest($1::text[]), 'bounce', 'undetermined', $2
       ON CONFLICT (address) DO UPDATE SET reason = EXCLUDED.reason, bounce_kind = EXCLUDED.bounce_kind, at = EXCLUDED.at, event_id = EXCLUDED.event_id
         WHERE email_platform_mail_suppressions.reason = 'complaint'`,
      [listed, notice.id],
    );
    return listed.length;
  }
  const reason = notice.type === 'complained' ? 'complaint' : notice.type === 'bounced' && notice.bounce !== 'temporary' ? 'bounce' : null;
  if (reason === null) return 0;
  const addresses = named;
  if (addresses.length === 0) return 0;
  await system.query(
    `INSERT INTO public.email_platform_mail_suppressions (address, reason, bounce_kind, event_id)
     SELECT unnest($1::text[]), $2, $3, $4
     ON CONFLICT (address) DO UPDATE SET reason = EXCLUDED.reason, bounce_kind = EXCLUDED.bounce_kind, at = EXCLUDED.at, event_id = EXCLUDED.event_id
       WHERE email_platform_mail_suppressions.reason = 'complaint' AND EXCLUDED.reason = 'bounce'`,
    [addresses, reason, reason === 'bounce' ? notice.bounce : null, notice.id],
  );
  return addresses.length;
}

export const UNDETERMINED_LIMIT = 3;
const UNDETERMINED_DAYS = 14;

async function undeterminedOften(system: Pick<Pool, 'query'>, addresses: readonly string[], eventId: string): Promise<string[]> {
  if (addresses.length === 0) return [];
  await system.query('INSERT INTO public.email_platform_mail_undetermined (address, event_id) SELECT unnest($1::text[]), $2 ON CONFLICT DO NOTHING', [addresses, eventId]);
  const { rows } = await system.query<{ address: string }>(
    `SELECT address FROM public.email_platform_mail_undetermined
      WHERE address = ANY ($1::text[]) AND at > now() - make_interval(days => $2)
      GROUP BY address HAVING count(*) >= $3`,
    [addresses, UNDETERMINED_DAYS, UNDETERMINED_LIMIT],
  );
  return rows.map((r) => r.address);
}

export async function platformMailSuppressed(system: Pick<Pool, 'query'>, addresses: readonly string[]): Promise<Map<string, PlatformMailSuppression>> {
  const wanted = [...new Set(addresses.map((a) => a.trim().toLowerCase()))];
  const out = new Map<string, PlatformMailSuppression>();
  if (wanted.length === 0) return out;
  const { rows } = await system.query<{ address: string; reason: 'bounce' | 'complaint'; bounce_kind: string | null; at: Date }>(
    'SELECT address, reason, bounce_kind, at FROM public.email_platform_mail_suppressions WHERE address = ANY ($1::text[])',
    [wanted],
  );
  for (const r of rows) out.set(r.address, { reason: r.reason, bounceKind: r.bounce_kind, at: r.at });
  return out;
}
