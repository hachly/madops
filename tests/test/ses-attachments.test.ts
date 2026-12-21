// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, randomBytes } from 'node:crypto';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { sesReceived } from '../src/fakes-aws.ts';
import type { Harness } from '../src/index.ts';
import { addDomain, address, fund, must, publish, sent, verify } from './attack-email.ts';
import { bootRecords, code, ok, rest, OWNER } from './attack-records.ts';

let h: Harness;
let to: string;
const kept: string[] = [];
const infected = Buffer.from('X5O!P%@AP[4\\PZX54(P^)7CC)7}$EICAR-STANDARD-ANTIVIRUS-TEST-FILE!$H+H*');

beforeAll(async () => {
  h = await bootRecords({
    ses: true, relay: {}, dispatch: true,
    inbound: { keep: (event) => { kept.push(JSON.stringify(event)); return Promise.resolve(); }, open: () => null },
  });
  const domain = await addDomain(h);
  publish(h, domain);
  h.fakes.aws.ses.confirm(domain.domain);
  must((await verify(h, domain)).canSend, 'the reply domain must be verified');
  to = 'post@' + domain.replyDomain;
}, 300_000);

afterAll(async () => { await h?.close(); });

function mail(files: Buffer[], stored = true, virus = false) {
  const from = address();
  const raw = Buffer.from([
    `From: ${from}`, `To: ${to}`, 'Subject: Photos', 'MIME-Version: 1.0', 'Content-Type: multipart/mixed; boundary=parts', '',
    '--parts', 'Content-Type: text/plain', '', 'All the photos',
    ...files.flatMap((file, index) => [
      '--parts', 'Content-Type: application/octet-stream', `Content-Disposition: attachment; filename="${index}.bin"`,
      'Content-Transfer-Encoding: base64', '', file.toString('base64'),
    ]),
    '--parts--', '',
  ].join('\r\n'));
  const event = sesReceived({ from, recipients: [to], subject: 'Photos', text: '', raw }, stored ? h.fakes.aws.s3 : undefined);
  const notice = JSON.parse(event) as { receipt: { virusVerdict: { status: string } } };
  if (virus) notice.receipt.virusVerdict.status = 'FAIL';
  return h.fakes.aws.sns.sign(JSON.stringify(notice), { topic: 'inbound' });
}

async function saved(id: string | undefined) {
  return (await h.pools.admin.query<Record<string, unknown>>(
    `SELECT a.file_name, a.size_bytes, a.blocked, a.content IS NULL AS by_reference, f.record_id = m.contact_id AS filed,
            encode(sha256(b.content), 'hex') AS digest
       FROM messages m JOIN message_attachments a ON a.message_id = m.id
       LEFT JOIN record_files f ON f.id = a.file_id AND f.sub_account_id = m.sub_account_id
       LEFT JOIN record_file_blobs b ON b.storage_key = f.storage_key AND b.sub_account_id = f.sub_account_id AND b.account_id = f.account_id
      WHERE m.external_id = $1 AND m.sub_account_id = $2 ORDER BY array_position(m.attachment_ids, a.id)`,
    [id, h.world.subAccount('Acme').id],
  )).rows;
}

