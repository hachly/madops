// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { bridged, httpBridge } from '../rust-server.ts';
import { defineHarnessModule } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

export default defineHarnessModule({
  name: 'calendar-providers',
  after: ['calendars'],
  compose({ fakes, rust }) {
    const apis = fakes.calendarApis;
    rust.bridge('fakes/calendar-providers/apps', bridged(() => apis.apps));
    for (const [path, handle] of Object.entries(httpBridge(apis.network))) rust.bridge(`calendar-providers/${path}`, handle);
    apis.bindReceiver((request) => rust.server().fetch(request));
    apis.bindReconcile(async () => {
      await rust.server().hook('calendar-providers', 'reconcile');
    });
    return { tools: moduleTools('calendar-providers') };
  },
});
