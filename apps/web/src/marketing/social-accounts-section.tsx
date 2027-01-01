// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Checkbox, Dialog, DialogContent, Icon, Input, Label, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea } from '@mados/ui';
import { ExternalLink, Plus, Share2, UserPlus, Users } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { ReadState } from '../money/common.tsx';
import { ReadOnlyNotice, SectionHeader, useSettingsChange } from '../settings/access.tsx';
import { approvalOf, signInFromAddress } from '../shared/sign-in-window.ts';
import { BusyIcon, SignInWaiting, useSignInWait } from '../shared/sign-in-wait.tsx';
import { googleFeatureOf, useGoogleDisclosure, YOUTUBE_TERMS_URL } from '../shared/google-disclosure.tsx';
import { ConnectionBadge, SOCIAL_READS, signingInHint, socialConnection, useSocialSignIn } from '../shared/reconnect.tsx';
import { CopyLine, StatusBadge } from './common.tsx';
import { type AccountGroup, type SocialAccount } from './types.ts';

const READS = [...SOCIAL_READS];

type Listed = ToolOutput<'social-accounts.list'>['accounts'][number];

export function SocialAccountsSection() {
  const { t, format } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const list = useToolQuery('social-accounts.list', {});
  const invites = useToolQuery('social-accounts.invites.list', {});
  const networks = useToolQuery('social-accounts.networks', {});
  const signIn = useSocialSignIn();
  const [connecting, setConnecting] = useState<string | null>(null);
  const [disconnecting, setDisconnecting] = useState<SocialAccount | null>(null);
  const [leaving, setLeaving] = useState(false);
  const [again, setAgain] = useState<string | null>(null);
  const disclosure = useGoogleDisclosure();
  const reconnect = (a: Listed) => {
    const network = a.connectedThrough?.network ?? a.network;
    if (!networks.data?.networks.find((n) => n.name === network)?.signIn) return setConnecting(network);
    disclosure.ask(googleFeatureOf(network), () => {
      setAgain(a.id);
      signIn.start(network);
    });
  };
  const disconnect = async () => {
    const a = disconnecting;
    if (!a) return;
    setLeaving(true);
    const left = await change({
      tool: 'social-accounts.disconnect',
      input: { id: a.id },
      manage: true,
      done: () => t('marketing.accounts.disconnected', { name: a.name }),
      apply: () => api.cache.update<{ accounts: Listed[] }>('social-accounts.list', (d) => ({ ...d, accounts: d.accounts.map((x) => (x.id === a.id ? { ...x, status: 'disconnected' } : x)) })),
      refresh: READS,
    });
    setLeaving(false);
    if (left.ok) setDisconnecting(null);
  };
  const [group, setGroup] = useState<AccountGroup | 'new' | null>(null);
  const [inviting, setInviting] = useState(false);
  const accounts = list.data?.accounts ?? [];

  return (
    <div className="flex flex-col gap-4" data-testid="social-accounts">
      <SectionHeader title={t('settings.section.social-accounts')} />
      <div className="flex flex-wrap gap-2">
        <Button variant="primary" onClick={() => setConnecting('')} data-testid="connect-social">
          <Icon icon={Plus} size="sm" />
          {t('marketing.accounts.connect')}
        </Button>
        <Button onClick={() => setInviting(true)} data-testid="invite-client">
          <Icon icon={UserPlus} size="sm" />
          {t('marketing.accounts.invite')}
        </Button>
      </div>
      <ReadOnlyNotice />
      {signIn.waiting ? (
        <Notice
          tone={signIn.waiting.problem ? 'danger' : 'info'}
          title={signIn.waiting.problem ?? t('messaging.channels.signingIn', { channel: networks.data?.networks.find((n) => n.name === signIn.waiting?.target)?.label ?? signIn.waiting.target })}
          description={signIn.waiting.problem ? undefined : signingInHint(t, signIn.phase)}
          action={
            <Button size="sm" variant="ghost" onClick={signIn.cancel}>
              {signIn.waiting.problem ? t('shell.close') : t('records.cancel')}
            </Button>
          }
          data-testid="reconnect-waiting"
        />
      ) : null}
      <ReadState query={list} empty={(d) => d.accounts.length === 0} icon={Share2} emptyTitle={t('marketing.accounts.empty')} testId="social-accounts">
        {(d) => (
          <Card>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t('marketing.accounts.name')}</TableHead>
                  <TableHead>{t('marketing.accounts.network')}</TableHead>
                  <TableHead>{t('marketing.col.status')}</TableHead>
                  <TableHead>{t('marketing.accounts.connectedAt')}</TableHead>
                  <TableHead className="w-48">
                    <span className="sr-only">{t('marketing.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {d.accounts.map((a) => (
                  <TableRow key={a.id} data-testid={`social-account-${a.name}`}>
                    <TableCell>{a.name}</TableCell>
                    <TableCell>
                      {a.networkLabel} <span className="text-text-muted">· {t(`marketing.accounts.kind.${a.kind}` as MessageKey)}</span>
                      {a.network === 'youtube' && a.status !== 'disconnected' ? (
                        <p className="text-small">
                          <a href={YOUTUBE_TERMS_URL} target="_blank" rel="noreferrer noopener" className="text-text-accent underline" data-testid={`social-account-youtube-terms-${a.name}`}>
                            {t('google.disclosure.youtubeTermsLink')}
                          </a>
                        </p>
                      ) : null}
                      {a.connectedThrough ? (
                        <p className="text-small text-text-muted" data-testid={`social-account-through-${a.name}`}>
                          {t('marketing.accounts.connectedThrough', { network: a.connectedThrough.label })}
                        </p>
                      ) : null}
                    </TableCell>
                    <TableCell>
                      <ConnectionBadge connection={socialConnection(a.status)} />
                      {a.statusReason ? <p className="pt-1 text-small whitespace-normal text-text-muted">{a.statusReason}</p> : null}
                    </TableCell>
                    <TableCell>{format.date(new Date(a.connectedAt))}</TableCell>
                    <TableCell className="text-end">
                      {a.status !== 'connected' ? (
                        <Button size="sm" variant={a.status === 'needs-reconnect' ? 'primary' : 'secondary'} disabled={signIn.busy} aria-busy={(signIn.busy && again === a.id) || undefined} onClick={() => reconnect(a)} data-testid={`reconnect-${a.name}`}>
                          <BusyIcon busy={signIn.busy && again === a.id} />
                          {t('connections.reconnect')}
                        </Button>
                      ) : null}
                      {a.status !== 'disconnected' ? (
                        <Button size="sm" variant="ghost" onClick={() => setDisconnecting(a)} data-testid={a.status === 'connected' ? `disconnect-${a.name}` : `remove-${a.name}`}>
                          {a.status === 'connected' ? t('marketing.accounts.disconnect') : t('connections.remove')}
                        </Button>
                      ) : null}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </Card>
        )}
      </ReadState>

      <NetworksCard onConnect={(name) => setConnecting(name)} />

      <Card
        title={t('marketing.groups.title')}
        actions={
          <Button size="sm" onClick={() => setGroup('new')} disabled={accounts.length === 0} data-testid="group-new">
            <Icon icon={Plus} size="sm" />
            {t('marketing.groups.new')}
          </Button>
        }
      >
        {list.data?.groups.length ? (
          <ul className="flex flex-col">
            {list.data.groups.map((g) => (
              <li key={g.id} className="flex items-center gap-2 border-b border-border px-3 py-2 last:border-b-0">
                <Icon icon={Users} size="sm" className="text-text-muted" />
                <span className="min-w-0 flex-1 truncate text-body">
                  {g.name} <span className="text-text-muted">· {g.accountIds.map((id) => accounts.find((a) => a.id === id)?.name ?? '').filter(Boolean).join(', ')}</span>
                </span>
                <Button size="sm" variant="ghost" onClick={() => setGroup(g)}>
                  {t('marketing.groups.edit')}
                </Button>
              </li>
            ))}
          </ul>
        ) : null}
      </Card>

      {invites.data?.invites.length ? (
        <Card title={t('marketing.invites.title')}>
          <ul className="flex flex-col">
            {invites.data.invites.map((i) => (
              <li key={i.id} className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2 last:border-b-0" data-testid={`invite-${i.email}`}>
                <span className="min-w-0 flex-1 truncate text-body">{i.email}</span>
                <StatusBadge status={i.status === 'active' && i.expired ? 'expired' : i.status} />
                <span className="text-small text-text-muted">{t('marketing.invites.expires', { when: format.date(new Date(i.expiresAt)) })}</span>
                {i.emailStatus && i.emailStatus !== 'sent' ? <Badge tone="warning">{i.emailDetail ?? i.emailStatus}</Badge> : null}
                {i.status === 'active' && !i.expired ? (
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => void change({ tool: 'social-accounts.invites.revoke', input: { id: i.id }, manage: true, done: () => t('marketing.invites.revoked'), refresh: READS })}
                  >
                    {t('marketing.invites.revoke')}
                  </Button>
                ) : null}
              </li>
            ))}
          </ul>
        </Card>
      ) : null}

      <ConnectDialog network={connecting} onClose={() => setConnecting(null)} />
      {disclosure.dialog}
      <Dialog open={disconnecting !== null} onOpenChange={(o) => (o || leaving ? null : setDisconnecting(null))}>
        <DialogContent
          title={disconnecting?.status === 'needs-reconnect' ? t('connections.removeTitle', { name: disconnecting.name }) : t('marketing.accounts.disconnectTitle', { name: disconnecting?.name ?? '' })}
          description={disconnecting?.status === 'needs-reconnect' ? t('connections.removeDescription') : t('marketing.accounts.disconnectDescription')}
          closeLabel={t('shell.close')}
        >
          <div className="flex justify-end gap-2">
            <Button variant="ghost" disabled={leaving} onClick={() => setDisconnecting(null)}>
              {t('records.cancel')}
            </Button>
            <Button
              variant="danger"
              disabled={leaving}
              aria-busy={leaving || undefined}
              data-testid="disconnect-confirm"
              onClick={() => void disconnect()}
            >
              <BusyIcon busy={leaving} />
              {disconnecting?.status === 'needs-reconnect' ? t('connections.remove') : t('marketing.accounts.disconnect')}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
      <GroupDialog group={group} accounts={accounts.filter((a) => a.status !== 'disconnected')} onClose={() => setGroup(null)} />
      <InviteDialog open={inviting} onClose={() => setInviting(false)} />
    </div>
  );
}

