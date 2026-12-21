// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, Icon, Input, Notice, Skeleton } from '@mados/ui';
import { Hash, Plus } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { ToolCallError } from '../api/tools.ts';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ReadError, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { SettingsCard, SettingsCardBody, SettingsField, SettingsSection } from '../settings/section.tsx';
import { openSignInWindow, type SignInWindow } from '../shared/sign-in-window.ts';

type Connection = ToolOutput<'slack.connections.list'>['connections'][number];

const SLACK_READS = ['slack.connections.list'] as const;

export function channelsOf(text: string): string[] {
  const names = text
    .split(/[\s,;]+/)
    .map((c) => c.trim().replace(/^#/, '').toLowerCase())
    .filter((c) => c !== '');
  return [...new Set(names)].map((c) => `#${c}`);
}

type Connecting = { problem: string | null; blockedUrl: string | null; waiting: boolean };

export function SlackSection() {
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const connections = useToolQuery('slack.connections.list', {});
  const [open, setOpen] = useState(false);
  const [channels, setChannels] = useState('');
  const [connecting, setConnecting] = useState<Connecting | null>(null);
  const signIn = useRef<SignInWindow | null>(null);
  useEffect(() => () => signIn.current?.cancel(), []);
  const picked = channelsOf(channels);

  const start = () => {
    signIn.current?.cancel();
    const asked = picked;
    setConnecting({ problem: null, blockedUrl: null, waiting: true });
    const opened = openSignInWindow({
      name: 'mados-slack-approval',
      type: 'slack-sign-in',
      ask: () => api.call('slack.connections.approval', {}),
      onBlocked: (url) => setConnecting((now) => (now ? { ...now, blockedUrl: url } : now)),
    });
    signIn.current = opened;
    void opened.result.then(async (outcome) => {
      if (signIn.current !== opened) return;
      signIn.current = null;
      if (outcome.kind === 'closed') return setConnecting(null);
      if (outcome.kind === 'failed') return setConnecting({ problem: outcome.error instanceof ToolCallError ? outcome.error.message : String(outcome.error), blockedUrl: null, waiting: false });
      if (outcome.kind === 'refused') return setConnecting({ problem: outcome.reason ?? t('slack.noCode'), blockedUrl: null, waiting: false });
      const done = await change({
        tool: 'slack.connections.create',
        input: { code: outcome.code, state: outcome.state, channels: asked },
        undoable: false,
        done: (made) => t('slack.connected', { workspace: made.workspaceName ?? made.workspace }),
        refresh: SLACK_READS,
        onError: (error) => {
          setConnecting({ problem: error.message, blockedUrl: null, waiting: false });
          return true;
        },
      });
      if (done.ok) {
        setConnecting(null);
        setOpen(false);
        setChannels('');
      }
    });
  };

  const live = (connections.data?.connections ?? []).filter((c) => c.status !== 'disconnected');
  return (
    <SettingsSection width="form" data-testid="slack-settings">
      <SectionHeader
        title={t('settings.section.slack')}
        actions={
          open ? null : (
            <Button variant="primary" onClick={() => setOpen(true)} data-testid="slack-connect">
              <Icon icon={Plus} size="sm" />
              {t('slack.connect')}
            </Button>
          )
        }
      />
      {open ? (
        <SettingsCard
          title={t('slack.connectTitle')}
          footer={
            <>
              <Button variant="ghost" onClick={() => { signIn.current?.cancel(); setConnecting(null); setOpen(false); }}>
                {t('slack.cancel')}
              </Button>
              <Button variant="primary" disabled={picked.length === 0 || connecting?.waiting === true} onClick={start} data-testid="slack-approve">
                {t('slack.continue')}
              </Button>
            </>
          }
        >
          <SettingsCardBody>
            <SettingsField label={t('slack.channels')} htmlFor="slack-channels" hint={t('slack.channelsHint')}>
              <Input id="slack-channels" value={channels} placeholder={t('slack.channelsPlaceholder')} onChange={(e) => setChannels(e.target.value)} data-testid="slack-channels" />
            </SettingsField>
          </SettingsCardBody>
          {connecting?.problem ? (
            <Notice tone="danger" title={t('slack.notConnected')} description={connecting.problem} data-testid="slack-connect-problem" />
          ) : connecting?.waiting ? (
            <Notice
              tone="info"
              title={t('slack.waiting')}
              description={connecting.blockedUrl === null ? t('slack.waitingDescription') : t('slack.blocked')}
              data-testid="slack-connect-waiting"
              action={
                connecting.blockedUrl === null ? undefined : (
                  <Button asChild size="sm">
                    <a href={connecting.blockedUrl} target="mados-slack-approval" rel="opener">
                      {t('slack.openApproval')}
                    </a>
                  </Button>
                )
              }
            />
          ) : null}
        </SettingsCard>
      ) : null}
      {connections.error ? <ReadError error={connections.error} onRetry={() => void connections.refresh()} /> : null}
      {!connections.data && !connections.error ? <Skeleton className="h-24 w-full" /> : null}
      {connections.data && live.length === 0 && !open ? (
        <SettingsCard>
          <EmptyState icon={Hash} title={t('slack.empty')} data-testid="slack-empty" />
        </SettingsCard>
      ) : null}
      {live.map((c) => (
        <ConnectionCard
          key={c.id}
          connection={c}
          onReconnect={() => {
            setChannels(c.channels.join(', '));
            setOpen(true);
          }}
        />
      ))}
    </SettingsSection>
  );
}

function ConnectionCard({ connection, onReconnect }: { connection: Connection; onReconnect: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [problem, setProblem] = useState<string | null>(null);
  const disconnect = () =>
    void change({
      tool: 'slack.connections.delete',
      input: { id: connection.id },
      undoable: false,
      done: () => t('slack.disconnected', { workspace: connection.workspaceName ?? connection.workspace }),
      refresh: SLACK_READS,
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    });
  return (
    <SettingsCard
      data-testid="slack-connection"
      title={connection.workspaceName ?? connection.workspace}
      description={connection.channels.join(', ')}
      aside={
        <>
          <Badge tone={connection.status === 'connected' ? 'success' : 'danger'}>{t(`slack.status.${connection.status}` as MessageKey)}</Badge>
          {connection.status === 'revoked' ? (
            <Button size="sm" variant="primary" onClick={onReconnect} data-testid="slack-reconnect">
              {t('connections.reconnect')}
            </Button>
          ) : null}
          <Button size="sm" variant="ghost" onClick={disconnect} data-testid="slack-disconnect">
            {connection.status === 'revoked' ? t('connections.remove') : t('slack.disconnect')}
          </Button>
        </>
      }
    >
      {connection.status === 'revoked' ? <Notice tone="warning" className="mt-3" title={t('slack.revoked')} description={t('slack.revokedDescription')} /> : null}
      {problem ? <Notice tone="danger" className="mt-3" title={t('slack.notDisconnected')} description={problem} /> : null}
    </SettingsCard>
  );
}
