// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import pg from 'pg';
import type { Harness } from './boot.ts';

const LOCK_CLASS = 70420;
const NEVER = '9999-12-31T00:00:00Z';

const SETUP = `
CREATE TABLE IF NOT EXISTS public.e2e_holds (
  id serial PRIMARY KEY,
  tbl text NOT NULL,
  match jsonb NOT NULL DEFAULT '{}',
  mode text NOT NULL CHECK (mode IN ('wait', 'queue')),
  set_to jsonb,
  armed boolean NOT NULL DEFAULT true,
  keep boolean NOT NULL DEFAULT false
);
CREATE TABLE IF NOT EXISTS public.e2e_held_rows (hold_id integer NOT NULL, row_id text NOT NULL, was jsonb NOT NULL);
CREATE OR REPLACE FUNCTION public.e2e_hold() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = public AS $$
DECLARE
  hold record;
  r jsonb := to_jsonb(NEW);
  root text := (SELECT n.nspname || '.' || c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE c.oid = coalesce(pg_partition_root(TG_RELID), TG_RELID));
BEGIN
  FOR hold IN SELECT * FROM public.e2e_holds WHERE armed AND tbl = root AND r @> match ORDER BY id LOOP
    IF hold.mode = 'wait' THEN
      PERFORM pg_advisory_xact_lock(${LOCK_CLASS}, hold.id);
    ELSIF TG_OP = 'INSERT' THEN
      INSERT INTO public.e2e_held_rows (hold_id, row_id, was) VALUES (hold.id, r ->> 'id', r);
      NEW := jsonb_populate_record(NEW, hold.set_to);
    ELSIF hold.keep AND EXISTS (SELECT 1 FROM public.e2e_held_rows h WHERE h.hold_id = hold.id AND h.row_id = r ->> 'id') THEN
      NEW := jsonb_populate_record(NEW, hold.set_to);
    END IF;
  END LOOP;
  RETURN NEW;
END $$;
`;

function qualified(table: string): string {
  if (!/^[a-z_][a-z0-9_]*(\.[a-z_][a-z0-9_]*)?$/.test(table)) throw new Error(`not a table name: ${table}`);
  return table.includes('.') ? table : `public.${table}`;
}

async function connect(h: Harness): Promise<pg.Client> {
  const client = new pg.Client({ connectionString: h.database.admin, application_name: 'e2e-hold' });
  client.on('error', () => undefined);
  await client.connect();
  return client;
}

async function arm(client: pg.Client, table: string, match: Record<string, unknown>, mode: 'wait' | 'queue', setTo: Record<string, unknown> | null, keep = false): Promise<number> {
  const tbl = qualified(table);
  await client.query(SETUP);
  const keeps = await client.query(`SELECT 1 FROM pg_attribute WHERE attrelid = 'public.e2e_holds'::regclass AND attname = 'keep' AND NOT attisdropped`);
  if (keeps.rows.length === 0) await client.query('ALTER TABLE public.e2e_holds ADD COLUMN IF NOT EXISTS keep boolean NOT NULL DEFAULT false');
  const { rows } = await client.query<{ n: number }>(`SELECT count(*)::int AS n FROM pg_trigger WHERE tgname = 'e2e_hold' AND tgrelid = $1::regclass`, [tbl]);
  if (rows[0]?.n === 0) await client.query(`CREATE TRIGGER e2e_hold BEFORE INSERT OR UPDATE ON ${tbl} FOR EACH ROW EXECUTE FUNCTION public.e2e_hold()`);
  const added = await client.query<{ id: number }>(`INSERT INTO public.e2e_holds (tbl, match, mode, set_to, armed, keep) VALUES ($1, $2, $3, $4, false, $5) RETURNING id`, [
    tbl,
    JSON.stringify(match),
    mode,
    setTo === null ? null : JSON.stringify(setTo),
    keep,
  ]);
  const id = added.rows[0]?.id;
  if (id === undefined) throw new Error('the hold was not added');
  return id;
}

export interface HeldWrite {
  reached(what: string, ms?: number): Promise<void>;
  release(): Promise<void>;
  crash(): Promise<void>;
}

