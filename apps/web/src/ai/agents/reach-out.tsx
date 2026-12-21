// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { X } from 'lucide-react';
import { useState } from 'react';
import { ApiProvider, useApi, useScopedApi, useSession, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ContactName, errorOf } from '../../money/common.tsx';
import { contactKind } from '../../records/kinds.ts';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { CheckList, Field, Refusal } from '../common.tsx';
import type { LiveAgent } from '../types.ts';
import { SectionCard } from './section.tsx';

const CHANNELS = ['sms', 'email', 'whatsapp', 'call'] as const;
const PURPOSES = ['marketing', 'informational:appointments'] as const;

interface Started {
  started: { contactId: string; conversationId: string | null; callId: string | null }[];
  skipped: { contactId: string; reason: string }[];
  warnings?: { contactId: string; warning: string }[];
}

export function ReachOutSection({ agent }: { agent: LiveAgent }) {
  const { t } = useApp();
  const api = useApi();
  const accounts = useToolQuery('channel-accounts.list', {});
  const [contactIds, setContactIds] = useState<string[]>([]);
  const [channel, setChannel] = useState<(typeof CHANNELS)[number]>('sms');
  const [accountId, setAccountId] = useState('first');
  const [purpose, setPurpose] = useState<(typeof PURPOSES)[number]>('marketing');
  const [result, setResult] = useState<Started | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const fitting = (accounts.data?.channelAccounts ?? []).filter((a) => agent.channelAccountIds.includes(a.id) && a.channel === channel);
  const start = async () => {
    setBusy(true);
    setError(null);
    setResult(null);
    try {
      const { data } = await api.change('live-ai-agents.outbound.start', { id: agent.id, contactIds, channel, purpose, ...(accountId === 'first' ? {} : { channelAccountId: accountId }) });
      setResult(data);
      setContactIds([]);
    } catch (caught) {
      setError(errorOf(caught));
    }
    setBusy(false);
  };
  return (
    <SectionCard id="reach-out" title={t('ai.agent.section.reach-out')} description={t('ai.agent.reachOut.description')}>
      {agent.status !== 'live' ? <Notice tone="info" title={t('ai.agent.reachOut.notLive')} /> : null}
      <Refusal error={error} />
      {result ? (
        <Notice
          tone={result.skipped.length ? 'warning' : 'success'}
          title={t(result.skipped.length ? 'ai.agent.reachOut.skippedTitle' : 'ai.agent.reachOut.started', { count: result.started.length })}
          description={
            result.skipped.length ? (
              <ul className="flex flex-col gap-0.5">
                {result.skipped.map((s) => (
                  <li key={s.contactId}>
                    <ContactName id={s.contactId} />: {s.reason}
                  </li>
                ))}
              </ul>
            ) : null
          }
        />
      ) : null}
      <Field label={t('ai.agent.reachOut.contacts')} htmlFor="reach-contact">
        <RecordPicker id="reach-contact" kind={contactKind} label={t('ai.agent.reachOut.add')} value={null} onChange={(id) => id && !contactIds.includes(id) && setContactIds([...contactIds, id])} />
        <ul className="flex flex-col gap-1">
          {contactIds.map((id) => (
            <li key={id} className="flex items-center gap-2 text-body text-text" data-testid="reach-contact-row">
              <span className="min-w-0 flex-1 truncate">
                <ContactName id={id} />
              </span>
              <Button size="icon-sm" variant="ghost" aria-label={t('ai.remove')} onClick={() => setContactIds(contactIds.filter((c) => c !== id))}>
                <Icon icon={X} size="sm" />
              </Button>
            </li>
          ))}
        </ul>
      </Field>
      <div className="grid gap-3 sm:grid-cols-3">
        <Field label={t('ai.agent.reachOut.channel')} htmlFor="reach-channel">
          <Select
            value={channel}
            onValueChange={(next) => {
              setChannel(next as typeof channel);
              setAccountId('first');
            }}
          >
            <SelectTrigger id="reach-channel">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {CHANNELS.map((c) => (
                <SelectItem key={c} value={c}>
                  {t(`conversations.channel.${c}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        <Field label={t('ai.agent.reachOut.from')} htmlFor="reach-account">
          <Select value={accountId} onValueChange={setAccountId}>
            <SelectTrigger id="reach-account">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="first">{t('ai.agent.reachOut.firstAccount')}</SelectItem>
              {fitting.map((a) => (
                <SelectItem key={a.id} value={a.id}>
                  {a.displayName ?? a.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        <Field label={t('ai.agent.reachOut.purpose')} htmlFor="reach-purpose">
          <Select value={purpose} onValueChange={(next) => setPurpose(next as typeof purpose)}>
            <SelectTrigger id="reach-purpose">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {PURPOSES.map((p) => (
                <SelectItem key={p} value={p}>
                  {t(`ai.agent.reachOut.purpose.${p}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      </div>
      <div className="flex justify-end">
        <Button variant="primary" disabled={busy || contactIds.length === 0 || agent.status !== 'live'} onClick={() => void start()} data-testid="reach-out-start">
          {t(channel === 'call' ? 'ai.agent.reachOut.call' : 'ai.agent.reachOut.write')}
        </Button>
      </div>
    </SectionCard>
  );
}

export function CopyDialog({ agent, open, onClose, onCopied }: { agent: LiveAgent; open: boolean; onClose: () => void; onCopied: (copy: LiveAgent, subAccountId: string) => void }) {
  const { t } = useApp();
  const api = useApi();
  const { session } = useSession();
  const [to, setTo] = useState(api.subAccountId);
  const [name, setName] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const places = session?.subAccounts ?? [];
  const account = useScopedApi(api.session, null);
  const copy = async () => {
    setBusy(true);
    setError(null);
    try {
      const named = name.trim() ? { name: name.trim() } : {};
      const { data } = to === api.subAccountId ? await api.change('live-ai-agents.copy', { id: agent.id, ...named }) : await account.change('live-ai-agents.copy', { id: agent.id, toSubAccountId: to, ...named });
      api.cache.invalidate('live-ai-agents.list');
      onCopied(data, to);
      onClose();
    } catch (caught) {
      setError(errorOf(caught));
    }
    setBusy(false);
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('ai.agent.copy.title', { name: agent.name })} closeLabel={t('shell.close')} data-testid="copy-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void copy();
          }}
        >
          <Refusal error={error} />
          <Field label={t('ai.agent.copy.to')} htmlFor="copy-to">
            <Select value={to} onValueChange={setTo}>
              <SelectTrigger id="copy-to">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {places.map((p) => (
                  <SelectItem key={p.id} value={p.id}>
                    {p.id === api.subAccountId ? t('ai.agent.copy.here', { name: p.name }) : p.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
          <Field label={t('ai.agent.copy.name')} htmlFor="copy-name" hint={t('ai.agent.copy.nameHint', { name: agent.name })}>
            <Input id="copy-name" value={name} onChange={(e) => setName(e.target.value)} />
          </Field>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={busy} data-testid="copy-submit">
              {t('ai.list.copy')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function ShareDialog({ agent, open, onClose }: { agent: LiveAgent; open: boolean; onClose: () => void }) {
  const { session } = useSession();
  const api = useApi();
  if (!session) return null;
  return (
    <ApiProvider session={session} subAccountId={null}>
      <ShareForm agent={agent} from={api.subAccountId} open={open} onClose={onClose} />
    </ApiProvider>
  );
}

function ShareForm({ agent, from, open, onClose }: { agent: LiveAgent; from: string; open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const { session } = useSession();
  const [picked, setPicked] = useState<string[]>([]);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [done, setDone] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const share = async () => {
    setBusy(true);
    setError(null);
    try {
      const { data } = await api.change('live-ai-agents.share', { id: agent.id, fromSubAccountId: from, subAccountIds: picked });
      setDone(data.copies.length);
      setPicked([]);
    } catch (caught) {
      setError(errorOf(caught));
    }
    setBusy(false);
  };
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) {
          setDone(null);
          setError(null);
          onClose();
        }
      }}
    >
      <DialogContent title={t('ai.agent.share.title', { name: agent.name })} description={t('ai.agent.share.description')} closeLabel={t('shell.close')} data-testid="share-dialog">
        <div className="flex flex-col gap-3">
          <Refusal error={error} />
          {done !== null ? <Notice tone="success" title={t('ai.agent.share.done', { count: done })} /> : null}
          <CheckList idPrefix="share-to" value={picked} onChange={setPicked} options={(session?.subAccounts ?? []).filter((p) => p.id !== from).map((p) => ({ id: p.id, label: p.name }))} empty={t('ai.agent.share.none')} />
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={busy || picked.length === 0} onClick={() => void share()} data-testid="share-submit">
              {t('ai.agent.share.submit')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
