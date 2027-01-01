// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Icon, Input } from '@mados/ui';
import { Plus, X } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { ConfirmDialog } from '../../money/payments/list-parts.tsx';
import { CreateFooter } from '../../shared/create-dialog.tsx';
import { usePeople } from '../../shared/people.tsx';
import { CheckList, Refusal } from '../common.tsx';
import type { LiveAgent } from '../types.ts';
import { SectionCard } from './section.tsx';

type Server = ToolOutput<'connectors.list'>['connectors'][number];
const READS = ['connectors.list'] as const;

export function ServersSection({ agent }: { agent: LiveAgent }) {
  const { t, format } = useApp();
  const act = useAct();
  const { byId } = usePeople();
  const all = useToolQuery('connectors.list', {});
  const [editing, setEditing] = useState<Server | 'new' | null>(null);
  const [leaving, setLeaving] = useState<Server | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const servers = (all.data?.connectors ?? []).filter((c) => c.target.kind === 'live-ai-agent' && c.target.agentId === agent.id);
  const change = async (server: Server, input: Omit<ToolInput<'connectors.update'>, 'id'>) => {
    setBusy(server.id);
    await act({ tool: 'connectors.update', input: { id: server.id, ...input }, done: () => t('ai.servers.saved', { name: server.name }), refresh: READS });
    setBusy(null);
  };
  const add = () => setEditing('new');
  if (!all.data) return null;
  return (
    <SectionCard id="servers" title={t('ai.servers.title')} summary={servers.map((s) => s.name).join(' · ') || t('ai.agent.summary.none')} invite={servers.length ? null : { action: t('ai.servers.add') }}>
      {servers.length ? (
        <ul className="flex flex-col gap-3">
          {servers.map((server) => (
            <li key={server.id} className="flex flex-col gap-2 rounded-md border border-border p-2.5" data-testid="mcp-server">
              <div className="flex min-w-0 flex-col">
                <span className="truncate text-body-medium text-text">{server.name}</span>
                <span className="truncate text-small text-text-muted">{server.host}</span>
                <span className="text-small text-text-muted">{t('ai.servers.addedBy', { name: (server.addedBy ? byId(server.addedBy)?.name : null) ?? t('shared.person.someone'), date: format.date(new Date(server.addedAt)) })}</span>
              </div>
              <div className="max-h-72 overflow-y-auto">
                <CheckList
                  idPrefix={`server-${server.id}`}
                  value={server.tools.filter((tool) => tool.on).map((tool) => tool.name)}
                  onChange={(tools) => void change(server, { tools })}
                  options={server.tools.map((tool) => ({ id: tool.name, label: tool.name, disabled: busy === server.id }))}
                />
              </div>
              <div className="flex flex-wrap gap-2">
                <Button size="sm" variant="ghost" onClick={() => setEditing(server)} data-testid="mcp-edit">
                  {t('ai.agent.fold.edit')}
                </Button>
                <Button size="sm" variant="ghost" disabled={busy === server.id} onClick={() => void change(server, { refresh: true })} data-testid="mcp-refresh">
                  {t('ai.servers.refresh')}
                </Button>
                <Button size="sm" variant="ghost" onClick={() => setLeaving(server)} data-testid="mcp-disconnect">
                  {t('ai.servers.disconnect')}
                </Button>
              </div>
            </li>
          ))}
        </ul>
      ) : null}
      <div>
        <Button size="sm" onClick={add} data-testid="mcp-add">
          <Icon icon={Plus} size="sm" />
          {t('ai.servers.add')}
        </Button>
      </div>
      {editing ? <ServerDialog key={editing === 'new' ? 'new' : editing.id} agentId={agent.id} server={editing === 'new' ? null : editing} onClose={() => setEditing(null)} /> : null}
      {leaving ? (
        <ConfirmDialog
          open
          title={t('ai.servers.disconnectTitle', { name: leaving.name })}
          description={t('ai.servers.disconnectText', { name: agent.name })}
          confirm={t('ai.servers.disconnect')}
          keep={t('records.cancel')}
          onConfirm={() => {
            setLeaving(null);
            void act({ tool: 'connectors.delete', input: { id: leaving.id }, done: () => t('ai.servers.disconnected', { name: leaving.name }), refresh: READS });
          }}
          onClose={() => setLeaving(null)}
          testId="mcp-disconnect-dialog"
        />
      ) : null}
    </SectionCard>
  );
}

