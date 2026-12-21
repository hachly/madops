// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { setTimeout as sleep } from 'node:timers/promises';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import { DAY, M, USER, course, done, member, offer, rest, settle } from '../_support/memberships.ts';

const checks: AttackChecks = {
  async 'a scheduled lesson uses the Member details committed by an earlier edit'({ h, expect }) {
    const staff = rest(h, USER);
    const c = await course(h, expect, 'Evening pottery', ['Preparing your clay'], { publish: false });
    const module = c.modules[0];
    if (!module) throw new Error('The course fixture has no module');
    await done(expect, staff, M.ScheduleUpdate, { id: module.id, release: { kind: 'days', days: 2 } }, 'release the module on the second day');
    await done(expect, staff, M.CoursesPublish, { id: c.id }, 'publish the course');
    const access = await offer(h, expect, 'Pottery lessons', [{kind: 'course', id: c.id}]);
    const m = await member(h, expect, 'Ada Lovelace', {offers: [access.id]});
    await h.clock.advance(DAY);
    const start = h.fakes.email.sent.length;
    const opening = () => h.fakes.email.sent.slice(start).filter(mail => mail.subject === 'New lesson: Preparing your clay');
    const waiters = async (pid: number) => (await h.pools.admin.query<{pid: number}>(
      'SELECT pid FROM pg_stat_activity WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid))', [pid])).rows;
    const address = 'adeline@pottery.example';
    const holder = await h.pools.admin.connect();
    let edited: Promise<void> | undefined;
    let due: Promise<void> | undefined;
    try {
      await holder.query('BEGIN');
      const pid = (await holder.query<{pid: number}>('SELECT pg_backend_pid() AS pid FROM contacts WHERE id = $1 FOR UPDATE', [m.contact.id])).rows[0]?.pid;
      if (!pid) throw new Error('Missing fixture Contact');
      edited = staff.call('contacts.update', {id: m.contact.id, firstName: 'Adeline', emails: [{ value: address, primary: true }]}).then(out => { expect.ok(out.ok, 'staff can update the Member'); });
      let writer: number | undefined;
      for (const end = Date.now()+12000; Date.now()<end && !writer; ) {
        writer=(await waiters(pid))[0]?.pid;
        if (!writer) await sleep(20);
      }
      if (!writer) throw new Error('The Contact edit did not take its turn');
      due = h.clock.advance(DAY+60_000);
      let reached = false;
      for (const end = Date.now()+18000; Date.now()<end && !reached; ) {
        reached = (await waiters(writer)).length>0 || (await waiters(pid)).length>1 || opening().length>0;
        if (!reached) await sleep(20);
      }
      expect.ok(reached, 'the scheduled release overlapped the edit');
    } finally {
      await holder.query('ROLLBACK');
      holder.release();
      await Promise.all([edited, due]);
    }
    await settle(h);
    const messages = opening();
    expect.equal(messages.map(mail => ({to: mail.to})),
      [{to: [address]}], 'one lesson opening with the new address');
  },
};
export default checks;
