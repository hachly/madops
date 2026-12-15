// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, FieldRow, Icon, Input, Notice, Switch } from '@mados/ui';
import { ExternalLink, Unplug } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolInput, ToolName, ToolOutput } from '../api/tools.generated.ts';
import { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { SectionHeader } from '../settings/access.tsx';
import { useToast } from '../shell/toasts.tsx';
import { Loaded } from './parts.tsx';

type Connection = ToolOutput<'relay-connection.get'>;

const READ = 'relay-connection.get';
export const RELAY_SETUP_FLAG = 'madops.setup.relay';

export function useRelaySection(): boolean {
  return useToolQuery(READ, {}).data?.available === true;
}

const hostOf = (address: string): string => {
  try {
    return new URL(address).host;
  } catch {
    return address;
  }
};

export function RelaySection() {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const connection = useToolQuery(READ, {});
  const [problem, setProblem] = useState<string | null>(null);
  const [finishing, setFinishing] = useState(false);
  const returned = useRef(false);

  useEffect(() => {
    if (returned.current) return;
    returned.current = true;
    const query = new URLSearchParams(window.location.search);
    const code = query.get('code');
    const state = query.get('state');
    const refused = query.get('error');
    if (code === null && refused === null) return;
    window.history.replaceState(null, '', window.location.pathname);
    if (refused !== null || code === null || state === null) {
      setProblem(t('relay.cancelled'));
      return;
    }
    setFinishing(true);
    void api
      .change('relay-connection.finish', { code, state })
      .then(() => {
        api.cache.invalidate(READ);
        toast({ message: t('relay.connectedToast') });
      })
      .catch((caught: unknown) => setProblem(caught instanceof ToolCallError ? caught.message : String(caught)))
      .finally(() => setFinishing(false));
  }, [api, t, toast]);

  return (
    <div className="flex max-w-200 flex-col gap-4" data-testid="settings-relay">
      <SectionHeader title={t('settings.section.relay')} description={t('relay.description')} />
      {problem !== null ? <Notice tone="danger" title={t('relay.failed')} description={problem} data-testid="relay-problem" /> : null}
      {finishing ? <Notice tone="info" title={t('relay.finishing')} data-testid="relay-finishing" /> : null}
      <Loaded query={connection} rows={3}>
        {(data) => (data.connected ? <Connected data={data} onProblem={setProblem} /> : finishing ? null : <Choose data={data} onProblem={setProblem} />)}
      </Loaded>
    </div>
  );
}

function Choose({ data, onProblem }: { data: Connection; onProblem: (problem: string | null) => void }) {
  const { t } = useApp();
  const api = useApi();
  const [choice, setChoice] = useState<'relay' | 'own'>('relay');
  const [relay, setRelay] = useState(data.defaultRelay ?? '');
  const [busy, setBusy] = useState(false);

  const connect = async () => {
    setBusy(true);
    onProblem(null);
    try {
      const returnsTo = `${window.location.origin}${window.location.pathname}`;
      const started = await api.change('relay-connection.start', { returnsTo, ...(relay.trim() === '' ? {} : { relay: relay.trim() }) });
      window.location.assign(started.data.address);
    } catch (caught) {
      onProblem(caught instanceof ToolCallError ? caught.message : String(caught));
      setBusy(false);
    }
  };

  return (
    <Card title={t('relay.choose')}>
      <fieldset className="flex flex-col gap-3 px-3 py-3" data-testid="relay-choice">
        <label className="flex items-start gap-3 text-body text-text">
          <input type="radio" name="relay-choice" className="mt-1" checked={choice === 'relay'} onChange={() => setChoice('relay')} data-testid="relay-choice-relay" />
          <span className="flex flex-col gap-0.5">
            <span className="text-body-medium">{t('relay.choice.relay')}</span>
            <span className="text-small text-text-muted">{t('relay.choice.relayHint')}</span>
          </span>
        </label>
        <label className="flex items-start gap-3 text-body text-text">
          <input type="radio" name="relay-choice" className="mt-1" checked={choice === 'own'} onChange={() => setChoice('own')} data-testid="relay-choice-own" />
          <span className="flex flex-col gap-0.5">
            <span className="text-body-medium">{t('relay.choice.own')}</span>
            <span className="text-small text-text-muted">{t('relay.choice.ownHint')}</span>
          </span>
        </label>
        {choice === 'relay' ? (
          <div className="flex flex-col gap-3">
            <FieldRow label={t('relay.address')} htmlFor="relay-address">
              <Input id="relay-address" type="url" inputMode="url" placeholder={t('relay.addressPlaceholder')} value={relay} onChange={(e) => setRelay(e.target.value)} />
            </FieldRow>
            <Button variant="primary" className="self-start" disabled={busy || (relay.trim() === '' && data.defaultRelay === null)} onClick={() => void connect()} data-testid="relay-connect">
              {busy ? t('relay.connecting') : t('relay.connect')}
            </Button>
          </div>
        ) : (
          <p className="text-body text-text-secondary" data-testid="relay-own-note">
            {t('relay.ownNote')}
          </p>
        )}
      </fieldset>
    </Card>
  );
}

function Connected({ data, onProblem }: { data: Connection; onProblem: (problem: string | null) => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const toast = useToast();
  const [busy, setBusy] = useState(false);
  const fixed = data.source === 'settings';

  const act = async <N extends ToolName>(tool: N, input: ToolInput<N>, done: string) => {
    setBusy(true);
    onProblem(null);
    try {
      await api.change(tool, input);
      api.cache.invalidate(READ);
      toast({ message: done });
    } catch (caught) {
      onProblem(caught instanceof ToolCallError ? caught.message : String(caught));
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <Card
        title={
          <span className="inline-flex flex-wrap items-center gap-2" data-testid="relay-state">
            {t('relay.connectedTo', { host: hostOf(data.relay ?? '') })}
            {data.level !== null ? <Badge data-testid="relay-level">{t(`relay.level.${data.level === 'approved' ? 'approved' : 'instant'}` as MessageKey)}</Badge> : null}
          </span>
        }
      >
        <div className="flex flex-col gap-3 px-3 py-3">
          <p className="text-body text-text-secondary">{fixed ? t('relay.fromSettings') : data.connectedAt !== null ? t('relay.since', { when: format.dateTime(new Date(data.connectedAt)) }) : null}</p>
          {data.suspended !== null ? <Notice tone="danger" title={t('relay.suspended')} description={data.suspended} data-testid="relay-suspended" /> : null}
          {data.balance !== null ? (
            <p className="text-body text-text" data-testid="relay-balance">
              {t('relay.balance', { amount: format.micros(data.balance.micros, data.balance.currency) })}
            </p>
          ) : null}
          <p className="text-small text-text-muted">{t('relay.balanceHint')}</p>
          <div className="flex flex-wrap items-center gap-2">
            {data.account !== null ? (
              <Button asChild variant="secondary">
                <a href={data.account} target="_blank" rel="noreferrer" data-testid="relay-account">
                  <Icon icon={ExternalLink} size="sm" />
                  {t('relay.account')}
                </a>
              </Button>
            ) : null}
            {fixed ? null : (
              <Button variant="danger" disabled={busy} onClick={() => void act('relay-connection.disconnect', {}, t('relay.disconnectedToast'))} data-testid="relay-disconnect">
                <Icon icon={Unplug} size="sm" />
                {t('relay.disconnect')}
              </Button>
            )}
          </div>
        </div>
      </Card>
      <Card title={t('relay.providers')}>
        <ul className="flex flex-col gap-3 px-3 py-3" data-testid="relay-providers">
          {data.providers.map((p) => (
            <li key={p.provider} className="flex items-start justify-between gap-3" data-testid="relay-provider" data-provider={p.provider} data-through={p.through}>
              <span className="flex flex-col gap-0.5">
                <span className="text-body-medium text-text">{t(`relay.provider.${p.provider}` as MessageKey)}</span>
                <span className="text-small text-text-muted">{t(`relay.through.${p.through}` as MessageKey)}</span>
              </span>
              {p.own && !fixed ? (
                <Switch
                  checked={p.through === 'relay'}
                  disabled={busy}
                  aria-label={t('relay.switch', { provider: t(`relay.provider.${p.provider}` as MessageKey) })}
                  onCheckedChange={(on) => void act('relay-connection.switch', { provider: p.provider, through: on ? 'relay' : 'own' }, t('relay.switched'))}
                  data-testid="relay-switch"
                />
              ) : null}
            </li>
          ))}
        </ul>
      </Card>
    </>
  );
}
