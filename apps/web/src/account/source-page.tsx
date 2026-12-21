// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Notice } from '@mados/ui';
import { useEffect, useState } from 'react';
import { useApp } from '../app-context.tsx';
import { SignInFrame } from './sign-in/frame.tsx';

const AGPL_TEXT = 'https://www.gnu.org/licenses/agpl-3.0.html';
const MIT_TEXT = 'https://opensource.org/license/mit';

export function SourcePage() {
  const { t } = useApp();
  const [install, setInstall] = useState<{ source: string | null; version: string | null } | null>(null);
  useEffect(() => {
    let live = true;
    const read = async (): Promise<{ source?: unknown; version?: unknown }> => {
      try {
        return (await (await fetch('/api/health', { headers: { accept: 'application/json' } })).json()) as { source?: unknown; version?: unknown };
      } catch {
        return {};
      }
    };
    void read().then((body) => {
      if (live) setInstall({ source: typeof body.source === 'string' ? body.source : null, version: typeof body.version === 'string' ? body.version : null });
    });
    return () => {
      live = false;
    };
  }, []);
  return (
    <SignInFrame title={t('source.title')} testId="source-page">
      {install === null ? null : install.source ? (
        <dl className="flex flex-col gap-1 text-body">
          <dt className="text-caption text-text-muted">{t('source.where')}</dt>
          <dd className="min-w-0 break-all">
            <a href={install.source} className="text-text-accent hover:underline" rel="noreferrer" data-testid="source-link">
              {install.source}
            </a>
          </dd>
          {install.version ? (
            <>
              <dt className="text-caption text-text-muted">{t('source.version')}</dt>
              <dd className="font-mono text-mono-small" data-testid="source-version">
                {install.version}
              </dd>
            </>
          ) : null}
        </dl>
      ) : (
        <Notice tone="warning" title={t('source.noneTitle')} description={t('source.none')} data-testid="source-none" />
      )}
      <section className="flex flex-col gap-2 text-body text-text-secondary">
        <h2 className="text-title-sm text-text">{t('source.licences')}</h2>
        <p>
          {t('source.agpl')}{' '}
          <a href={AGPL_TEXT} className="text-text-accent hover:underline" rel="noreferrer">
            {t('source.readAgpl')}
          </a>
        </p>
        <p>
          {t('source.mit')}{' '}
          <a href={MIT_TEXT} className="text-text-accent hover:underline" rel="noreferrer">
            {t('source.readMit')}
          </a>
        </p>
        <p>{t('source.thirdParty')}</p>
      </section>
    </SignInFrame>
  );
}