const blobs = async () => Number((await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM record_file_blobs')).rows[0]?.n);

it('keeps 25 files in a 39.9 MB mail once, including a file larger than the recovery event limit', async () => {
  const files = [randomBytes(29_900_000), ...Array.from({ length: 24 }, (_, i) => Buffer.alloc(i + 1, i))];
  const message = await mail(files);
  const before = await blobs();
  const sns = h.fakes.aws.sns;
  expect((await sns.post(message)).status).toBe(200);
  expect((await sns.post(message)).status).toBe(200);
  const rows = await saved(message['MessageId']);
  expect(rows).toHaveLength(25);
  expect(rows).toEqual(files.map((bytes, i) => ({
    file_name: i + '.bin', size_bytes: bytes.length, blocked: false, by_reference: true, filed: true, digest: createHash('sha256').update(bytes).digest('hex'),
  })));
  expect(await blobs()).toBe(before + 25);
  const event = kept.find((s) => s.includes(message['MessageId'] ?? ''));
  expect(event).toBeDefined();
  expect(event?.length).toBeLessThan(20_000);
  expect(event).not.toMatch(/contentBase64|too large to keep/);
  const { rows: [first] } = await h.pools.admin.query<{ file_id: string }>(
    'SELECT a.file_id FROM messages m JOIN message_attachments a ON a.id = m.attachment_ids[1] WHERE m.external_id = $1', [message['MessageId']],
  );
  must(first !== undefined, 'the first attachment has a file');
  const key = (JSON.parse(message['Message'] ?? '') as { receipt: { action: { objectKey: string } } }).receipt.action.objectKey;
  h.fakes.aws.s3.put(key, Buffer.alloc(0));
  const file = { fileId: first.file_id };
  expect(code(await rest(h, OWNER, 'Birch').call('records.files.link', file))).toBe('not_found');
  const { url } = ok<{ url: string }>(await rest(h).call('records.files.link', file), 'linking the original file');
  const tail = await h.fetch(url, { method: 'GET', headers: { range: 'bytes=-64' } });
  expect(tail.status).toBe(206);
  expect(Buffer.from(await tail.arrayBuffer())).toEqual(files[0]?.subarray(-64));
}, 120_000);

it('rolls back the entire mail when the second file fails and accepts the SNS retry', async () => {
  const message = await mail([Buffer.from('first'), Buffer.from('second')]);
  const before = await blobs();
  const db = h.pools.migrator;
  await db.query("ALTER TABLE record_file_blobs ADD CONSTRAINT refuse_second CHECK (content <> 'second'::bytea) NOT VALID");
  try {
    expect((await h.fakes.aws.sns.post(message)).status).toBe(503);
    expect(await saved(message['MessageId'])).toEqual([]);
    expect(await blobs()).toBe(before);
  } finally {
    await db.query('ALTER TABLE record_file_blobs DROP CONSTRAINT refuse_second');
  }
  expect((await h.fakes.aws.sns.post(message)).status).toBe(200);
  expect(await saved(message['MessageId'])).toHaveLength(2);
  expect(await blobs()).toBe(before + 2);
});

it('shows a blocked attachment without filing its bytes and preserves the clean file', async () => {
  const message = await mail([infected, Buffer.from('safe')]);
  const before = await blobs();
  expect((await h.fakes.aws.sns.post(message)).status).toBe(200);
  expect(await saved(message['MessageId'])).toMatchObject([
    { blocked: true, size_bytes: infected.length, filed: null, digest: null, by_reference: true },
    { blocked: false, size_bytes: 4, filed: true, by_reference: true },
  ]);
  expect(await blobs()).toBe(before + 1);
});

it('drops a stranger\'s attachment sent to an email that has no Contact, without asking SNS to retry', async () => {
  await fund(h);
  const from = `hello@${(to.split('@')[1] ?? '').replace(/^reply\./, '')}`;
  ok(await rest(h).call('email-senders.create', { address: from, displayName: 'Hello' }), 'adding a sender');
  const email = await sent(h, { to: address('someone'), from, purpose: 'informational:notice' }, 'Acme');
  await h.pools.admin.query('UPDATE email_messages SET contact_id = NULL, message_id = NULL WHERE id = $1', [email.id]);
  const normal = to;
  to = `r-${email.id.replace(/-/g, '')}@${normal.split('@')[1] ?? ''}`;
  const before = await blobs();
  try {
    const message = await mail([Buffer.from('unasked')]);
    expect((await h.fakes.aws.sns.post(message)).status).toBe(200);
    expect(await saved(message['MessageId'])).toEqual([]);
    expect(await blobs()).toBe(before);
  } finally {
    to = normal;
  }
});

it('still accepts a small inline attachment', async () => {
  const message = await mail([Buffer.from('hello')], false);
  expect((await h.fakes.aws.sns.post(message)).status).toBe(200);
  expect(await saved(message['MessageId'])).toMatchObject([{ size_bytes: 5, filed: true, blocked: false }]);
});

it('rejects even a signed provider request trying to supply a stored reference outside SNS', async () => {
  const message = await mail([Buffer.from('restricted')]);
  expect((await h.fakes.aws.sns.post(message)).status).toBe(200);
  const event = kept.find((s) => s.includes(message['MessageId'] ?? ''));
  must(event !== undefined, 'the event reached recovery');
  const { input } = JSON.parse(event) as { input: unknown };
  const host = h.world.brand('Harbor Digital').host;
  const response = await h.fetch(`https://${host}/email/events/receive`, {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(input),
  });
  expect(response.status).toBe(401);
});

it('applies the SES virus verdict to every file, even when the signature scan passes', async () => {
  const message = await mail([Buffer.from('one'), Buffer.from('two')], true, true);
  const before = await blobs();
  expect((await h.fakes.aws.sns.post(message)).status).toBe(200);
  expect(await saved(message['MessageId'])).toMatchObject([{ blocked: true, filed: null }, { blocked: true, filed: null }]);
  expect(await blobs()).toBe(before);
});

it('queues a reference and forwards only the clean file at dispatch', async () => {
  await fund(h);
  h.fakes.aws.ses.confirm('send.mail.example.net');
  const forwardCopyTo = address('owner');
  ok(await rest(h).call('email-reply-settings.update', { forwardCopyTo }), 'setting up forwarding');
  try {
    const clean = Buffer.from('forward this');
    const message = await mail([infected, clean]);
    expect((await h.fakes.aws.sns.post(message)).status).toBe(200);
    const queued = await h.pools.admin.query<{ attachments: unknown }>(
      "SELECT attachments FROM email_messages WHERE purpose = 'informational:reply-copy' AND $1 = ANY(to_addresses)", [forwardCopyTo],
    );
    expect(queued.rows[0]?.attachments).toMatchObject([{ fileId: expect.any(String) as unknown, fileName: '1.bin' }]);
    expect(JSON.stringify(queued.rows)).not.toContain('contentBase64');
    await h.dispatch?.settle();
    expect(h.fakes.aws.sent.at(-1)?.request).toMatchObject({
      Destination: { ToAddresses: [forwardCopyTo] },
      Content: { Simple: { Attachments: [{ FileName: '1.bin', RawContent: clean.toString('base64') }] } },
    });
  } finally {
    ok(await rest(h).call('email-reply-settings.update', { forwardCopyTo: null }), 'turning off forwarding');
  }
});

it('asks SNS to retry if the raw notice cannot be kept', async () => {
  const message = await mail([Buffer.from('first')]);
  const before = await blobs();
  h.fakes.ses.failRawStoreNext();
  expect((await h.fakes.aws.sns.post(message)).status).toBe(503);
  expect(await blobs()).toBe(before);
  expect((await h.fakes.aws.sns.post(message)).status).toBe(200);
  expect(await blobs()).toBe(before + 1);
});