function NetworksCard({ onConnect }: { onConnect: (network: string) => void }) {
  const { t } = useApp();
  const networks = useToolQuery('social-accounts.networks', {});
  const available = networks.data?.networks ?? [];
  if (available.length === 0) return null;
  const kind = (k: string) => t(`marketing.accounts.kind.${k}` as MessageKey);
  return (
    <Card title={t('marketing.accounts.networks')} data-testid="social-networks">
      <ul className="flex flex-col">
        {available.map((n) => (
          <li key={n.name} className="flex min-h-row items-center gap-2 border-b border-border px-3 py-2 last:border-b-0" data-testid={`social-network-${n.name}`}>
            <span className="min-w-0 flex-1 truncate text-body">
              {n.label} <span className="text-text-muted">· {kind(n.kind)}</span>
            </span>
            <Button size="sm" onClick={() => onConnect(n.name)} data-testid={`social-network-connect-${n.name}`}>
              {t('marketing.accounts.connectOne')}
            </Button>
          </li>
        ))}
      </ul>
    </Card>
  );
}

function ConnectDialog({ network: start, onClose }: { network: string | null; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const networks = useToolQuery('social-accounts.networks', {});
  const [network, setNetwork] = useState('');
  const [link, setLink] = useState<string | null>(null);
  const [code, setCode] = useState('');
  const [error, setError] = useState<string | null>(null);
  const chosen = networks.data?.networks.find((n) => n.name === network);
  const wait = useSignInWait();
  const disclosure = useGoogleDisclosure();

  useEffect(() => {
    wait.stop();
    if (start !== null) {
      setNetwork(start);
      setLink(null);
      setCode('');
      setError(null);
    }
  }, [start]);

  const finish = async (input: { network: string; code: string; state?: string }) => {
    const live = wait.connect();
    setError(null);
    const result = await change({
      tool: 'social-accounts.connect',
      input,
      manage: true,
      done: (r) => t('marketing.accounts.connected', { count: r.accounts.length }),
      refresh: READS,
      onError: (e) => {
        if (live()) setError(e.message);
        return live();
      },
    });
    if (!live()) return;
    if (result.ok) onClose();
    else wait.rest();
  };

  const signIn = async () => {
    setError(null);
    setCode('');
    setLink(null);
    const linkOf = async () => (await api.call('social-accounts.connect', { network })).signInUrl;
    if (!chosen?.signIn) {
      const live = wait.open();
      try {
        const url = await linkOf();
        if (!live()) return;
        if (url) setLink(url);
      } catch (caught) {
        if (!live()) return;
        setError((caught as Error).message);
      }
      wait.rest();
      return;
    }
    const outcome = await wait.signIn({
      name: 'mados-social-sign-in',
      type: 'social-sign-in',
      ask: async () => {
        const url = await linkOf();
        const approval = url ? approvalOf(url) : null;
        if (!url || !approval) throw new Error(t('marketing.accounts.signInFailed', { reason: '' }));
        return approval;
      },
      onAsked: (approval) => setLink(approval.url),
      accept: (data) => data['network'] === network,
    });
    if (outcome === null) return;
    if (outcome.kind === 'closed') return;
    if (outcome.kind === 'failed') return setError(outcome.error instanceof Error ? outcome.error.message : String(outcome.error));
    if (outcome.kind === 'refused') return setError(t('marketing.accounts.signInFailed', { reason: outcome.reason ?? '' }));
    await finish({ network, code: outcome.code, state: outcome.state });
  };

  const finishFromAddress = () => {
    const returned = signInFromAddress(link, code.trim());
    if (!returned) {
      setError(t('marketing.accounts.returnMismatch'));
      return;
    }
    wait.stop();
    setCode('');
    void finish({ network, ...returned });
  };

  return (
    <Dialog open={start !== null} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('marketing.accounts.connect')} closeLabel={t('shell.close')} data-testid="connect-dialog">
        <div className="flex flex-col gap-3">
          <Label htmlFor="connect-network">{t('marketing.accounts.network')}</Label>
          <Select
            value={network}
            disabled={wait.busy}
            onValueChange={(v) => {
              wait.stop();
              setNetwork(v);
              setLink(null);
              setError(null);
            }}
          >
            <SelectTrigger id="connect-network" data-testid="connect-network">
              <SelectValue placeholder={t('marketing.accounts.pickNetwork')} />
            </SelectTrigger>
            <SelectContent>
              {(networks.data?.networks ?? []).map((n) => (
                <SelectItem key={n.name} value={n.name} data-testid={`network-${n.name}`}>
                  {n.label} · {t(`marketing.accounts.kind.${n.kind}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Button variant="primary" disabled={!network || wait.busy} aria-busy={wait.phase === 'opening' || undefined} onClick={() => disclosure.ask(googleFeatureOf(network), () => void signIn())} data-testid="connect-sign-in">
            <BusyIcon busy={wait.phase === 'opening'} icon={ExternalLink} />
            {chosen ? t('marketing.accounts.signIn', { network: chosen.label }) : t('marketing.accounts.pickNetwork')}
          </Button>
          {link && !chosen?.signIn ? (
            <form
              className="flex flex-col gap-2 border-t border-border pt-3"
              onSubmit={(e) => {
                e.preventDefault();
                if (code.trim()) void finish({ network, code: code.trim() });
              }}
            >
              <p className="text-body text-text-muted">
                {t('marketing.accounts.codeHelp')}{' '}
                <a href={link} target="_blank" rel="noreferrer" className="text-text-accent">
                  {t('marketing.accounts.openSignIn')}
                </a>
              </p>
              <Label htmlFor="connect-code">{t('marketing.accounts.code')}</Label>
              <div className="flex gap-2">
                <Input id="connect-code" value={code} onChange={(e) => setCode(e.target.value)} autoComplete="off" data-testid="connect-code" />
                <Button type="submit" disabled={!code.trim() || wait.busy} aria-busy={wait.busy || undefined} data-testid="connect-finish">
                  <BusyIcon busy={wait.busy} />
                  {t('marketing.accounts.finish')}
                </Button>
              </div>
            </form>
          ) : null}
          {link && chosen?.signIn ? (
            <SignInWaiting wait={wait} link={link} code={code} onCode={setCode} onFinish={finishFromAddress} finish={t('marketing.accounts.finish')} testId="connect-social" />
          ) : null}
          {error ? <Notice tone="danger" title={error} data-testid="connect-error" /> : null}
          {disclosure.dialog}
        </div>
      </DialogContent>
    </Dialog>
  );
}

function GroupDialog({ group, accounts, onClose }: { group: AccountGroup | 'new' | null; accounts: SocialAccount[]; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState('');
  const [ids, setIds] = useState<string[]>([]);
  useEffect(() => {
    if (group === null) return;
    setName(group === 'new' ? '' : group.name);
    setIds(group === 'new' ? [] : group.accountIds);
  }, [group]);
  const id = group !== null && group !== 'new' ? group.id : null;
  const save = async (deleted = false) => {
    const result = await change({
      tool: 'social-accounts.groups.update',
      input: { ...(id ? { id } : {}), ...(deleted ? { deleted: true } : { name: name.trim(), accountIds: ids }) },
      manage: true,
      done: () => (deleted ? t('marketing.groups.deleted') : t('marketing.groups.saved')),
      refresh: READS,
    });
    if (result.ok) onClose();
  };
  return (
    <Dialog open={group !== null} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={id ? t('marketing.groups.edit') : t('marketing.groups.new')} closeLabel={t('shell.close')}>
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            if (name.trim()) void save();
          }}
        >
          <Label htmlFor="group-name">{t('marketing.groups.name')}</Label>
          <Input id="group-name" value={name} onChange={(e) => setName(e.target.value)} data-testid="group-name" />
          <div className="flex max-h-56 flex-col gap-1 overflow-y-auto">
            {accounts.map((a) => (
              <label key={a.id} className="flex min-h-control items-center gap-2 text-body">
                <Checkbox checked={ids.includes(a.id)} onCheckedChange={(c) => setIds((now) => (c === true ? [...now, a.id] : now.filter((x) => x !== a.id)))} />
                {a.name} <span className="text-text-muted">· {a.networkLabel}</span>
              </label>
            ))}
          </div>
          <div className="flex justify-between gap-2">
            {id ? (
              <Button variant="danger" type="button" onClick={() => void save(true)}>
                {t('marketing.groups.delete')}
              </Button>
            ) : (
              <span />
            )}
            <Button variant="primary" type="submit" disabled={!name.trim() || ids.length === 0} data-testid="group-save">
              {t('marketing.groups.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function InviteDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [email, setEmail] = useState('');
  const [message, setMessage] = useState('');
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const send = async () => {
    setError(null);
    const result = await change({
      tool: 'social-accounts.invites.create',
      input: { email: email.trim(), ...(message.trim() ? { message: message.trim() } : {}) },
      manage: true,
      done: () => t('marketing.invites.sent', { email: email.trim() }),
      refresh: READS,
      onError: (e) => {
        setError(e.message);
        return true;
      },
    });
    if (result.ok) setUrl(result.value.url);
  };
  return (
    <Dialog
      open={open}
      onOpenChange={(o) => {
        if (!o) {
          setUrl(null);
          setEmail('');
          setMessage('');
          onClose();
        }
      }}
    >
      <DialogContent title={t('marketing.accounts.invite')} closeLabel={t('shell.close')} data-testid="invite-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            if (email.trim()) void send();
          }}
        >
          <Label htmlFor="invite-email">{t('marketing.invites.email')}</Label>
          <Input id="invite-email" type="email" value={email} onChange={(e) => setEmail(e.target.value)} data-testid="invite-email" />
          <Label htmlFor="invite-message">{t('marketing.invites.message')}</Label>
          <Textarea id="invite-message" rows={2} value={message} onChange={(e) => setMessage(e.target.value)} />
          {url ? (
            <CopyLine value={url} testId="invite-url" />
          ) : (
            <div className="flex justify-end">
              <Button variant="primary" type="submit" disabled={!email.trim()} data-testid="invite-send">
                {t('marketing.invites.send')}
              </Button>
            </div>
          )}
          {error ? <Notice tone="danger" title={error} /> : null}
        </form>
      </DialogContent>
    </Dialog>
  );
}
