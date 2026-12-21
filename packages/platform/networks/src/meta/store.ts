// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type pg from 'pg';

export const LOOKUP_WAIT_SECONDS = 10 * 60;
const KEEP_DAYS = 7;

export interface SendStore {
  asked(ref: string, channel: string, account: string, multipart?: boolean): Promise<void>;
  named(ref: string, account: string, providerId: string): Promise<void>;
  lookup(ref: string, attemptAt?: number): Promise<{ providerId: string } | { unknown: true } | false | null>;
  part(account: string, providerId: string, ref: string): Promise<void>;
  ours(account: string, providerId: string): Promise<boolean>;
  firstPart(account: string, providerId: string): Promise<string | null>;
  sweep(): Promise<number>;
}

export function sendStore(system: pg.Pool): SendStore & { complete(ref: string, account: string): Promise<void> } {
  return {
    async asked(ref, channel, account, multipart = false) {
      await system.query(
        `INSERT INTO meta_messaging.sends (ref, channel, account, seen_at)
         VALUES ($1, $2, $3, CASE WHEN $4 THEN 'infinity'::timestamptz END)
         ON CONFLICT (ref) DO UPDATE SET asked_at = now(), seen_at = excluded.seen_at WHERE meta_messaging.sends.provider_id IS NULL`,
        [ref, channel, account, multipart],
      );
    },
    async complete(ref, account) {
      await system.query("UPDATE meta_messaging.sends SET seen_at = now() WHERE ref = $1 AND account = $2 AND seen_at = 'infinity'", [ref, account]);
    },
    async named(ref, account, providerId) {
      await system.query('UPDATE meta_messaging.sends SET provider_id = coalesce(provider_id, $3), seen_at = coalesce(seen_at, now()) WHERE ref = $1 AND account = $2', [ref, account, providerId]);
    },
    async lookup(ref, attemptAt) {
      const { rows } = await system.query<{ provider_id: string | null; incomplete: boolean | null; waited: boolean }>(
        `SELECT provider_id, seen_at = 'infinity' AS incomplete,
                greatest(asked_at, to_timestamp($3::float8 / 1000)) < now() - make_interval(secs => $2) AS waited
         FROM meta_messaging.sends WHERE ref = $1`,
        [ref, LOOKUP_WAIT_SECONDS, attemptAt ?? 0],
      );
      const row = rows[0];
      if (row === undefined) return false;
      if (row.incomplete) return { unknown: true };
      if (row.provider_id !== null) return { providerId: row.provider_id };
      return row.waited ? false : null;
    },
    async part(account, providerId, ref) {
      await system.query('INSERT INTO meta_messaging.sent_parts (account, provider_id, ref) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING', [account, providerId, ref]);
    },
    async firstPart(account, providerId) {
      const { rows } = await system.query<{ first: string }>(
        `SELECT s.provider_id AS first FROM meta_messaging.sent_parts p JOIN meta_messaging.sends s ON s.ref = p.ref AND s.account = p.account
          WHERE p.account = $1 AND p.provider_id = $2 AND s.provider_id IS NOT NULL AND s.provider_id <> p.provider_id`,
        [account, providerId],
      );
      return rows[0]?.first ?? null;
    },
    async ours(account, providerId) {
      const { rowCount } = await system.query('SELECT 1 FROM meta_messaging.sent_parts WHERE account = $1 AND provider_id = $2', [account, providerId]);
      return (rowCount ?? 0) > 0;
    },
    async sweep() {
      const { rowCount } = await system.query('DELETE FROM meta_messaging.sends WHERE asked_at < now() - make_interval(days => $1)', [KEEP_DAYS]);
      await system.query('DELETE FROM meta_messaging.sent_parts WHERE sent_at < now() - make_interval(days => $1)', [KEEP_DAYS]);
      return rowCount ?? 0;
    },
  };
}

export interface WhatsAppNumber {
  phoneNumberId: string;
  wabaId: string;
  displayNumber: string;
}

export interface NumberStore {
  keep(numbers: readonly WhatsAppNumber[]): Promise<void>;
  ofAccount(wabaId: string): Promise<WhatsAppNumber[]>;
  byDisplay(displayNumber: string): Promise<WhatsAppNumber | null>;
  byId(phoneNumberId: string): Promise<WhatsAppNumber | null>;
}

const digits = (number: string): string => number.replace(/\D/g, '');

export function numberStore(system: pg.Pool): NumberStore {
  const of = (row: { phone_number_id: string; waba_id: string; display_number: string }): WhatsAppNumber => ({ phoneNumberId: row.phone_number_id, wabaId: row.waba_id, displayNumber: row.display_number });
  return {
    async keep(numbers) {
      for (const n of numbers) {
        await system.query(
          `INSERT INTO meta_messaging.whatsapp_numbers (phone_number_id, waba_id, display_number) VALUES ($1, $2, $3)
           ON CONFLICT (phone_number_id) DO UPDATE SET waba_id = EXCLUDED.waba_id, display_number = EXCLUDED.display_number, updated_at = now()`,
          [n.phoneNumberId, n.wabaId, digits(n.displayNumber)],
        );
      }
    },
    async ofAccount(wabaId) {
      const { rows } = await system.query<{ phone_number_id: string; waba_id: string; display_number: string }>(
        'SELECT phone_number_id, waba_id, display_number FROM meta_messaging.whatsapp_numbers WHERE waba_id = $1 ORDER BY phone_number_id',
        [wabaId],
      );
      return rows.map(of);
    },
    async byDisplay(displayNumber) {
      const { rows } = await system.query<{ phone_number_id: string; waba_id: string; display_number: string }>(
        'SELECT phone_number_id, waba_id, display_number FROM meta_messaging.whatsapp_numbers WHERE display_number = $1 ORDER BY updated_at DESC LIMIT 1',
        [digits(displayNumber)],
      );
      return rows[0] === undefined ? null : of(rows[0]);
    },
    async byId(phoneNumberId) {
      const { rows } = await system.query<{ phone_number_id: string; waba_id: string; display_number: string }>(
        'SELECT phone_number_id, waba_id, display_number FROM meta_messaging.whatsapp_numbers WHERE phone_number_id = $1',
        [phoneNumberId],
      );
      return rows[0] === undefined ? null : of(rows[0]);
    },
  };
}
