// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { initialClock } from '../i18n/device-clock.ts';
import { loadScreen, loadShell } from '../routes/screens.ts';
import { tabIntent } from '../routes/tabs.ts';
import { preparePage } from './route-reads.ts';
import { readSession } from './session.ts';

const session = window.location.pathname.startsWith('/s/') ? readSession() : null;
const page = session && preparePage(session, window.location.pathname, window.location.search);
if (page !== null && page !== undefined) {
  void loadShell().catch(() => undefined);
  loadScreen(page);
  tabIntent(page, window.location.search)?.();
  initialClock();
}
