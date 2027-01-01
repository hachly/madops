// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import pg from 'pg';
import { restoreObjects } from './objects.ts';
import { restoreTenant } from './tenant.ts';

function flag(args: readonly string[], name: string): string | undefined {
  const at = args.indexOf(`--${name}`);
  return at >= 0 ? args[at + 1] : undefined;
}

const args = process.argv.slice(2);
const accountId = flag(args, 'account');
const from = flag(args, 'from');
const to = flag(args, 'to');
if (!accountId || !from || !to) {
  process.stderr.write('usage: pnpm restore:tenant --account <id> [--sub-account <id>] --from <clone database URL> --to <live database URL> [--media-bucket <bucket> [--storage <Cloud Storage API base>]] [--dry-run]\n');
  process.exit(2);
}
const source = new pg.Pool({ connectionString: from, max: 1, application_name: 'mados-tenant-restore-source' });
const target = new pg.Pool({ connectionString: to, max: 1, application_name: 'mados-tenant-restore' });
try {
  const result = await restoreTenant({
    from: source,
    to: target,
    accountId,
    subAccountId: flag(args, 'sub-account') ?? null,
    dryRun: args.includes('--dry-run'),
    onTable: (table, copied) => {
      if (copied > 0) process.stderr.write(`${table}: ${copied}\n`);
    },
  });
  const bucket = flag(args, 'media-bucket');
  let objects: Awaited<ReturnType<typeof restoreObjects>> | null = null;
  if (bucket !== undefined && !args.includes('--dry-run')) {
    const token = process.env['GOOGLE_OAUTH_ACCESS_TOKEN'];
    if (!token) throw new Error('--media-bucket needs GOOGLE_OAUTH_ACCESS_TOKEN (gcloud auth print-access-token)');
    const storage = flag(args, 'storage');
    objects = await restoreObjects({ pool: target, accountId, subAccountId: flag(args, 'sub-account') ?? null, bucket, token, ...(storage === undefined ? {} : { storage }) });
  }
  process.stdout.write(`${JSON.stringify(objects === null ? result : { ...result, objects })}\n`);
  if (result.held.sends + result.held.steps + result.held.dues > 0) {
    process.stderr.write('Held sends, workflow steps and timed jobs wait until somebody decides. restored-work.resume with all sends everything at once, late messages and those planned for later too, so name single ids from restored-work.list instead. restored-work.drop also removes recurring jobs, such as monthly renewals.\n');
  }
  if (Object.keys(result.journal.unapplied).length > 0 || (objects?.missing.length ?? 0) > 0) process.exitCode = 3;
} catch (error) {
  process.stderr.write(`not restored: ${error instanceof Error ? error.message : String(error)}\n`);
  process.exitCode = 1;
} finally {
  await Promise.allSettled([source.end(), target.end()]);
}
