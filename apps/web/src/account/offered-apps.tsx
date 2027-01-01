// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useCallback, useEffect, useState, type ReactNode } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import { offered, WORK_APPS, type WorkApp } from './work-apps.ts';

type Offers = Partial<Record<string, boolean>>;

const APPS = Object.values(WORK_APPS);

export function useOfferedApps(ask: boolean): { offers: (id: string) => boolean; probe: ReactNode } {
  const [known, setKnown] = useState<Offers>({});
  const onAnswer = useCallback((id: string, is: boolean) => setKnown((now) => (now[id] === is ? now : { ...now, [id]: is })), []);
  return {
    offers: (id) => !ask || known[id] === true || !(id in WORK_APPS),
    probe: ask ? APPS.map((app) => <OfferProbe key={app.id} app={app} onAnswer={onAnswer} />) : null,
  };
}

function OfferProbe({ app, onAnswer }: { app: WorkApp; onAnswer: (id: string, is: boolean) => void }) {
  const { data, error } = useToolQuery(`${app.id}.connections.list`, {});
  const is = data ? offered(data) : error ? true : null;
  useEffect(() => {
    if (is !== null) onAnswer(app.id, is);
  }, [app.id, is, onAnswer]);
  return null;
}
