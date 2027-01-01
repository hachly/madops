// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { approvalOf, signInFromAddress } from '../../shared/sign-in-window.ts';
import { BusyIcon, SignInWaiting, useSignInWait } from '../../shared/sign-in-wait.tsx';
import { googleFeatureOf, useGoogleDisclosure } from '../../shared/google-disclosure.tsx';
import { Button, Combobox, Dialog, DialogContent, EmptyState, Icon, Input, Label, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { CircleUserRound, ExternalLink, Plus, RefreshCw, Unplug } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { useAsksAds } from '../../account/running-ads.tsx';
import { useSettingsChange } from '../../settings/access.tsx';
import { AdIf, MakesAdsNote, useAdCan, type AdAccountRow } from './common.tsx';
import { LeadMapping, useQuestionWords } from './editor/editor-lead-form.tsx';
import { AccessLine, AccessLink, META, PickOwn, type Access, type OwnChoices, type Picked } from './own-access.tsx';
import { AccountStatus, PartCard, SETTINGS_READS, TableBox } from './settings-common.tsx';

function Actions({ account: a, onReconnect }: { account: AdAccountRow; onReconnect: () => void }) {
  const { t } = useApp();
  const { start, busy, dialog } = useAsksAds({ adAccountId: a.id, network: a.networkLabel, signedIn: a.status === 'connected' && a.makesAds !== 'no' }, t('marketing.accounts.disconnectTitle', { name: a.name }), t('marketing.accounts.disconnect'));
  return (
    <>
      {a.status !== 'connected' ? (
        <AdIf tool="ad-accounts.connect">
          <Button size="sm" disabled={busy} onClick={onReconnect} data-testid={`ads-settings-reconnect-${a.name}`}>
            <Icon icon={RefreshCw} size="sm" />
            {t('ads.settings.accounts.reconnect')}
          </Button>
        </AdIf>
      ) : null}
      {a.status !== 'disconnected' ? (
        <AdIf tool="ad-accounts.disconnect">
          <Button size="sm" variant="ghost" disabled={busy} aria-busy={busy || undefined} onClick={() => start({ tool: 'ad-accounts.disconnect', input: { id: a.id }, manage: true, done: () => t('ads.settings.accounts.disconnected', { name: a.name }), refresh: SETTINGS_READS })} data-testid={`ads-settings-disconnect-${a.name}`}>
            <BusyIcon busy={busy} icon={Unplug} />
            {t('ads.settings.accounts.disconnect')}
          </Button>
        </AdIf>
      ) : null}
      {dialog}
    </>
  );
}

export function AccountsPart({ network, label, accounts }: { network: string; label: string; accounts: readonly AdAccountRow[] }) {
  const { t } = useApp();
  const can = useAdCan();
  const { change } = useSettingsChange();
  const [connecting, setConnecting] = useState<string | null>(null);
  const [leadAccount, setLeadAccount] = useState<AdAccountRow | null>(null);
  const refresh = [...SETTINGS_READS];
  return (
    <PartCard
      icon={CircleUserRound}
      title={t('ads.settings.accounts.title')}
      testId="ads-settings-accounts"
      actions={
        <AdIf tool="ad-accounts.connect">
          <Button variant="primary" onClick={() => setConnecting(network)} data-testid="ads-settings-connect">
            <Icon icon={Plus} size="sm" />
            {t('ads.settings.connect')}
          </Button>
        </AdIf>
      }
    >
      {accounts.length === 0 ? (
        <EmptyState icon={CircleUserRound} title={t('ads.settings.accounts.empty', { network: label })} className="py-12" data-testid="ads-settings-accounts-empty" />
      ) : (
        <>
          <TableBox>
            <Table aria-label={t('ads.settings.accounts.title')}>
              <TableHeader>
                <TableRow>
                  <TableHead>{t('ads.settings.col.account')}</TableHead>
                  <TableHead>{t('ads.settings.col.status')}</TableHead>
                  <TableHead>{t('ads.settings.col.currency')}</TableHead>
                  <TableHead>{t('ads.settings.col.sync')}</TableHead>
                  <TableHead className="w-48">
                    <span className="sr-only">{t('ads.settings.col.actions')}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {accounts.map((a) => (
                  <TableRow key={a.id} className="h-auto" data-testid={`ads-settings-account-${a.name}`}>
                    <TableCell className="py-2">
                      <div className="flex min-w-0 flex-col">
                        <span className="truncate text-body-medium text-text">{a.name}</span>
                        <Mono className="truncate text-text-muted">{t('ads.settings.accounts.id', { id: a.id })}</Mono>
                      </div>
                    </TableCell>
                    <TableCell className="py-2">
                      <div className="flex min-w-0 flex-col items-start gap-0.5">
                        <AccountStatus status={a.status} />
                        <MakesAdsNote account={a} network={label} inline />
                        {a.statusReason ? (
                          <span className="max-w-64 truncate text-small text-text-muted" title={a.statusReason}>
                            {a.statusReason}
                          </span>
                        ) : null}
                      </div>
                    </TableCell>
                    <TableCell>
                      <Mono>{a.currency}</Mono>
                    </TableCell>
                    <TableCell>
                        <Switch
                          checked={a.syncCampaigns}
                          disabled={a.status === 'disconnected' || !can('ad-accounts.update')}
                          onCheckedChange={(on) =>
                            void change({ tool: 'ad-accounts.update', input: { id: a.id, syncCampaigns: on }, manage: true, done: () => t(on ? 'ads.settings.accounts.syncOn' : 'ads.settings.accounts.syncOff', { name: a.name }), refresh })
                          }
                          aria-label={t('ads.settings.col.sync')}
                          data-testid={`ads-settings-sync-${a.name}`}
                        />
                    </TableCell>
                    <TableCell className="text-end">
                      <div className="flex items-center justify-end gap-1">
                        <AdIf tool="ad-leads.sources.list">
                          <Button size="sm" onClick={() => setLeadAccount(a)}>{t('ads.settings.leadSources')}</Button>
                        </AdIf>
                        <Actions key={a.status} account={a} onReconnect={() => setConnecting(a.network)} />
                      </div>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </TableBox>
        </>
      )}
      {leadAccount && <LeadSources account={leadAccount} onClose={() => setLeadAccount(null)} />}
      <ConnectDialog network={connecting} onClose={() => setConnecting(null)} />
    </PartCard>
  );
}

export function LeadSources({ account, onClose }: { account: Pick<AdAccountRow, 'id' | 'name' | 'network' | 'status'>; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const [webhook, setWebhook] = useState<{ url: string; key: string } | null>(null);
  const [hookError, setHookError] = useState('');
  const sources = useToolQuery('ad-leads.sources.list', { adAccountId: account.id });
  const [selected, setSelected] = useState('');
  const [showLeads, setShowLeads] = useState(false);
  const questionWords = useQuestionWords();
  const forms = useToolQuery('ad-leads.forms.list', { adAccountId: account.id, allPages: true });
  const known = sources.data?.sources ?? [];
  const list = forms.data?.forms ?? known.map((s) => ({ ref: s.ref, name: s.name, status: '', questions: [] }));
  const form = [selected, known[0]?.ref].map((ref) => list.find((f) => f.ref === ref)).find(Boolean) ?? list[0];
  const source = known.find((s) => s.ref === form?.ref);
  const problem = forms.error?.message ?? forms.data?.problem;
  const recent = useToolQuery('ad-leads.received.list', source && showLeads ? { formId: source.id } : null);
  return (
    <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <DialogContent title={t('ads.settings.leadSources')} description={account.name} closeLabel={t('shell.close')} data-testid="ad-lead-sources">
        {account.network === 'google-ads' && account.status === 'connected' && (webhook ? <>
          <Label>{t('ads.settings.webhookUrl')}<Input readOnly value={webhook.url} /></Label>
          <Label>{t('ads.settings.webhookKey')}<Input readOnly value={webhook.key} /></Label>
        </> : <AdIf tool="ad-leads.webhook.prepare">
          <Button onClick={() => void api.call('ad-leads.webhook.prepare', { adAccountId: account.id }).then(setWebhook).catch((e: Error) => setHookError(e.message))}>{t('ads.settings.showWebhook')}</Button>
          {hookError && <p role="alert">{hookError}</p>}
        </AdIf>)}
        {problem ? <Notice tone="warning" title={problem} /> : null}
        {form ? <>
          <Combobox
            className="w-full"
            options={list.map((f) => ({ id: f.ref, label: f.name, ...(f.status && f.status !== 'active' ? { hint: f.status } : {}) }))}
            value={form.ref}
            onValueChange={(ref) => { if (ref) setSelected(ref); }}
            testId="ad-lead-source"
            text={{ label: t('ads.settings.leadSources'), placeholder: t('ads.settings.leadSources'), search: t('ads.editor.searchForms'), empty: t('shared.record.empty'), loading: t('ads.editor.searching') }}
          />
          {source ? <p className="text-body text-text-muted">{t('ads.settings.leadTotals', { added: format.number(source.added), rejected: format.number(source.rejected) })}</p> : null}
          {source && source.added > 0 && <details open={showLeads} onToggle={(e) => setShowLeads(e.currentTarget.open)}>
            <summary className="cursor-pointer text-body-medium">{t('ads.settings.recentLeads')}</summary>
            {recent.data?.leads.map((lead) => <div key={lead.id} className="my-2 rounded-md border border-border p-3">
              <p className="text-small text-text-muted">{format.dateTime(new Date(lead.answeredAt))}</p>
              <dl className="mt-2 grid grid-cols-3 gap-x-3 gap-y-1 text-body">
                {Object.entries(lead.answers).map(([q, value]) => <div key={q} className="contents">
                  <dt className="text-text-muted">{questionWords(q)}</dt>
                  <dd className="col-span-2 break-words">{/^recording_[0-9]+$/.test(q) && value.startsWith('https://') ? <a href={value} target="_blank" rel="noreferrer" className="text-text-accent underline">{t('ads.settings.openRecording')}</a> : value}</dd>
                </div>)}
              </dl>
            </div>)}
          </details>}
          <LeadMapping
            key={form.ref}
            source={{ adAccountId: account.id, formRef: form.ref }}
            questions={[...new Set([...(form.questions ?? []).map((q) => q.key), ...(source?.questions ?? [])])]}
            labels={Object.fromEntries((form.questions ?? []).map((q) => [q.key, q.label]))}
          />
        </> : problem ? null : <p>{forms.loading ? t('ads.editor.searching') : t('ads.settings.noLeadSources')}</p>}
      </DialogContent>
    </Dialog>
  );
}

export function ConnectDialog({ network: start, onClose }: { network: string | null; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const networks = useToolQuery('ad-accounts.networks', {});
  const [network, setNetwork] = useState('');
  const [link, setLink] = useState<string | null>(null);
  const [code, setCode] = useState('');
  const [accountId, setAccountId] = useState('');
  const [access, setAccess] = useState<Access>('own');
  const [choices, setChoices] = useState<OwnChoices | null>(null);
  const [error, setError] = useState<string | null>(null);
  const wait = useSignInWait();
  const disclosure = useGoogleDisclosure();
  const chosen = networks.data?.networks.find((n) => n.name === network);
  const ways = (chosen?.access?.length ?? 0) > 0;
  const own = ways && access === 'own';
  useEffect(() => {
    wait.stop();
    if (start !== null) {
      setNetwork(start);
      setLink(null);
      setCode('');
      setAccountId('');
      setAccess('own');
      setChoices(null);
      setError(null);
    }
  }, [start]);

  const finishOwn = async (asked: string, returned: { code: string; state?: string }) => {
    const live = wait.connect();
    try {
      const { choices: offered } = await api.call('ad-accounts.connect', { network: asked, ...returned });
      if (!live()) return;
      setChoices(offered);
    } catch (caught) {
      if (!live()) return;
      setError((caught as Error).message);
    }
    setLink(null);
    wait.rest();
  };

  const pick = async (picked: Picked) => {
    const live = wait.connect();
    setError(null);
    const result = await change({
      tool: 'ad-accounts.connect',
      input: { network, ...picked },
      manage: true,
      done: () => t('ads.settings.connected'),
      refresh: [...SETTINGS_READS],
      onError: (e) => {
        if (live()) setError(e.message);
        return live();
      },
    });
    if (!live()) return result.ok;
    wait.rest();
    if (result.ok) onClose();
    return result.ok;
  };

  const connect = async (asked: string, returned: { code: string; state?: string }, only: string) => {
    const live = wait.connect();
    setError(null);
    const result = await change({
      tool: 'ad-accounts.connect',
      input: { network: asked, ...returned, ...(asked === 'meta-ads' && only ? { metaAdAccountId: only } : {}) },
      manage: true,
      done: () => t('ads.settings.connected'),
      refresh: [...SETTINGS_READS],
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
    const asked = network;
    const only = accountId.trim();
    const linkOf = async () => (await api.call('ad-accounts.connect', { network: asked, ...(own ? { access: 'own' as const } : {}) })).signInUrl;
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
      name: 'mados-ad-sign-in',
      type: 'social-sign-in',
      ask: async () => {
        const url = await linkOf();
        const approval = url ? approvalOf(url) : null;
        if (!url || !approval) throw new Error(t('marketing.accounts.signInFailed', { reason: '' }));
        return approval;
      },
      onAsked: (approval) => setLink(approval.url),
      accept: (data) => data['network'] === asked,
    });
    if (outcome === null) return;
    if (outcome.kind === 'closed') return;
    if (outcome.kind === 'failed') return setError(outcome.error instanceof Error ? outcome.error.message : String(outcome.error));
    if (outcome.kind === 'refused') return setError(t('marketing.accounts.signInFailed', { reason: outcome.reason ?? '' }));
    const returned = { code: outcome.code, state: outcome.state };
    await (own ? finishOwn(asked, returned) : connect(asked, returned, only));
  };

  const finishFromAddress = () => {
    const returned = signInFromAddress(link, code.trim());
    if (!returned) {
      setError(t('marketing.accounts.returnMismatch'));
      return;
    }
    wait.stop();
    setCode('');
    void (own ? finishOwn(network, returned) : connect(network, returned, accountId.trim()));
  };
  return (
    <Dialog open={start !== null} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('ads.settings.connect')} closeLabel={t('shell.close')} data-testid="ads-connect-dialog">
        {networks.data !== undefined && networks.data.networks.length === 0 ? (
          <EmptyState icon={CircleUserRound} title={t('ads.noNetwork.title')} description={t('ads.noNetwork.line')} className="py-8" data-testid="ads-no-network" />
        ) : (
        <div className="flex flex-col gap-3">
          {choices ? <PickOwn choices={choices} onPick={pick} onAgain={() => { setChoices(null); setError(null); }} /> : <>
          <Select value={network} disabled={wait.busy} onValueChange={(v) => { wait.stop(); setNetwork(v); setLink(null); setCode(''); setAccountId(''); setError(null); }}>
            <SelectTrigger aria-label={t('ads.settings.network')} data-testid="ads-connect-network">
              <SelectValue placeholder={t('ads.settings.pickNetwork')} />
            </SelectTrigger>
            <SelectContent>
              {(networks.data?.networks ?? []).map((n) => (
                <SelectItem key={n.name} value={n.name} data-testid={`ads-connect-network-${n.name}`}>
                  {n.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {ways ? <AccessLine value={access} /> : null}
          {network === 'meta-ads' && !own ? (
            <label className="flex flex-col gap-1 text-small">
              {t('marketing.adAccounts.onlyId')}
              <Input inputMode="numeric" value={accountId} onChange={(e) => setAccountId(e.target.value)} maxLength={32} />
              <span className="text-text-muted">{t('marketing.adAccounts.onlyIdHint')}</span>
            </label>
          ) : null}
          <Button variant="primary" disabled={!network || wait.busy} aria-busy={wait.phase === 'opening' || undefined} onClick={() => disclosure.ask(googleFeatureOf(network), () => void signIn())} data-testid="ads-connect-sign-in">
            <BusyIcon busy={wait.phase === 'opening'} icon={ExternalLink} />
            {chosen ? t('ads.settings.signIn', { network: ways ? META : chosen.label }) : t('ads.settings.signInPlain')}
          </Button>
          {ways ? <AccessLink value={access} disabled={wait.busy} onChange={(a) => { wait.stop(); setAccess(a); setLink(null); setCode(''); setError(null); }} /> : null}
          {link && !chosen?.signIn ? (
            <form
              className="flex flex-col gap-2 border-t border-border pt-3"
              onSubmit={(e) => {
                e.preventDefault();
                if (code.trim()) void connect(network, { code: code.trim() }, accountId.trim());
              }}
            >
              <p className="text-body text-text-muted">
                {t('ads.settings.codeHelp')}{' '}
                <a href={link} target="_blank" rel="noreferrer" className="text-text-accent">
                  {t('ads.settings.openSignIn')}
                </a>
              </p>
              <div className="flex gap-2">
                <Input aria-label={t('ads.settings.code')} value={code} onChange={(e) => setCode(e.target.value)} autoComplete="off" data-testid="ads-connect-code" />
                <Button type="submit" disabled={!code.trim() || wait.busy} aria-busy={wait.busy || undefined} data-testid="ads-connect-finish">
                  <BusyIcon busy={wait.busy} />
                  {t('ads.settings.finish')}
                </Button>
              </div>
            </form>
          ) : null}
          {link && chosen?.signIn ? (
            <SignInWaiting wait={wait} link={link} code={code} onCode={setCode} onFinish={finishFromAddress} finish={t('ads.settings.finish')} testId="ads-connect" />
          ) : null}
          </>}
          {error ? <Notice tone="danger" title={error} /> : null}
          {disclosure.dialog}
        </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
