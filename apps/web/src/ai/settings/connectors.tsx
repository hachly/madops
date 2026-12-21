// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent, EmptyState, Icon, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { Plug, Plus } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsChange } from '../../settings/access.tsx';
import { SettingsList, SettingsSection } from '../../settings/section.tsx';
import { CheckList, Field, Refusal } from '../common.tsx';
import type { CatalogServer, Connector, ConnectorTarget, LiveAgent, Routine } from '../types.ts';

const READS = ['connectors.list'] as const;

export function ConnectorsSection() {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const connected = useToolQuery('connectors.list', {});
  const catalog = useToolQuery('connectors.catalog.list', {});
  const agents = useToolQuery('live-ai-agents.list', { limit: 200 });
  const routines = useToolQuery('routines.list', {});
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<Connector | null>(null);
  const serverName = (key: string) => catalog.data?.servers.find((s) => s.key === key)?.name ?? key;
  const targetName = (target: ConnectorTarget) =>
    target.kind === 'in-app-assistant'
      ? t('ai.connectors.assistant')
      : target.kind === 'live-ai-agent'
        ? (agents.data?.agents.find((a) => a.id === target.agentId)?.name ?? t('ai.connectors.liveAgent'))
        : (routines.data?.routines.find((r) => r.id === target.routineId)?.name ?? t('ai.connectors.routine'));
  return (
    <SettingsSection width="form" data-testid="settings-ai-connectors">
      <SectionHeader
        title={t('settings.section.ai-connectors')}
        actions={
          <Button variant="primary" onClick={() => setAdding(true)} disabled={!catalog.data?.servers.length} data-testid="connect-server">
            <Icon icon={Plus} size="sm" />
            {t('ai.connectors.connect')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      {connected.error && !connected.data ? <ReadError error={connected.error} onRetry={() => void connected.refresh()} /> : null}
      <SettingsList>
      {!connected.data && !connected.error ? <Skeleton className="m-4 h-row" /> : null}
      {connected.data && connected.data.connectors.length === 0 ? <EmptyState icon={Plug} title={t('ai.connectors.none')} /> : null}
      {connected.data && connected.data.connectors.length > 0 ? (
          <ul className="flex flex-col divide-y divide-border" aria-label={t('settings.section.ai-connectors')}>
            {connected.data.connectors.map((c) => (
              <li key={c.id} className="flex flex-wrap items-center gap-2 px-4 py-3" data-testid="connector-row">
                <div className="flex min-w-0 flex-1 flex-col">
                  <span className="text-body-medium text-text">{serverName(c.server)}</span>
                  <span className="text-small text-text-muted">
                    {t('ai.connectors.to', { target: targetName(c.target) })} · {t('ai.connectors.toolCount', { count: format.number(c.tools.length) })}
                  </span>
                </div>
                <Button size="sm" variant="ghost" onClick={() => setEditing(c)}>
                  {t('ai.connectors.change')}
                </Button>
                <Button size="sm" variant="ghost" onClick={() => void change({ tool: 'connectors.delete', input: { id: c.id }, done: () => t('ai.connectors.disconnected', { name: serverName(c.server) }), refresh: READS })} data-testid="disconnect">
                  {t('ai.connectors.disconnect')}
                </Button>
              </li>
            ))}
          </ul>
      ) : null}
      </SettingsList>
      <ConnectDialog open={adding} onClose={() => setAdding(false)} servers={catalog.data?.servers ?? []} agents={agents.data?.agents ?? []} routines={routines.data?.routines ?? []} />
      <ChangeDialog connector={editing} server={catalog.data?.servers.find((s) => s.key === editing?.server) ?? null} onClose={() => setEditing(null)} />
    </SettingsSection>
  );
}

function ConnectDialog({ open, onClose, servers, agents, routines }: { open: boolean; onClose: () => void; servers: CatalogServer[]; agents: LiveAgent[]; routines: Routine[] }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [serverKey, setServerKey] = useState('');
  const [target, setTarget] = useState('assistant');
  const [tools, setTools] = useState<string[]>([]);
  const [key, setKey] = useState('');
  const [accepted, setAccepted] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const server = servers.find((s) => s.key === serverKey) ?? null;
  const targetInput = (): ConnectorTarget => (target.startsWith('agent:') ? { kind: 'live-ai-agent', agentId: target.slice(6) } : target.startsWith('routine:') ? { kind: 'routine', routineId: target.slice(8) } : { kind: 'in-app-assistant' });
  const reset = () => {
    setServerKey('');
    setTarget('assistant');
    setTools([]);
    setKey('');
    setAccepted(false);
    setError(null);
  };
  const submit = async () => {
    if (!server) return;
    const done = await change({
      tool: 'connectors.create',
      input: { server: server.key, target: targetInput(), tools, termsVersion: server.terms.version, ...(key ? { apiKey: key } : {}) },
      done: () => t('ai.connectors.connected', { name: server.name }),
      refresh: READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (done.ok) {
      reset();
      onClose();
    }
  };
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) {
          reset();
          onClose();
        }
      }}
    >
      <DialogContent title={t('ai.connectors.connect')} closeLabel={t('shell.close')} data-testid="connect-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void submit();
          }}
        >
          <Refusal error={error} />
          <Field label={t('ai.connectors.server')} htmlFor="connector-server">
            <Select
              value={serverKey}
              onValueChange={(next) => {
                setServerKey(next);
                setTools(servers.find((s) => s.key === next)?.tools.map((x) => x.name) ?? []);
                setAccepted(false);
              }}
            >
              <SelectTrigger id="connector-server">
                <SelectValue placeholder={t('ai.connectors.pickServer')} />
              </SelectTrigger>
              <SelectContent>
                {servers.map((s) => (
                  <SelectItem key={s.key} value={s.key}>
                    {s.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
          <Field label={t('ai.connectors.target')} htmlFor="connector-target">
            <Select value={target} onValueChange={setTarget}>
              <SelectTrigger id="connector-target">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="assistant">{t('ai.connectors.assistant')}</SelectItem>
                {agents.map((a) => (
                  <SelectItem key={a.id} value={`agent:${a.id}`}>
                    {t('ai.connectors.agentNamed', { name: a.name })}
                  </SelectItem>
                ))}
                {routines.map((r) => (
                  <SelectItem key={r.id} value={`routine:${r.id}`}>
                    {t('ai.connectors.routineNamed', { name: r.name })}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
          {server ? (
            <>
              <Field label={t('ai.connectors.tools')} error={error?.fieldMessage('tools') ?? null}>
                <CheckList idPrefix="connector-tool" value={tools} onChange={setTools} options={server.tools.map((x) => ({ id: x.name, label: x.name, hint: x.description }))} />
              </Field>
              {server.needsKey ? (
                <Field label={t('ai.connectors.key')} htmlFor="connector-key" error={error?.fieldMessage('apiKey') ?? null}>
                  <Input id="connector-key" type="password" autoComplete="off" className="font-mono text-mono" value={key} onChange={(e) => setKey(e.target.value)} />
                </Field>
              ) : null}
              <div className="flex flex-col gap-2 rounded-md border border-border bg-surface-subtle p-3">
                <p className="text-small-medium text-text">{t('ai.connectors.terms')}</p>
                <p className="text-small text-text-secondary">{server.terms.summary}</p>
                <a href={server.terms.url} target="_blank" rel="noreferrer noopener" className="text-small text-text-accent hover:underline">
                  {t('ai.connectors.readTerms')}
                </a>
                <label className="flex items-center gap-2 text-body text-text">
                  <Checkbox checked={accepted} onCheckedChange={(next) => setAccepted(next === true)} data-testid="connector-accept" />
                  {t('ai.connectors.accept')}
                </label>
              </div>
            </>
          ) : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={!server || !accepted || tools.length === 0 || (server.needsKey && !key)} data-testid="connector-submit">
              {t('ai.connectors.connectSubmit')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function ChangeDialog({ connector, server, onClose }: { connector: Connector | null; server: CatalogServer | null; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [tools, setTools] = useState<string[]>([]);
  const [key, setKey] = useState('');
  const [seen, setSeen] = useState<Connector | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  if (connector !== seen) {
    setSeen(connector);
    setTools(connector?.tools ?? []);
    setKey('');
    setError(null);
  }
  return (
    <Dialog open={connector !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('ai.connectors.changeTitle', { name: server?.name ?? connector?.server ?? '' })} closeLabel={t('shell.close')}>
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            if (!connector) return;
            void change({
              tool: 'connectors.update',
              input: { id: connector.id, tools, ...(key ? { apiKey: key } : {}) },
              done: () => t('ai.connectors.changed'),
              refresh: READS,
              onError: (refused) => {
                setError(refused);
                return true;
              },
            }).then((done) => done.ok && onClose());
          }}
        >
          <Refusal error={error} />
          <CheckList idPrefix="change-tool" value={tools} onChange={setTools} options={(server?.tools ?? connector?.tools.map((name) => ({ name, description: '' })) ?? []).map((x) => ({ id: x.name, label: x.name, ...(x.description ? { hint: x.description } : {}) }))} />
          {server?.needsKey ? (
            <Field label={t('ai.connectors.newKey')} htmlFor="change-key">
              <Input id="change-key" type="password" autoComplete="off" className="font-mono text-mono" value={key} onChange={(e) => setKey(e.target.value)} />
            </Field>
          ) : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={tools.length === 0}>
              {t('ai.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
