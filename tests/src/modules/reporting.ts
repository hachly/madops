// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { defineHarnessModule } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

const WEEKLY = { rule: 'FREQ=WEEKLY;BYDAY=MO', timeZone: 'UTC', startsOn: '2026-01-05', startsAt: '08:00' };

export default defineHarnessModule({
  name: 'reporting',
  after: ['records'],
  compose({ pools }) {
    const acme = async (): Promise<string> => {
      const { rows } = await pools.migrator.query<{ id: string }>("SELECT id FROM sub_accounts WHERE name = 'Acme'");
      const id = rows[0]?.id;
      if (!id) throw new Error('the seed has no Acme');
      return id;
    };

    return {
      tools: moduleTools('reporting'),
      makers: {
        async 'reports:schedule'({ call }) {
          const report = await call('reports.create', { name: 'Checks', library: 'monthly-summary' });
          const schedule = await call('reports.schedules.create', { reportId: report['id'], rule: WEEKLY, recipients: { userIds: [], emails: [] } });
          return String(schedule['id']);
        },
        async 'dashboards:widget'({ call, made }) {
          const named = made['dashboardId'];
          const dashboardId = typeof named === 'string' ? named : String((await call('dashboards.create', { name: 'Checks' }))['id']);
          const added = await call('dashboards.widgets.add', { dashboardId, widget: { type: 'number', title: 'New Contacts', metric: 'contacts.new' } });
          const widgets = added['widgets'] as { id: string }[];
          return String(widgets.at(-1)?.id);
        },
        'dashboards:toClient': acme,
      },
    };
  },
});
