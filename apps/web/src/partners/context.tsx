// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Notice, Skeleton } from '@mados/ui';
import { createContext, useContext, useRef, useState, type ReactNode } from 'react';
import { useApi, useNamedToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { useIntent } from '../shared/act.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import { partnerLinks, type Data, type Partner } from './model.ts';
import { errorOf } from '../api/tools.ts';

type PartnerAction = ToolInput<'partners.update' | 'partners.manage'>['action'];
interface Program {
  admin: boolean;
  busy: boolean;
  account: Partner | undefined;
  links: ReturnType<typeof partnerLinks>;
  name: (id: string) => string;
  allowed: (permission: string) => boolean;
  money: (micros: number, currency?: string) => string;
  date: (value?: string | null) => string;
  data: Data;
  save: <T = object>(action: PartnerAction, data: object) => Promise<T | null>;
  refresh: () => Promise<void>;
}
const PartnerContext = createContext<Program | null>(null);

export function useProgram() {
  const value = useContext(PartnerContext);
  if (!value) throw new Error('Missing partner context');
  return value;
}

export function ProgramProvider({ admin, children }: { admin: boolean; children: ReactNode }) {
  const api = useApi();
  const { t, format } = useApp();
  const query = useNamedToolQuery<Data>(admin ? 'partners.admin' : 'partners.dashboard', {});
  const intent = useIntent();
  const lock = useRef(false);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ error?: string } | null>(null);
  async function save<T>(action: PartnerAction, data: object): Promise<T | null> {
    if (lock.current) return null;
    lock.current = true;
    setBusy(true);
    setResult(null);
    try {
      const input = { action, data };
      const response = await api.changeNamed<T>(admin ? 'partners.manage' : 'partners.update', input, { operationId: intent.operationFor(input) });
      intent.after();
      if (action !== 'quote') {
        setResult({});
        api.cache.invalidate('partners.access');
        if (action === 'sign') api.cache.invalidate('accounts.partner-cloud.get');
        await query.refresh();
      }
      return response.data;
    } catch (cause) {
      const error = errorOf(cause);
      intent.after(error);
      setResult({ error: error.message });
      return null;
    } finally {
      lock.current = false;
      setBusy(false);
    }
  }
  if (query.error)
    return (
      <Notice
        tone="danger"
        title={t('partner.loadError')}
        description={query.error.message}
        action={<Button onClick={() => void query.refresh()}>{t('records.retry')}</Button>}
      />
    );
  if (!query.data) return <Skeleton className="h-48 w-full" />;
  const data = query.data;
  const names = new Map(data.partners.map((p) => [p.accountId, p.name]));
  const account = admin ? undefined : data.partners[0];
  const value: Program = {
    busy,
    save,
    data,
    admin,
    account,
    links: account ? partnerLinks(data.settings, account, data.campaigns) : { referral: '', recruitment: '' },
    refresh: query.refresh,
    allowed: (permission) => admin || data.permissions.includes('owner') || data.permissions.includes(permission),
    name: (id) => names.get(id) ?? id,
    date: (value) => (value ? format.date(new Date(value)) : '—'),
    money: (micros, currency) => format.micros(micros, currency || data.settings.currency || 'USD'),
  };
  return (
    <PartnerContext.Provider value={value}>
      {result && (
        <div className="sticky top-0 z-20" role="status">
          <Notice
            title={result.error || t('partner.saved')}
            tone={result.error ? 'danger' : 'success'}
            action={
              <Button size="sm" onClick={() => setResult(null)}>
                {t('shell.close')}
              </Button>
            }
          />
        </div>
      )}
      {children}
    </PartnerContext.Provider>
  );
}
