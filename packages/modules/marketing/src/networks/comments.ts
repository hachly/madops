// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { apart } from '@mados/db';
import { failedAfterWrite } from '@mados/engine';
import type pg from 'pg';
import type { SocialNetwork } from '../providers.ts';
import type { GrantPlace, Keeper } from './grants.ts';
import { Trouble, Unreached } from './http.ts';
import type { Access, LiveNetwork } from './live.ts';

const TRIES = 5;

export function mayHavePosted(error: unknown): boolean {
  if (error instanceof Unreached) return !error.before;
  if (!(error instanceof Trouble)) return true;
  if (error.kind !== 'unavailable') return false;
  const code = Number(error.code);
  return failedAfterWrite({ graphCode: code, status: code >= 500 && code <= 599 ? code : undefined });
}
const HOLD_SECONDS = 120;

interface Row {
  sub_account_id: string;
  account_id: string;
  id: string;
  network: string;
  account_ref: string;
  post_id: string;
  body: string;
  tries: number;
}

export interface Comments {
  queue(place: GrantPlace, network: LiveNetwork, access: Access, input: { ref: string; accountRef: string; postId: string; body: string }): Promise<void>;
  wrap(network: LiveNetwork): SocialNetwork;
}

export function createComments(options: { system: pg.Pool; keeper: Keeper; onError?: (error: unknown) => void }): Comments {
  const { system, keeper } = options;

  async function attempt(network: LiveNetwork, access: Access, id: string): Promise<void> {
    if (!network.comment) return;
    const { rows } = await system.query<Row>(
      `UPDATE social_comments SET trying_until = now() + make_interval(secs => $2), tries = tries + 1, updated_at = now()
        WHERE id = $1 AND status = 'pending' AND (trying_until IS NULL OR trying_until <= now()) RETURNING *`,
      [id, HOLD_SECONDS],
    );
    const row = rows[0];
    if (!row) return;
    try {
      const made = await network.comment(access, row.account_ref, row.post_id, row.body);
      await system.query(`UPDATE social_comments SET status = 'posted', comment_id = $2, reason = NULL, trying_until = NULL, updated_at = now() WHERE id = $1`, [row.id, made.id]);
    } catch (error) {
      const unknown = mayHavePosted(error);
      const passing = !unknown && error instanceof Trouble && (error.kind === 'unavailable' || error.kind === 'throttled');
      const why = error instanceof Error ? error.message : String(error);
      const reason = unknown ? `${network.label} did not confirm the first comment (${why}); look at the post before adding it.` : why;
      const final = !passing || row.tries >= TRIES;
      await system.query(`UPDATE social_comments SET status = $2, reason = $3, trying_until = NULL, updated_at = now() WHERE id = $1`, [row.id, final ? 'failed' : 'pending', reason.slice(0, 1000)]);
      if (!(error instanceof Trouble) && !(error instanceof Unreached)) options.onError?.(error);
    }
  }

  return {
    async queue(place, network, access, input) {
      const { rows } = await system.query<Row>(
        `INSERT INTO social_comments (sub_account_id, account_id, id, network, account_ref, post_id, body) VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (sub_account_id, account_id, id) DO NOTHING RETURNING *`,
        [place.subAccountId, place.accountId, input.ref, network.name, input.accountRef, input.postId, input.body],
      );
      const row = rows[0];
      if (!row) return;
      void apart(() => attempt(network, access, row.id)).catch((error: unknown) => options.onError?.(error));
    },

    wrap(network) {
      return {
        ...network,
        async posts(token, ref, since) {
          const answer = await network.posts(token, ref, since);
          if (!answer.ok || !network.comment) return answer;
          try {
            const grant = await keeper.grant(token);
            if (!grant) return answer;
            const { rows } = await system.query<Row & { status: string }>(
              `SELECT * FROM social_comments WHERE sub_account_id = $1 AND account_id = $2 AND network = $3 AND account_ref = $4 AND status <> 'posted' AND reported_at IS NULL ORDER BY created_at LIMIT 20`,
              [grant.place.subAccountId, grant.place.accountId, network.name, ref],
            );
            const pending = rows.filter((r) => r.status === 'pending');
            if (pending.length > 0) {
              const got = await keeper.tokens(token, network.policy);
              if (got !== 'refreshing') {
                const access: Access = { grant: got.grant, tokens: got.tokens, renew: () => Promise.resolve(got.tokens) };
                for (const row of pending) await attempt(network, access, row.id);
              }
            }
            const { rows: failed } = await system.query<{ post_id: string; reason: string | null }>(
              `UPDATE social_comments SET reported_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND network = $3 AND account_ref = $4 AND status = 'failed' AND reported_at IS NULL RETURNING post_id, reason`,
              [grant.place.subAccountId, grant.place.accountId, network.name, ref],
            );
            if (failed.length === 0) return answer;
            return { ...answer, commentsFailed: failed.map((f) => ({ postId: f.post_id, reason: f.reason ?? `${network.label} did not take the first comment.` })) };
          } catch (error) {
            options.onError?.(error);
            return answer;
          }
        },
      };
    },
  };
}