export async function holdWrite(h: Harness, table: string, match: Record<string, unknown> = {}): Promise<HeldWrite> {
  const client = await connect(h);
  const id = await arm(client, table, match, 'wait', null);
  await client.query('SELECT pg_advisory_lock($1, $2)', [LOCK_CLASS, id]);
  await client.query('UPDATE public.e2e_holds SET armed = true WHERE id = $1', [id]);
  let open = true;
  const waiting = async (): Promise<number[]> =>
    (
      await client.query<{ pid: number }>(
        `SELECT pid FROM pg_locks WHERE database = (SELECT oid FROM pg_database WHERE datname = current_database())
          AND locktype = 'advisory' AND classid = $1 AND objid = $2 AND objsubid = 2 AND NOT granted`,
        [LOCK_CLASS, id],
      )
    ).rows.map((r) => r.pid);
  const end = async (): Promise<void> => {
    if (!open) return;
    open = false;
    await client.query('UPDATE public.e2e_holds SET armed = false WHERE id = $1', [id]);
    await client.query('SELECT pg_advisory_unlock($1, $2)', [LOCK_CLASS, id]);
    await client.end();
  };
  return {
    async reached(what, ms = 60_000) {
      const until = Date.now() + ms;
      while ((await waiting()).length === 0) {
        if (Date.now() > until) {
          await end();
          throw new Error(`timed out waiting for ${what} to come to the hold on ${qualified(table)} ${JSON.stringify(match)}`);
        }
        await new Promise((resolve) => setTimeout(resolve, 20));
      }
    },
    release: end,
    async crash() {
      for (const pid of await waiting()) await client.query('SELECT pg_terminate_backend($1)', [pid]);
      await end();
    },
  };
}

export interface HeldQueue {
  held(): Promise<number>;
  release(): Promise<void>;
}

export async function holdQueued(h: Harness, table: string, due: string, match: Record<string, unknown> = {}, options: { keep?: boolean } = {}): Promise<HeldQueue> {
  if (!/^[a-z_][a-z0-9_]*$/.test(due)) throw new Error(`not a column name: ${due}`);
  const client = await connect(h);
  const tbl = qualified(table);
  const id = await arm(client, table, match, 'queue', { [due]: NEVER }, options.keep === true);
  await client.query('UPDATE public.e2e_holds SET armed = true WHERE id = $1', [id]);
  let open = true;
  return {
    async held() {
      return (await client.query<{ n: number }>('SELECT count(*)::int AS n FROM public.e2e_held_rows WHERE hold_id = $1', [id])).rows[0]?.n ?? 0;
    },
    async release() {
      if (!open) return;
      open = false;
      await client.query('UPDATE public.e2e_holds SET armed = false WHERE id = $1', [id]);
      await client.query(
        `UPDATE ${tbl} AS t SET ${due} = (jsonb_populate_record(t, held.was)).${due}
           FROM public.e2e_held_rows held WHERE held.hold_id = $1 AND t.id::text = held.row_id AND t.${due} = $2::timestamptz`,
        [id, NEVER],
      );
      await client.end();
    },
  };
}

export const JOB_HOLDS = {
  'clients.bulk': (h: Harness, subAccountId: string) => holdWrite(h, 'client_settings', { sub_account_id: subAccountId }),
  'shared-items.push': (h: Harness, subAccountId: string) => holdWrite(h, 'shared_item_copies', { sub_account_id: subAccountId }),
  'snapshots.apply': (h: Harness, subAccountId: string, name?: string) => holdWrite(h, 'pipelines', { sub_account_id: subAccountId, ...(name === undefined ? {} : { name }) }),
  'records.bulk': (h: Harness, subAccountId: string) => holdQueued(h, 'bulk_jobs', 'next_batch_at', { sub_account_id: subAccountId }),
} as const;

export type JobKind = keyof typeof JOB_HOLDS;

export function holdJob<K extends JobKind>(h: Harness, kind: K, subAccountId: string, name?: string): ReturnType<(typeof JOB_HOLDS)[K]> {
  return (JOB_HOLDS[kind] as (h: Harness, subAccountId: string, name?: string) => ReturnType<(typeof JOB_HOLDS)[K]>)(h, subAccountId, name);
}
