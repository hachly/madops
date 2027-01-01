// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Notice } from '@mados/ui';
import { useEffect, useState } from 'react';
import { useApi, useNamedToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { useIntent } from '../shared/act.tsx';
import { useProgram } from './context.tsx';
import { CopyButton, CopyLink, Field } from './shared.tsx';
import { errorOf } from '../api/tools.ts';

interface Pair {
  id: string;
  origin: string;
}
interface State {
  enabled: boolean;
  eligible: boolean;
  request: Pair | null;
  approvals: Pair[];
}

function secureUrl(value: unknown) {
  if (typeof value !== 'string') return null;
  try {
    const url = new URL(value);
    if (url.protocol !== 'https:' || url.username || url.password || !/^[a-z0-9.-]+\.[a-z]+$/.test(url.hostname)) return null;
    return url;
  } catch {
    return null;
  }
}

function parse(value: string) {
  const [origin,id,extra] = value.trim().split('#');
  if (!origin || !id || extra !== undefined || secureUrl(origin)?.origin !== origin || !/^[\da-f]{8}(-[\da-f]{4}){3}-[\da-f]{12}$/.test(id)) return null;
  return {origin,id};
}

export function pairingCode(): string {
  return new URLSearchParams(window.location.search).get('pair') ?? '';
}

function approveLink(at: URL, request: Pair): string {
  const link = new URL(at.href);
  link.searchParams.set('pair', request.origin + '#' + request.id);
  return link.href;
}

function PublishedLink({request, endpoint, approveAt}: {request: Pair; endpoint: string; approveAt: URL}) {
  const {t} = useApp();
  const [attempt, setAttempt] = useState(0);
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    const abort = new AbortController();
    async function lookup() {
      const response = await fetch(endpoint, {
        method: 'POST', credentials: 'omit', redirect: 'error', cache:'no-store',
        referrerPolicy: 'origin', body: request.id, signal: abort.signal,
      });
      if (!response.ok) return null;
      const payload = await response.json() as {url?:unknown};
      const link = secureUrl(payload.url);
      return link && /^\/r\/[a-z0-9_-]{2,63}$/.test(link.pathname) && !link.search && !link.hash ? link.href : null;
    }
    void lookup().catch(() => null).then(link => { if (!abort.signal.aborted) setUrl(link); });
    return () => abort.abort();
  }, [endpoint, request.id, attempt]);
  return (
    <>
      {url ? <CopyLink label={t('partnerCloud.link')} url={url} /> : (
        <>
          <p>{t('partnerCloud.how', {host: approveAt.host})}</p>
          <Button size="sm" asChild>
            <a href={approveLink(approveAt, request)} target="_blank" rel="noopener noreferrer">{t('partnerCloud.open', {host: approveAt.host})}</a>
          </Button>
          <div className="flex items-center gap-2">
            <code className="min-w-0 break-all text-small">{request.origin}#{request.id}</code>
            <CopyButton value={request.origin + '#' + request.id} />
          </div>
        </>
      )}
      <Button size="sm" variant="secondary" onClick={() => setAttempt(n=>n+1)}>{t('partnerCloud.check')}</Button>
    </>
  );
}

export function CloudConnection() {
  const {t} = useApp();
  const {data,admin,allowed} = useProgram();
  const api = useApi();
  const intent = useIntent();
  const query = useNamedToolQuery<State>('accounts.partner-cloud.get',!admin && allowed('owner') ? {} : null);
  const invited = pairingCode();
  const [code,setCode] = useState(invited);
  const [busy,setBusy] = useState(false);
  const [error,setError] = useState('');
  const state = query.data;
  const remote = secureUrl(data.settings.cloudUrl);
  if (!state || !(state.enabled || state.approvals.length || (state.eligible && invited))) return null;
  const proposed = parse(code);
  async function change(input:object) {
    setBusy(true);
    setError('');
    try {
      await api.changeNamed('accounts.partner-cloud.update', input, {operationId:intent.operationFor(input)});
      intent.after();
      setCode('');
      await query.refresh();
    } catch (cause) {
      const failure = errorOf(cause);
      intent.after(failure);
      setError(failure.message);
    } finally { setBusy(false); }
  }
  return (
    <details className="rounded-xl border border-border bg-surface p-4 text-body" open={state.enabled || Boolean(invited) || undefined}>
      <summary className="cursor-pointer text-body-medium">{t('partnerCloud.title')}</summary>
      <div className="mt-3 flex flex-col items-start gap-3">
        {error && <Notice tone="danger" title={error} />}
        {state.enabled && remote && (
          <>
            <p>{t('partnerCloud.intro')} <strong>{remote.host}</strong></p>
            {state.request && state.request.origin === window.location.origin ? (
              <>
                <PublishedLink key={state.request.id} request={state.request} endpoint={new URL('/partner/connection',remote).href} approveAt={remote} />
                <Button size="sm" variant="ghost" disabled={busy} onClick={() => void change({action:'disconnect'})}>{t('partnerCloud.disconnect')}</Button>
              </>
            ) : <Button size="sm" disabled={busy} onClick={() => void change({action:'request',origin:window.location.origin})}>{t('partnerCloud.request')}</Button>}
          </>
        )}
        {state.eligible && (
          <form className="flex w-full flex-col items-start gap-2" onSubmit={ev => {
            ev.preventDefault();
            if (proposed) void change({action:'approve',...proposed});
          }}>
            <Field label={t('partnerCloud.enter')} value={code} onChange={ev=>setCode(ev.target.value)} autoComplete="off" />
            {proposed && <p>{t('partnerCloud.confirm')} <strong>{proposed.origin}</strong></p>}
            <Button size="sm" type="submit" disabled={busy || !proposed}>{t('partnerCloud.approve')}</Button>
          </form>
        )}
        {state.approvals.map(pair => (
          <div key={pair.id} className="flex flex-wrap items-center gap-3">
            <span>{pair.origin} · {pair.id.slice(0,8)}</span>
            <Button size="sm" variant="secondary" disabled={busy} onClick={()=>void change({action:'revoke',id:pair.id})}>{t('partnerCloud.revoke')}</Button>
          </div>
        ))}
      </div>
    </details>
  );
}
