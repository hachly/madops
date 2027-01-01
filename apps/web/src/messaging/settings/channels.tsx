// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import { useIntent } from '../../shared/act.tsx';
import {
  Badge,
  Button,
  Combobox,
  Dialog,
  DialogContent,
  FieldRow,
  Icon,
  Input,
  Mono,
  Notice,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Switch,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  Textarea,
} from '@mados/ui';
import { WHATSAPP_TEMPLATE_LANGUAGES } from '@mados/shared/whatsapp';
import { ExternalLink, Eye, EyeOff, Link2, Plug, Plus, RefreshCw, Trash2, Unplug } from 'lucide-react';
import { useSearch } from '@tanstack/react-router';
import { useEffect, useMemo, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { SettingsCard, SettingsSection } from '../../settings/section.tsx';
import { CHANNEL_READS, ConnectionBadge, META_SIGN_IN, channelConnection, signingInHint, useMetaSignIn } from '../../shared/reconnect.tsx';
import { CONNECTING } from '../../shared/sign-in-wait.tsx';
import { channelText, type ChannelAccount } from '../../conversations/types.ts';
import { TemplateSheet, templateTone, useLanguageName, useTemplateName, type Template } from './whatsapp-template.tsx';

interface AccountRow extends ChannelAccount {
  displayName: string | null;
  connectedAt: string;
  quality: { rating: 'high' | 'medium' | 'low'; messagingLimit: number | null } | null;
  standing: { nameStatus: string | null; nameRejection: string | null; businessVerification: string | null; pinSet: boolean } | null;
}

const sound = (account: AccountRow) => channelConnection(account.status) === 'connected' && !(account.channel === 'telegram' && account.statusReason);

function WhatsAppStanding({ account }: { account: AccountRow }) {
  const { t } = useApp();
  const lines: { key: string; text: string }[] = [];
  const quality = account.quality;
  if (quality && quality.rating !== 'high') lines.push({ key: 'quality', text: t(`messaging.whatsapp.quality.${quality.rating}`) });
  const standing = account.standing;
  if (standing?.nameStatus === 'declined' || standing?.nameStatus === 'expired' || standing?.nameStatus === 'none') {
    const name = account.displayName ?? account.name;
    lines.push({
      key: 'name',
      text: `${t(`messaging.whatsapp.name.${standing.nameStatus}`, { name })}${standing.nameStatus === 'declined' && standing.nameRejection ? ` ${standing.nameRejection}` : ''}`,
    });
  }
  if (standing?.businessVerification && standing.businessVerification !== 'verified' && standing.businessVerification !== 'pending') {
    lines.push({ key: 'verification', text: t(`messaging.whatsapp.verification.${standing.businessVerification}` as MessageKey) });
  }
  if (lines.length === 0) return null;
  return (
    <ul className="mt-1 flex flex-col gap-0.5" aria-label={t('messaging.whatsapp.standing')} data-testid="whatsapp-standing">
      {lines.map((line) => (
        <li key={line.key} className="text-caption text-warning" data-testid={`whatsapp-standing-${line.key}`}>
          {line.text}
        </li>
      ))}
    </ul>
  );
}

function TwoStepPin({ account }: { account: AccountRow }) {
  const { t } = useApp();
  const [shown, setShown] = useState(false);
  const read = useToolQuery('channel-accounts.pin.get', shown ? { id: account.id } : null);
  const pin = shown ? (read.data?.pin ?? null) : null;
  return (
    <div className="mt-2 flex flex-wrap items-center gap-2 text-small text-text-secondary" data-testid="whatsapp-pin">
      {t('messaging.whatsapp.pin')}
      <Mono className="text-mono-meta text-text">{pin ?? '••••••'}</Mono>
      <Button variant="ghost" size="sm" onClick={() => setShown(!shown)} aria-label={t(shown ? 'messaging.whatsapp.pinHide' : 'messaging.whatsapp.pinShow')} data-testid="whatsapp-pin-show">
        <Icon icon={shown ? EyeOff : Eye} size="sm" />
      </Button>
      {read.error ? <span className="text-danger">{read.error.message}</span> : null}
    </div>
  );
}

const META_WHATSAPP_PRICING = 'https://developers.facebook.com/docs/whatsapp/pricing';

const CONNECTABLE = ['whatsapp', 'facebook', 'instagram', 'telegram', 'tiktok'] as const;
const READS = CHANNEL_READS;

function ConnectDialog({ channel, named, onClose }: { channel: string | null; named: string; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState(named);
  const [secret, setSecret] = useState('');
  const [state, setState] = useState('');
  const [linked, setLinked] = useState(true);
  const [problem, setProblem] = useState<string | null>(null);
  const [taken, setTaken] = useState<string | null>(null);
  const intent = useIntent();
  const bot = channel === 'telegram';
  const connect = async () => {
    if (!channel) return;
    setProblem(null);
    const done = await change({
      tool: 'channel-accounts.connect',
      intent,
      input: {
        channel,
        ...(name.trim() ? { name: name.trim() } : {}),
        credentials: bot ? { token: secret.trim(), ...(taken ? { replace: 'true' } : {}) } : { code: secret.trim(), ...(state.trim() ? { state: state.trim() } : {}) },
        includeLinked: !bot && linked,
      },
      done: (r) => t('messaging.channels.connected', { count: r.connected.length }),
      refresh: READS,
      onError: (error) => {
        (error.body.fields?.some((f) => f.path === 'credentials.replace') ? setTaken : setProblem)(error.message);
        return true;
      },
    });
    if (done.ok) {
      setName('');
      setSecret('');
      setState('');
      onClose();
    }
  };
  return (
    <Dialog open={channel !== null} onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent
        title={channel ? t('messaging.channels.connectTitle', { channel: t(channelText(channel)) }) : ''}
        description={bot ? t('messaging.channels.botHint') : t('messaging.channels.signInHint')}
        closeLabel={t('shell.close')}
      >
        <div className="flex flex-col gap-3">
          <FieldRow label={t('messaging.channels.accountName')} htmlFor="connect-name">
            <Input id="connect-name" value={name} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
          <FieldRow label={bot ? t('messaging.channels.botToken') : t('messaging.channels.signInCode')} htmlFor="connect-secret">
            <Input id="connect-secret" type={bot ? 'password' : 'text'} autoComplete="off" value={secret} onChange={(e) => { setSecret(e.target.value); setTaken(null); }} data-testid="connect-secret" />
          </FieldRow>
          {channel && META_SIGN_IN.has(channel) ? (
            <FieldRow label={t('messaging.channels.signInState')} htmlFor="connect-state">
              <Input id="connect-state" autoComplete="off" value={state} onChange={(e) => setState(e.target.value)} data-testid="connect-state" />
            </FieldRow>
          ) : null}
          {bot ? null : (
            <label className="flex items-center gap-2 text-small text-text-secondary">
              <Switch checked={linked} onCheckedChange={setLinked} />
              {t('messaging.channels.includeLinked')}
            </label>
          )}
          {problem ? <Notice tone="danger" title={t('messaging.channels.refused')} description={problem} data-testid="connect-problem" /> : null}
          {taken ? <Notice tone="warning" title={t('messaging.channels.inUse')} description={taken} data-testid="connect-in-use" /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!secret.trim()} onClick={() => void connect()} data-testid="connect-go">
              <Icon icon={Plug} size="sm" />
              {t(taken ? 'messaging.channels.useHere' : 'messaging.channels.connect')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function Templates({ account }: { account: AccountRow }) {
  const { t } = useApp();
  const languageName = useLanguageName();
  const named = useTemplateName();
  const { refused } = useSettingsAccess();
  const [adding, setAdding] = useState(false);
  const [openId, setOpenId] = useState<string | null>(null);
  const list = useToolQuery('whatsapp-templates.list', { channelAccountId: account.id });
  const templates = list.data?.templates ?? [];
  const opened: Template | null = templates.find((tpl) => tpl.id === openId) ?? null;
  if (list.error) return <p className="text-small text-danger">{list.error.message}</p>;
  if (!list.data) return <Skeleton className="w-1/2" />;
  const add = refused ? null : (
    <>
      <Button size="sm" variant="ghost" className="self-start" onClick={() => setAdding(true)} data-testid="template-new">
        <Icon icon={Plus} size="sm" />
        {t('messaging.templates.new')}
      </Button>
      <TemplateDialog account={account} open={adding} onClose={() => setAdding(false)} />
    </>
  );
  if (templates.length === 0) return add;
  return (
    <div className="flex flex-col gap-1">
      <ul className="-mx-2 flex flex-col" aria-label={t('messaging.templates.title')}>
        {templates.map((tpl) => (
          <li key={tpl.id}>
            <button
              type="button"
              aria-haspopup="dialog"
              className="flex w-full flex-col gap-0.5 rounded-md px-2 py-1.5 text-start text-small transition-colors hover:bg-hover focus-visible:bg-hover"
              onClick={() => setOpenId(tpl.id)}
              data-testid="template-row"
            >
              <span className="flex flex-wrap items-center gap-x-2 gap-y-1">
                <span className="text-small-medium text-text">{named(tpl.name)}</span>
                <Badge tone={templateTone(tpl.status)}>{t(`messaging.templates.status.${tpl.status}` as MessageKey)}</Badge>
              </span>
              <span className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-caption text-text-muted">
                <span>{languageName(tpl.language)}</span>
                <span>{t(`messaging.templates.kind.${tpl.category}` as MessageKey)}</span>
              </span>
              {tpl.rejectionReason && (tpl.status === 'rejected' || tpl.status === 'paused') ? (
                <span className="text-caption text-text-muted" data-testid="template-reason">
                  {t('messaging.templates.reason', { reason: tpl.rejectionReason })}
                </span>
              ) : null}
            </button>
          </li>
        ))}
      </ul>
      {add}
      <TemplateSheet template={opened} readOnly={refused !== null} onClose={() => setOpenId(null)} />
    </div>
  );
}

const TEMPLATE_CATEGORIES = ['utility', 'marketing', 'authentication'] as const;

const variablesOf = (body: string): string[] => [...new Set([...body.matchAll(/\{\{\s*([A-Za-z0-9_]+)\s*\}\}/g)].map((m) => m[1] ?? ''))].filter(Boolean);

function TemplateDialog({ account, open, onClose }: { account: AccountRow; open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState('');
  const [category, setCategory] = useState<(typeof TEMPLATE_CATEGORIES)[number]>('utility');
  const [language, setLanguage] = useState('en');
  const [body, setBody] = useState('');
  const languageName = useLanguageName();
  const { locale } = useApp().prefs;
  const languages = useMemo(() => {
    const order = new Intl.Collator([locale]);
    return WHATSAPP_TEMPLATE_LANGUAGES.map((code) => ({ id: code, label: languageName(code), keywords: [code] })).sort((a, b) => order.compare(a.label, b.label));
  }, [languageName, locale]);
  const [samples, setSamples] = useState<Record<string, string>>({});
  const [problem, setProblem] = useState<string | null>(null);
  const names = variablesOf(body);
  const ready = name.trim() !== '' && body.trim() !== '' && names.every((n) => (samples[n] ?? '').trim() !== '');
  const submit = async () => {
    setProblem(null);
    const done = await change({
      tool: 'whatsapp-templates.create',
      input: { channelAccountId: account.id, name: name.trim(), category, language, body, variables: names.map((n) => ({ name: n, sample: (samples[n] ?? '').trim() })) },
      done: (made) => t('messaging.templates.sent', { name: made.name }),
      refresh: ['whatsapp-templates.list'],
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    });
    if (done.ok) {
      setName('');
      setBody('');
      setSamples({});
      setLanguage('en');
      onClose();
    }
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={t('messaging.templates.newTitle')} closeLabel={t('shell.close')} data-testid="template-dialog">
        <div className="flex flex-col gap-3">
          <FieldRow label={t('messaging.templates.name')} htmlFor="template-name">
            <Input id="template-name" value={name} placeholder={t('messaging.templates.namePlaceholder')} onChange={(e) => setName(e.target.value.toLowerCase().replace(/[^a-z0-9_]+/g, '_'))} />
          </FieldRow>
          <FieldRow label={t('messaging.templates.category')} htmlFor="template-category">
            <Select value={category} onValueChange={(v) => setCategory(v as (typeof TEMPLATE_CATEGORIES)[number])}>
              <SelectTrigger id="template-category">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {TEMPLATE_CATEGORIES.map((c) => (
                  <SelectItem key={c} value={c}>
                    {t(`messaging.templates.category.${c}` as MessageKey)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          <FieldRow label={t('messaging.templates.language')} htmlFor="template-language">
            <Combobox
              id="template-language"
              testId="template-language"
              options={languages}
              value={language}
              onValueChange={(code) => setLanguage(code ?? 'en')}
              text={{ label: t('messaging.templates.language'), placeholder: t('messaging.templates.languagePick'), search: t('messaging.templates.languageSearch'), empty: t('messaging.templates.languageNone') }}
            />
          </FieldRow>
          <FieldRow label={t('messaging.templates.body')} htmlFor="template-body">
            <Textarea id="template-body" rows={4} value={body} placeholder={t('messaging.templates.bodyHint', { variable: '{{1}}' })} onChange={(e) => setBody(e.target.value)} />
          </FieldRow>
          {names.map((n) => (
            <FieldRow key={n} label={t('messaging.templates.sample', { name: `{{${n}}}` })} htmlFor={`template-sample-${n}`}>
              <Input id={`template-sample-${n}`} value={samples[n] ?? ''} onChange={(e) => setSamples({ ...samples, [n]: e.target.value })} />
            </FieldRow>
          ))}
          {problem ? <Notice tone="danger" title={t('messaging.templates.refused')} description={problem} data-testid="template-problem" /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!ready} onClick={() => void submit()} data-testid="template-submit">
              {t('messaging.templates.submit')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function ChannelsSection() {
  const { t, format } = useApp();
  const { refused } = useSettingsAccess();
  const { change } = useSettingsChange();
  const channels = useToolQuery('channels.list', {});
  const accounts = useToolQuery('channel-accounts.list', { includeDisconnected: true });
  const [connecting, setConnecting] = useState<{ channel: string; name: string } | null>(null);
  const [unavailable, setUnavailable] = useState<string | null>(null);
  const meta = useMetaSignIn(setUnavailable);
  const [pin, setPin] = useState('');
  const search: { reconnect?: string } = useSearch({ strict: false });
  const asked = search.reconnect ?? null;
  const readOnly = refused !== null;
  const all = accounts.data?.channelAccounts ?? [];
  const reconnect = (account: AccountRow) => (META_SIGN_IN.has(account.channel) ? meta.start(account.channel) : setConnecting({ channel: account.channel, name: account.name }));
  useEffect(() => {
    if (asked && accounts.data) document.querySelector(`[data-account-id="${CSS.escape(asked)}"]`)?.scrollIntoView({ block: 'center' });
  }, [asked, accounts.data]);
  const infoOf = (channel: string) => channels.data?.channels.find((c) => c.channel === channel);
  const offered = CONNECTABLE.filter((channel) => infoOf(channel)?.available || all.some((a) => a.channel === channel));
  const shown = [...offered, ...(channels.data?.channels.filter((c) => c.tier === 'app').map((c) => c.channel) ?? [])];

  return (
    <SettingsSection data-testid="settings-channels">
      <SectionHeader title={t('settings.section.channels')} />
      <ReadOnlyNotice />
      {channels.error ? <ReadError error={channels.error} onRetry={() => void channels.refresh()} /> : null}
      {accounts.error ? <ReadError error={accounts.error} onRetry={() => void accounts.refresh()} /> : null}
      {!channels.data || !accounts.data ? (
        <Skeleton className="h-24 w-full" />
      ) : (
        shown.map((channel) => {
          const info = infoOf(channel);
          const mine = all.filter((a) => a.channel === channel);
          const app = info?.tier === 'app';
          return (
            <SettingsCard
              key={channel}
              title={t(channelText(channel))}
              data-testid={`channel-${channel}`}
              aside={
                app ? null : (
                  <Button
                    size="sm"
                    variant={mine.length === 0 ? 'primary' : 'secondary'}
                    disabled={readOnly || meta.waiting?.target === channel}
                    onClick={() => (META_SIGN_IN.has(channel) ? meta.start(channel) : setConnecting({ channel, name: '' }))}
                    data-testid={`connect-${channel}`}
                  >
                    <Icon icon={META_SIGN_IN.has(channel) ? ExternalLink : Link2} size="sm" />
                    {mine.length === 0 ? t('messaging.channels.connectChannel', { channel: t(channelText(channel)) }) : t('messaging.channels.add')}
                  </Button>
                )
              }
            >
              {meta.waiting?.target === channel || unavailable === channel ? (
              <div className="flex flex-col gap-3 px-6 py-4">
                {unavailable === channel ? (
                  <Notice
                    tone="info"
                    title={t('messaging.channels.notAvailable', { channel: t(channelText(channel)) })}
                    action={
                      <Button size="sm" variant="ghost" onClick={() => setUnavailable(null)}>
                        {t('shell.close')}
                      </Button>
                    }
                    data-testid="connect-unavailable"
                  />
                ) : null}
                {meta.waiting?.target === channel ? (
                  <Notice
                    tone={meta.waiting.problem ? 'danger' : 'info'}
                    busy={meta.phase === 'connecting'}
                    title={meta.waiting.problem ? t('messaging.channels.refused') : meta.phase === 'connecting' ? t(CONNECTING) : t('messaging.channels.signingIn', { channel: t(channelText(channel)) })}
                    description={meta.waiting.problem ?? (meta.phase === 'connecting' ? undefined : signingInHint(t, meta.phase))}
                    action={
                      <Button size="sm" variant="ghost" onClick={meta.cancel} data-testid="connect-cancel">
                        {meta.waiting.problem ? t('shell.close') : t('records.cancel')}
                      </Button>
                    }
                    data-testid="connect-waiting"
                  />
                ) : null}
                {meta.waiting?.target === channel && meta.waiting.asksPin ? (
                  <form
                    className="flex flex-wrap items-end gap-2"
                    onSubmit={(e) => {
                      e.preventDefault();
                      meta.start(channel, pin);
                    }}
                  >
                    <FieldRow label={t('messaging.whatsapp.pin')} htmlFor="whatsapp-pin">
                      <Input id="whatsapp-pin" inputMode="numeric" autoComplete="off" maxLength={6} value={pin} onChange={(e) => setPin(e.target.value.replace(/\D/g, ''))} data-testid="whatsapp-pin-input" />
                    </FieldRow>
                    <Button type="submit" variant="primary" disabled={pin.length !== 6} data-testid="whatsapp-pin-connect">
                      <Icon icon={ExternalLink} size="sm" />
                      {t('messaging.channels.connect')}
                    </Button>
                  </form>
                ) : null}
              </div>
              ) : null}
                {mine.length === 0 ? null : (
                  <Table aria-label={t('messaging.channels.accounts', { channel: t(channelText(channel)) })}>
                    <TableHeader>
                      <tr>
                        <TableHead className="ps-6">{t('messaging.channels.account')}</TableHead>
                        <TableHead>{t('messaging.channels.address')}</TableHead>
                        <TableHead>{t('messaging.channels.health')}</TableHead>
                        <TableHead>{t('messaging.channels.since')}</TableHead>
                        <TableHead className="w-32 pe-6">
                          <span className="sr-only">{t('settings.actions')}</span>
                        </TableHead>
                      </tr>
                    </TableHeader>
                    <TableBody>
                      {mine.map((account) => (
                        <tr key={account.id} className={account.id === asked ? 'bg-warning-soft align-top' : 'align-top'} data-testid="channel-account" data-account-id={account.id}>
                          <TableCell className="ps-6 whitespace-normal">
                            <span className="text-body-medium text-text">{account.name}</span>
                            {sound(account) ? null : (
                              <div className="mt-2 flex flex-col items-start gap-1 md:hidden">
                                <ConnectionBadge connection={channelConnection(account.status)} />
                                {channelConnection(account.status) === 'connected' ? <span className="text-caption text-warning">{account.statusReason}</span> : null}
                                <Button size="sm" variant="primary" disabled={readOnly || meta.waiting?.target === channel} onClick={() => reconnect(account)} data-testid="reconnect-narrow">
                                  <Icon icon={RefreshCw} size="sm" />
                                  {t('connections.reconnect')}
                                </Button>
                              </div>
                            )}
                            {channel === 'whatsapp' ? (
                              <div className="md:hidden">
                                <WhatsAppStanding account={account} />
                              </div>
                            ) : null}
                            {channel === 'whatsapp' && account.status !== 'disconnected' ? (
                              <div className="mt-2">
                                <Templates account={account} />
                              </div>
                            ) : null}
                            {account.standing?.pinSet && !readOnly ? <TwoStepPin account={account} /> : null}
                          </TableCell>
                          <TableCell>
                            <Mono className="text-mono-meta">{displayPhone(account.address ?? '')}</Mono>
                          </TableCell>
                          <TableCell className="whitespace-normal">
                            <ConnectionBadge connection={channelConnection(account.status)} />
                            {account.statusReason ? <span className={`block text-caption ${channelConnection(account.status) === 'connected' ? 'text-warning' : 'text-text-muted'}`}>{account.statusReason}</span> : null}
                            {channel === 'whatsapp' ? (
                              <div className="max-md:hidden">
                                <WhatsAppStanding account={account} />
                              </div>
                            ) : account.quality && account.quality.rating !== 'high' ? (
                              <span className="block text-caption text-text-muted">{t('messaging.channels.quality', { rating: account.quality.rating })}</span>
                            ) : null}
                          </TableCell>
                          <TableCell>
                            <Mono className="text-mono-meta text-text-secondary">{format.date(new Date(account.connectedAt))}</Mono>
                          </TableCell>
                          <TableCell className="pe-6">
                            <div className="flex flex-wrap justify-end gap-1">
                              {sound(account) ? null : (
                                <Button
                                  size="sm"
                                  variant={channelConnection(account.status) === 'needs-reconnecting' ? 'primary' : 'secondary'}
                                  disabled={readOnly || meta.waiting?.target === channel}
                                  onClick={() => reconnect(account)}
                                  data-testid="reconnect"
                                >
                                  <Icon icon={RefreshCw} size="sm" />
                                  {t('connections.reconnect')}
                                </Button>
                              )}
                              {channelConnection(account.status) === 'disconnected' ? null : (
                                <Button
                                  size="sm"
                                  variant={channelConnection(account.status) === 'connected' ? 'danger' : 'ghost'}
                                  disabled={readOnly}
                                  onClick={() =>
                                    void change({ tool: 'channel-accounts.disconnect', input: { id: account.id }, done: () => t('messaging.channels.disconnected', { name: account.name }), refresh: READS })
                                  }
                                  data-testid={channelConnection(account.status) === 'connected' ? 'disconnect' : 'remove'}
                                >
                                  <Icon icon={channelConnection(account.status) === 'connected' ? Unplug : Trash2} size="sm" />
                                  {channelConnection(account.status) === 'connected' ? t('messaging.channels.disconnect') : t('connections.remove')}
                                </Button>
                              )}
                            </div>
                          </TableCell>
                        </tr>
                      ))}
                    </TableBody>
                  </Table>
                )}
                {channel === 'whatsapp' ? (
                  <p className="border-t border-border px-6 py-3 text-small text-text-muted" data-testid="whatsapp-billing">
                    {t('messaging.whatsapp.billedByMeta')}{' '}
                    <a href={META_WHATSAPP_PRICING} target="_blank" rel="noreferrer" className="text-text-accent underline">
                      {t('messaging.whatsapp.pricingLink')}
                    </a>
                  </p>
                ) : null}
            </SettingsCard>
          );
        })
      )}
      <ConnectDialog key={connecting ? `${connecting.channel}:${connecting.name}` : ''} channel={connecting?.channel ?? null} named={connecting?.name ?? ''} onClose={() => setConnecting(null)} />
    </SettingsSection>
  );
}
