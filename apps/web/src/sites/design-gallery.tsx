// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Card, Skeleton } from '@mados/ui';
import type { CSSProperties } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';

export type DesignStarter = ToolOutput<'sites.form-designs.list'>['designs'][number];

export function DesignGallery({ onPick, busy, testId }: { onPick: (starter: DesignStarter) => void; busy: boolean; testId: string }) {
  const { t } = useApp();
  const read = useToolQuery('sites.form-designs.list', {});
  return (
    <Card title={t('sites.gallery.title')}>
      <div className="flex flex-col gap-2 p-3">
        {!read.data ? (
          <Skeleton className="h-24 w-full" />
        ) : (
          <div className="grid grid-cols-2 gap-2 sm:grid-cols-3" data-testid={testId}>
            {read.data.designs.map((starter) => (
              <button
                key={starter.id}
                type="button"
                disabled={busy}
                onClick={() => onPick(starter)}
                title={starter.description}
                data-testid="design-starter"
                data-starter={starter.id}
                className="group flex flex-col gap-1.5 rounded-lg border border-border p-1.5 text-start hover:border-border-strong focus-visible:outline-2 focus-visible:outline-offset-2 disabled:opacity-60"
              >
                <span
                  className="flex h-20 flex-col justify-center gap-1.5 rounded-md bg-(--sw-page) p-2"
                  style={
                    {
                      '--sw-page': starter.design.tokens?.['page.background'] ?? starter.siteTokens['colour.background'] ?? '',
                      '--sw-card': starter.design.tokens?.['colour.background'] ?? starter.siteTokens['colour.background'] ?? '',
                      '--sw-text': starter.siteTokens['colour.text'] ?? '',
                      '--sw-primary': starter.siteTokens['colour.primary'] ?? '',
                      '--sw-radius': starter.siteTokens['radius.button'] ?? '',
                    } as CSSProperties
                  }
                >
                  <span className="flex flex-col gap-1 rounded-sm bg-(--sw-card) p-1.5">
                    <span className="truncate text-small text-(--sw-text)">{starter.name}</span>
                    <span className="h-1.5 w-3/4 rounded-full bg-(--sw-text) opacity-20" />
                    <span className="h-3 w-1/2 rounded-(--sw-radius) bg-(--sw-primary)" />
                  </span>
                </span>
              </button>
            ))}
          </div>
        )}
      </div>
    </Card>
  );
}
