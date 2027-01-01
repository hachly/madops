// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useEffect, useState } from 'react';
import { ReadCache, useApi, useSession, useToolQuery } from '../api/api-context.tsx';
import { keepSession } from '../api/boot.ts';
import { readSession, sameSessionUser, subAccountRef } from '../api/session.ts';
import { BOOT_INPUT } from '../api/shell-tools.ts';
import { ToolCallError, errorOf } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { NotFound } from '../pages/not-found.tsx';
import { ReadError } from '../settings/access.tsx';

export function WorkspaceDestination({ subAccountId }: { subAccountId: string }) {
  const api = useApi();
  const { setSession } = useSession();
  const { t } = useApp();
  const [error, setError] = useState<ToolCallError | null>(null);
  const [attempt, setAttempt] = useState(0);

  const unmarked = api.session.subAccounts.some((sub) => sub.id === subAccountId && sub.otherBrand === undefined);
  const boot = useToolQuery('session.boot', unmarked ? BOOT_INPUT : null, false);
  const waiting = unmarked && !boot.data && !boot.error;
  const listed = boot.data?.session.subAccounts;

  useEffect(() => {
    if (waiting) return;
    if (listed?.some((sub) => sub.id === subAccountId && !sub.otherBrand)) {
      const stored = readSession();
      if (sameSessionUser(stored, api.session)) setSession({ ...stored, subAccounts: listed.map(subAccountRef) });
      return;
    }
    let current = true;
    const input = { openSubAccountId: subAccountId };
    void api.cache.share(ReadCache.key('session.get', input), () => api.call('session.get', input)).then((result) => {
      const stored = readSession();
      if (!current || !sameSessionUser(stored, api.session)) return;
      if (result.appHost) {
        const destination = new URL(`https://${result.appHost}`);
        if (destination.host !== result.appHost || destination.origin === window.location.origin) throw new ToolCallError({ code: 'not_found', message: t('notFound.title') });
        destination.pathname = window.location.pathname;
        destination.search = window.location.search;
        destination.hash = window.location.hash;
        window.location.replace(destination.href);
        return;
      }
      keepSession(api.cache, result);
      setSession({ ...stored, subAccounts: result.subAccounts.map(subAccountRef) });
    }).catch((caught: unknown) => {
      if (current) setError(errorOf(caught));
    });
    return () => { current = false; };
  }, [api, subAccountId, waiting, listed, attempt, setSession, t]);

  if (error?.code === 'not_found' || error?.code === 'invalid_input') return <NotFound />;
  if (error) {
    return <ReadError error={error} onRetry={() => { setError(null); setAttempt((n) => n + 1); }} />;
  }
  return <p className="p-4 text-body text-text-secondary" role="status">{t('shared.loading')}</p>;
}