function ServerDialog({ agentId, server, onClose }: { agentId: string; server: Server | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [name, setName] = useState(server?.name ?? '');
  const [url, setUrl] = useState('');
  const [key, setKey] = useState('');
  const [keyOff, setKeyOff] = useState(false);
  const [headers, setHeaders] = useState<{ name: string; value: string; kept: boolean }[]>((server?.headers ?? []).map((h) => ({ name: h, value: '', kept: true })));
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const setHeader = (i: number, part: { name?: string; value?: string }) => setHeaders(headers.map((h, n) => (n === i ? { ...h, ...part } : h)));
  const given = headers.filter((h) => h.name.trim() || h.value.trim()).map((h) => ({ name: h.name, ...(h.value.trim() ? { value: h.value } : {}) }));
  const same = server !== null && headers.length === server.headers.length && headers.every((h, i) => h.name === server.headers[i] && !h.value.trim());
  const save = async () => {
    setBusy(true);
    setError(null);
    const refused = { onError: (e: ToolCallError) => (setError(e), true) };
    const saved = server
      ? await act({
          tool: 'connectors.update',
          input: { id: server.id, name, ...(url.trim() ? { url } : {}), ...(key.trim() ? { apiKey: key } : keyOff ? { apiKey: null } : {}), ...(same ? {} : { headers: given }) },
          done: () => t('ai.servers.saved', { name }),
          refresh: READS,
          ...refused,
        })
      : await act({
          tool: 'connectors.create',
          input: { name, url, target: { kind: 'live-ai-agent', agentId }, ...(key.trim() ? { apiKey: key } : {}), ...(given.length ? { headers: given } : {}) },
          done: () => t('ai.servers.connected', { name }),
          refresh: READS,
          ...refused,
        });
    setBusy(false);
    if (saved) onClose();
  };
  const at = (path: string) => error?.fieldMessage(path) ?? null;
  const headerError = headers.map((_, i) => at(`headers.${i}.name`) ?? at(`headers.${i}.value`)).find(Boolean) ?? at('headers');
  const placed = ['name', 'url', 'apiKey'].some((path) => at(path)) || headerError;
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={server ? server.name : t('ai.servers.add')} closeLabel={t('shell.close')} data-testid="mcp-dialog">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {placed ? null : <Refusal error={error} />}
          <FieldRow label={t('ai.servers.name')} htmlFor="mcp-name" error={at('name')}>
            <Input id="mcp-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
          <FieldRow label={t('ai.servers.address')} htmlFor="mcp-url" error={at('url')}>
            <Input id="mcp-url" autoComplete="off" spellCheck={false} placeholder={server ? server.host : 'https://'} value={url} onChange={(e) => setUrl(e.target.value)} />
          </FieldRow>
          <div className="flex items-end gap-2">
            <FieldRow className="min-w-0 flex-1" label={t('ai.servers.key')} htmlFor="mcp-key" error={at('apiKey')}>
              <Input id="mcp-key" type="password" autoComplete="off" className="font-mono text-mono" placeholder={server?.hasKey && !keyOff ? '••••••••' : ''} value={key} onChange={(e) => setKey(e.target.value)} />
            </FieldRow>
            {server?.hasKey && !keyOff ? (
              <Button type="button" size="icon-sm" variant="ghost" aria-label={t('ai.remove')} onClick={() => (setKey(''), setKeyOff(true))} data-testid="mcp-key-off">
                <Icon icon={X} size="sm" />
              </Button>
            ) : null}
          </div>
          {headers.map((h, i) => (
            <div key={i} className="flex items-end gap-2" data-testid="mcp-header">
              <FieldRow className="min-w-0 flex-1" label={t('ai.servers.headerName')} htmlFor={`mcp-header-${i}-name`}>
                <Input id={`mcp-header-${i}-name`} autoComplete="off" value={h.name} onChange={(e) => setHeader(i, { name: e.target.value })} />
              </FieldRow>
              <FieldRow className="min-w-0 flex-1" label={t('ai.servers.headerValue')} htmlFor={`mcp-header-${i}-value`}>
                <Input id={`mcp-header-${i}-value`} type="password" autoComplete="off" placeholder={h.kept ? '••••••••' : ''} value={h.value} onChange={(e) => setHeader(i, { value: e.target.value })} />
              </FieldRow>
              <Button type="button" size="icon-sm" variant="ghost" aria-label={t('ai.remove')} onClick={() => setHeaders(headers.filter((_, n) => n !== i))}>
                <Icon icon={X} size="sm" />
              </Button>
            </div>
          ))}
          {headerError ? (
            <p className="text-small text-danger" role="alert">
              {headerError}
            </p>
          ) : null}
          <div>
            <Button type="button" size="sm" variant="ghost" onClick={() => setHeaders([...headers, { name: '', value: '', kept: false }])} data-testid="mcp-add-header">
              <Icon icon={Plus} size="sm" />
              {t('ai.servers.addHeader')}
            </Button>
          </div>
          <CreateFooter onCancel={onClose} action={t(server ? 'ai.servers.save' : 'ai.servers.connect')} disabled={!name.trim() || (!server && !url.trim())} busy={busy} testId="mcp-submit" />
        </form>
      </DialogContent>
    </Dialog>
  );
}
