// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import '@mados/shared/zod-jitless';
import '@fontsource-variable/inter';
import '@fontsource-variable/jetbrains-mono';
import '@fontsource/dancing-script';
import '@mados/ui/styles.css';
import { RouterProvider } from '@tanstack/react-router';
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { shapeOf, startAnalytics } from './api/analytics.ts';
import { SessionProvider } from './api/api-context.tsx';
import { AppProvider, loadPreferences } from './app-context.tsx';
import { defaultBrand } from './brand.ts';
import { loadLanguage } from './i18n/load-language.ts';
import { isModuleId } from './menu.ts';
import { isSettingsSection } from './pages/settings-page.tsx';
import { router } from './router.tsx';
import { AudienceSync } from './shell/scope.tsx';
import { AppErrorBoundary, reportCrashes, watchForUpdates } from './shell/stale-build.tsx';

const root = document.getElementById('root');
if (!root) throw new Error('index.html has no #root element');

watchForUpdates();
(window as Window & { __madosStarted?: boolean }).__madosStarted = true;

const known = { module: isModuleId, section: isSettingsSection };
startAnalytics(router, known);
reportCrashes(() => {
  const match = router.state.matches.at(-1);
  return match ? shapeOf(match.routeId, match.params, known) : '/';
});

const initial = loadPreferences();
const brand = defaultBrand(import.meta.env['VITE_PRODUCT_NAME'] as string | undefined);

void loadLanguage(initial.locale).then(() => {
  createRoot(root).render(
    <StrictMode>
      <AppProvider initial={initial} brand={brand}>
        <AppErrorBoundary>
          <SessionProvider>
            <AudienceSync />
            <RouterProvider router={router} />
          </SessionProvider>
        </AppErrorBoundary>
      </AppProvider>
    </StrictMode>,
  );
});
