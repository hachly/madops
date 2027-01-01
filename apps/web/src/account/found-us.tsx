// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Input } from '@mados/ui';
import { useState } from 'react';
import { track } from '../api/analytics.ts';
import { useApi } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';

type Choice = NonNullable<ToolInput<'accounts.found-us.set'>['foundUs']>;
const CHOICES: readonly Choice[] = ['chatgpt', 'other-ai', 'search', 'youtube', 'reddit', 'linkedin', 'x', 'friend', 'other'];

export function FoundUs() {
  const { t } = useApp();
  const api = useApi();
  const [writing, setWriting] = useState<Choice | null>(null);
  const [detail, setDetail] = useState('');
  const [gone, setGone] = useState(false);
  if (gone) return null;
  const answer = (foundUs: Choice | null) => {
    setGone(true);
    const words = foundUs !== null && foundUs === writing ? detail.trim() : '';
    api.change('accounts.found-us.set', { foundUs, ...(words ? { detail: words } : {}) }).then(
      () => {
        track('sign-up.found-us', { choice: foundUs ?? 'skipped' });
        api.cache.invalidate('account.home.get');
      },
      () => undefined,
    );
  };
  return (
    <section className="flex flex-col gap-3 rounded-xl border border-border bg-surface p-4" aria-labelledby="found-us-title" data-testid="found-us">
      <h2 id="found-us-title" className="text-heading text-text">
        {t('foundUs.title')}
      </h2>
      <div className="flex flex-wrap gap-2">
        {CHOICES.map((c) => {
          const asks = c === 'other-ai' || c === 'other';
          return (
            <Button
              key={c}
              {...(asks ? { 'aria-expanded': writing === c } : {})}
              className="aria-expanded:border-accent aria-expanded:bg-accent-soft"
              onClick={() => (asks ? setWriting(c) : answer(c))}
              data-testid={`found-us-${c}`}
            >
              {t(`foundUs.${c}`)}
            </Button>
          );
        })}
        <Button variant="ghost" onClick={() => answer(null)} data-testid="found-us-skip">
          {t('getStarted.skip')}
        </Button>
      </div>
      {writing ? (
        <form
          className="flex max-w-100 gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            answer(writing);
          }}
        >
          <Input key={writing} autoFocus maxLength={200} aria-label={t(`foundUs.${writing}`)} value={detail} onChange={(e) => setDetail(e.target.value)} data-testid="found-us-detail" />
          <Button type="submit" variant="primary" data-testid="found-us-send">
            {t('foundUs.send')}
          </Button>
        </form>
      ) : null}
    </section>
  );
}
