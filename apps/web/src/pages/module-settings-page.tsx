// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { EmptyState, FramePages, Skeleton, cn } from '@mados/ui';
import { LogIn } from 'lucide-react';
import { Suspense, useContext } from 'react';
import { AppLink } from '../account/parts.tsx';
import { useOptionalApi } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { settingsSections } from '../areas/index.ts';
import type { SettingsSection } from '../areas/types.ts';
import { settingsSectionText } from './settings-page.tsx';

export function moduleSettingsSection(module: string, section: string): SettingsSection | null {
  return settingsSections.find((s) => s.id === section && s.home === `${module}/settings/${section}`) ?? null;
}

export function ModuleSettingsPage({ subAccountId, section }: { subAccountId: string; section: SettingsSection }) {
  const { t } = useApp();
  const api = useOptionalApi();
  const siblings = section.homeTab ? settingsSections.filter((s) => s.homeTab === section.homeTab) : [section];
  const Body = section.component;
  const outer = useContext(FramePages);
  const own = t(settingsSectionText(section.id).name);
  const named = siblings.length > 1 ? [...outer, ...siblings.map((s) => t(settingsSectionText(s.id).name))] : outer.filter((n, i) => i === 0 || n !== own);
  return (
    <div className="flex min-h-full flex-col" data-testid={`module-settings-${section.id}`}>
      <h2 className="sr-only">{t(settingsSectionText(section.id).name)}</h2>
      {siblings.length > 1 ? (
        <nav aria-label={t(settingsSectionText(section.id).name)} className="flex gap-4 overflow-x-auto border-b border-border px-4 md:px-6" data-testid="module-settings-nav">
          {siblings.map((s) => (
            <AppLink
              key={s.id}
              href={`/s/${subAccountId}/${s.home ?? ''}`}
              aria-current={s.id === section.id ? 'page' : undefined}
              className={cn('-mb-px border-b-2 py-2.5 text-body-medium whitespace-nowrap', s.id === section.id ? 'border-accent text-text' : 'border-transparent text-text-secondary hover:text-text')}
              data-testid={`module-settings-nav-${s.id}`}
            >
              {t(settingsSectionText(s.id).name)}
            </AppLink>
          ))}
        </nav>
      ) : null}
      <div key={section.id} className="min-w-0 flex-1 px-4 pt-4 pb-10 md:px-6 md:pt-6">
        {section.needsApi && !api ? (
          <EmptyState icon={LogIn} title={t('settings.signInTitle')} />
        ) : (
          <Suspense
            fallback={
              <div className="flex flex-col gap-6" aria-busy="true">
                <Skeleton className="h-8 w-64" />
                <Skeleton className="h-64 w-full rounded-lg" />
              </div>
            }
          >
            <FramePages.Provider value={named}>
              <Body />
            </FramePages.Provider>
          </Suspense>
        )}
      </div>
    </div>
  );
}
