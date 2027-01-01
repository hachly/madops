// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Badge,
  Button,
  Dialog,
  DialogContent,
  EmptyState,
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
} from '@mados/ui';
import { AtSign, Globe, Plus, RefreshCw, Trash2, Unplug } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useSession, useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { ConnectionBadge, socialConnection } from '../../shared/reconnect.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from '../../settings/access.tsx';
import { CopyValue, SettingsCard, SettingsCardBody, SettingsColumns, SettingsField, SettingsSection } from '../../settings/section.tsx';
import { DnsRecords } from '../../settings/dns-records.tsx';
import { IfMay } from '../../shared/may.tsx';
import { useGoogleDisclosure } from '../../shared/google-disclosure.tsx';
import { BusyIcon, CONNECTING, useSignInWait } from '../../shared/sign-in-wait.tsx';
import { GmailDialog } from './gmail-dialog.tsx';
import { MAILBOX_READS, useMailboxSignIn, type Mailbox, type SignInProvider } from './mailbox-sign-in.ts';
import { chosenHere, TrackingLoading, TrackingToggle, useTracking } from './tracking.tsx';

interface Sender {
  id: string;
  address: string;
  displayName: string;
  replyTo: string | null;
  domainId: string | null;
  ready: boolean;
  isSubAccountDefault: boolean;
  isMyDefault: boolean;
  forwardingAddress: string | null;
}

interface Domain {
  id: string;
  domain: string;
  replyDomain: string;
  status: 'pending' | 'verified' | 'failing';
  canSend: boolean;
  createdAt: string;
  statusReason: string | null;
  zone: string;
  records: { kind: string; host: string; enterHost: string; type: string; value: string; status: string; problem: string | null; publish?: string | undefined }[];
  senders: Sender[];
  checkedAt: string | null;
}

const READS = ['email-domains.list', 'email-domains.get'] as const;
const SYNC_TONE = { syncing: 'neutral', 'up-to-date': 'success', behind: 'warning', 'needs-reconnect': 'danger', stopped: 'neutral', 'send-only': 'neutral' } as const;

const TEAM_ADDRESS = /^(accounts?|admin|billing|bookings?|contact|customerservice|enquiries|frontdesk|hello|help|info|inquiries|intake|mail|office|orders|reception|sales|service|support|team)@/i;

function WhoSees({ value, onChange, id }: { value: Mailbox['visibility']; onChange: (value: Mailbox['visibility']) => void; id?: string }) {
  const { t } = useApp();
  return (
    <Select value={value} onValueChange={(next) => onChange(next as Mailbox['visibility'])}>
      <SelectTrigger id={id} aria-label={t('messaging.email.whoSees')} className="w-32" data-testid="mailbox-who-sees">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value="private">{t('messaging.email.whoSees.private')}</SelectItem>
        <SelectItem value="shared">{t('messaging.email.whoSees.shared')}</SelectItem>
      </SelectContent>
    </Select>
  );
}

function useWhoSees() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  return (mailbox: Mailbox, visibility: Mailbox['visibility']) =>
    change({
      tool: 'mailboxes.update',
      input: { id: mailbox.id, visibility },
      done: () => t(visibility === 'shared' ? 'messaging.email.whoSees.nowShared' : 'messaging.email.whoSees.nowPrivate', { address: mailbox.address }),
      refresh: MAILBOX_READS,
      manage: false,
    });
}

function ConnectedDialog({ mailbox, onClose }: { mailbox: Mailbox; onClose: () => void }) {
  const { t } = useApp();
  const show = useWhoSees();
  const [visibility, setVisibility] = useState<Mailbox['visibility']>(TEAM_ADDRESS.test(mailbox.address) ? 'shared' : 'private');
  const save = async () => {
    if (visibility === mailbox.visibility || (await show(mailbox, visibility)).ok) onClose();
  };
  return (
    <Dialog open onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t('messaging.email.mailboxConnected', { address: mailbox.address })} closeLabel={t('shell.close')} data-testid="mailbox-connected">
        <div className="flex flex-col gap-4">
          <FieldRow label={t('messaging.email.whoSees')} htmlFor="mailbox-who-sees">
            <WhoSees id="mailbox-who-sees" value={visibility} onChange={setVisibility} />
          </FieldRow>
          <div className="flex justify-end">
            <Button variant="primary" onClick={() => void save()} data-testid="mailbox-who-sees-save">
              {t('records.save')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function ImapDialog({ open, onOpenChange, onConnected }: { open: boolean; onOpenChange: (open: boolean) => void; onConnected: (mailbox: Mailbox) => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [form, setForm] = useState({ host: '', port: '993', username: '', password: '', smtpHost: '', smtpPort: '465' });
  const [problem, setProblem] = useState<string | null>(null);
  const wait = useSignInWait();
  const close = () => {
    wait.stop();
    onOpenChange(false);
  };
  const set = (field: keyof typeof form) => (e: { target: { value: string } }) => setForm((now) => ({ ...now, [field]: e.target.value }));
  const port = (value: string) => Number.parseInt(value, 10);
  const ready = form.host.trim() !== '' && form.username.trim() !== '' && form.password !== '' && Number.isInteger(port(form.port));
  const connect = async () => {
    setProblem(null);
    const live = wait.connect();
    const credentials = {
      host: form.host.trim(),
      port: port(form.port),
      username: form.username.trim(),
      password: form.password,
      ...(form.smtpHost.trim() ? { smtpHost: form.smtpHost.trim() } : {}),
      ...(Number.isInteger(port(form.smtpPort)) ? { smtpPort: port(form.smtpPort) } : {}),
    };
    const done = await change({
      tool: 'mailboxes.connect',
      input: { provider: 'imap', credentials },
      done: (m) => t('messaging.email.mailboxConnected', { address: m.address }),
      refresh: MAILBOX_READS,
      manage: false,
      onError: (error) => {
        if (live()) setProblem(error.message);
        return live();
      },
    });
    if (done.ok) onConnected(done.value);
    if (!live()) return;
    wait.rest();
    if (done.ok) {
      setForm({ host: '', port: '993', username: '', password: '', smtpHost: '', smtpPort: '465' });
      onOpenChange(false);
    }
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? onOpenChange(true) : close())}>
      <DialogContent title={t('messaging.email.connectImap')} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3">
          <FieldRow label={t('messaging.email.imapHost')} htmlFor="imap-host">
            <Input id="imap-host" placeholder={t('messaging.email.imapHostPlaceholder')} value={form.host} onChange={set('host')} data-testid="imap-host" />
          </FieldRow>
          <FieldRow label={t('messaging.email.imapPort')} htmlFor="imap-port">
            <Input id="imap-port" inputMode="numeric" value={form.port} onChange={set('port')} data-testid="imap-port" />
          </FieldRow>
          <FieldRow label={t('messaging.email.imapUsername')} htmlFor="imap-username">
            <Input id="imap-username" autoComplete="username" value={form.username} onChange={set('username')} data-testid="imap-username" />
          </FieldRow>
          <FieldRow label={t('messaging.email.imapPassword')} htmlFor="imap-password">
            <Input id="imap-password" type="password" autoComplete="new-password" value={form.password} onChange={set('password')} data-testid="imap-password" />
          </FieldRow>
          <FieldRow label={t('messaging.email.smtpHost')} htmlFor="smtp-host">
            <Input id="smtp-host" placeholder={t('messaging.email.smtpHostPlaceholder')} value={form.smtpHost} onChange={set('smtpHost')} data-testid="smtp-host" />
          </FieldRow>
          <FieldRow label={t('messaging.email.smtpPort')} htmlFor="smtp-port">
            <Input id="smtp-port" inputMode="numeric" value={form.smtpPort} onChange={set('smtpPort')} data-testid="smtp-port" />
          </FieldRow>
          {problem ? <Notice tone="danger" title={t('messaging.email.refused')} description={problem} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={close}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!ready || wait.busy} aria-busy={wait.busy || undefined} onClick={() => void connect()} data-testid="imap-connect">
              <BusyIcon busy={wait.busy} />
              {t('messaging.email.connect')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function SyncStatus({ id }: { id: string }) {
  const { t, format } = useApp();
  const status = useToolQuery('mailboxes.sync-status', { id });
  if (!status.data) return null;
  const { state, lastSyncAt, backlog, leftOut } = status.data;
  return (
    <span className="flex items-center gap-2" data-testid={`mailbox-sync-${id}`}>
      <Badge tone={SYNC_TONE[state]}>{t(`messaging.email.sync.${state}` as MessageKey)}</Badge>
      {backlog > 0 ? <span className="text-small text-text-muted">{t('messaging.email.syncBacklog', { count: backlog })}</span> : null}
      {lastSyncAt && state !== 'up-to-date' ? <span className="text-small text-text-muted">{t('messaging.email.lastSynced', { when: format.dateTime(new Date(lastSyncAt)) })}</span> : null}
      {leftOut.length > 0 ? <LeftOut id={id} senders={leftOut} /> : null}
    </span>
  );
}

function LeftOut({ id, senders }: { id: string; senders: ToolOutput<'mailboxes.sync-status'>['leftOut'] }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const [open, setOpen] = useState(false);
  const [adding, setAdding] = useState<string | null>(null);
  const add = async (address: string) => {
    setAdding(address);
    await change({ tool: 'mailboxes.add-sender', input: { id, address }, done: () => t('messaging.email.leftOut.added', { address }), refresh: ['mailboxes.sync-status', 'contacts.list'], manage: false });
    setAdding(null);
  };
  return (
    <>
      <Button size="sm" variant="ghost" onClick={() => setOpen(true)} data-testid="mailbox-left-out">
        {t('messaging.email.leftOut', { count: senders.length })}
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent title={t('messaging.email.leftOut.title')} description={t('messaging.email.leftOut.description')} closeLabel={t('shell.close')} data-testid="left-out-dialog">
          <ul className="flex flex-col divide-y divide-border rounded-md border border-border">
            {senders.map((s) => (
              <li key={s.address} className="flex flex-wrap items-center gap-2 px-3 py-2" data-testid="left-out-sender">
                <div className="flex min-w-0 flex-1 flex-col">
                  <Mono className="truncate">{s.address}</Mono>
                  <span className="text-small text-text-muted">{t('messaging.email.leftOut.emails', { count: s.emails, when: format.dateTime(new Date(s.lastAt)) })}</span>
                  {s.refused ? <span className="text-small text-text-muted">{s.refused}</span> : null}
                </div>
                <Button size="sm" variant="secondary" disabled={adding !== null} onClick={() => void add(s.address)} data-testid="left-out-add">
                  {t('messaging.email.leftOut.add')}
                </Button>
              </li>
            ))}
          </ul>
        </DialogContent>
      </Dialog>
    </>
  );
}

const DOMAIN_TONE = { pending: 'warning', verified: 'success', failing: 'danger' } as const;

function AddDomainDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [domain, setDomain] = useState('');
  const [problem, setProblem] = useState<string | null>(null);
  const add = async () => {
    setProblem(null);
    const done = await change({
      tool: 'email-domains.create',
      input: { domain: domain.trim() },
      done: (d) => t('messaging.email.domainAdded', { domain: d.domain }),
      refresh: READS,
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    });
    if (done.ok) {
      setDomain('');
      onOpenChange(false);
    }
  };
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent title={t('messaging.email.addDomain')} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3">
          <FieldRow label={t('messaging.email.domain')} htmlFor="domain-name">
            <Input id="domain-name" placeholder={t('messaging.email.domainPlaceholder')} value={domain} onChange={(e) => setDomain(e.target.value)} data-testid="domain-name" />
          </FieldRow>
          {problem ? <Notice tone="danger" title={t('messaging.email.refused')} description={problem} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => onOpenChange(false)}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!domain.trim()} onClick={() => void add()} data-testid="domain-add-go">
              {t('messaging.email.addDomain')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function AddSenderDialog({ domain, onClose }: { domain: Domain | null; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [local, setLocal] = useState('');
  const [name, setName] = useState('');
  const [replyTo, setReplyTo] = useState('');
  const [problem, setProblem] = useState<string | null>(null);
  if (!domain) return null;
  const typed = local.trim();
  const address = typed.includes('@') ? typed : `${typed}@${domain.domain}`;
  const add = async () => {
    setProblem(null);
    const done = await change({
      tool: 'email-senders.create',
      input: { address, displayName: name.trim(), ...(replyTo.trim() ? { replyTo: replyTo.trim() } : {}) },
      done: (s) => t('messaging.email.senderAdded', { address: s.address }),
      refresh: READS,
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    });
    if (done.ok) onClose();
  };
  return (
    <Dialog open onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t('messaging.email.addSender')} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3">
          <FieldRow label={t('messaging.email.address')} htmlFor="sender-local">
            <span className="flex items-center gap-1">
              <Input id="sender-local" value={local} onChange={(e) => setLocal(e.target.value)} data-testid="sender-local" />
              {typed.includes('@') ? null : <Mono className="shrink-0 text-text-muted">{`@${domain.domain}`}</Mono>}
            </span>
          </FieldRow>
          <FieldRow label={t('messaging.email.displayName')} htmlFor="sender-name">
            <Input id="sender-name" value={name} onChange={(e) => setName(e.target.value)} data-testid="sender-name" />
          </FieldRow>
          <FieldRow label={t('messaging.email.replyTo')} htmlFor="sender-reply">
            <Input id="sender-reply" type="email" value={replyTo} onChange={(e) => setReplyTo(e.target.value)} />
          </FieldRow>
          {problem ? <Notice tone="danger" title={t('messaging.email.refused')} description={problem} /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!local.trim() || !name.trim()} onClick={() => void add()} data-testid="sender-add-go">
              {t('messaging.email.addSender')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

const NEW_DOMAIN_MS = 14 * 86_400_000;

function DomainCard({ domain, readOnly, onAddSender }: { domain: Domain; readOnly: boolean; onAddSender: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  return (
    <SettingsCard
      title={<span className="font-mono">{domain.domain}</span>}
      description={domain.statusReason || (domain.canSend && Date.now() - Date.parse(domain.createdAt) < NEW_DOMAIN_MS ? t('messaging.email.newDomain') : null)}
      data-testid="email-domain"
      aside={
        <>
          <Badge tone={DOMAIN_TONE[domain.status]}>{t(`messaging.email.status.${domain.status}` as MessageKey)}</Badge>
          <Button size="sm" disabled={readOnly} onClick={() => void change({ tool: 'email-domains.verify', input: { id: domain.id }, done: (d) => t(d.canSend ? 'messaging.email.verified' : 'messaging.email.notYet'), refresh: READS })} data-testid="domain-verify">
            <Icon icon={RefreshCw} size="sm" />
            {t('messaging.email.verify')}
          </Button>
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label={t('messaging.email.removeDomain')}
            disabled={readOnly}
            onClick={() => void change({ tool: 'email-domains.delete', input: { id: domain.id }, done: () => t('messaging.email.domainRemoved', { domain: domain.domain }), refresh: READS })}
          >
            <Icon icon={Trash2} size="sm" />
          </Button>
        </>
      }
    >
      <div className="px-6 py-4">
        <DnsRecords
          zone={domain.zone}
          testId="email-dns"
          records={domain.records.map((r) => ({
            type: r.type,
            name: r.host,
            enterHost: r.enterHost,
            value: r.publish ?? r.value,
            note: r.kind === 'spf' && !r.publish && r.status !== 'verified' ? t('messaging.email.spfMerge') : null,
            status: (
              <>
                <Badge tone={r.status === 'verified' ? 'success' : r.status === 'wrong' ? 'danger' : 'warning'}>{t(`messaging.email.record.${r.status}` as MessageKey)}</Badge>
                {r.problem ? <span className="block text-caption text-text-muted">{r.problem}</span> : null}
              </>
            ),
          }))}
        />
      </div>
      <div className="flex flex-col gap-3 border-t border-border px-6 py-4">
        <div className="flex items-center justify-between gap-2">
          <h4 className="text-body-medium text-text">{t('messaging.email.senders')}</h4>
          <Button size="sm" disabled={readOnly || !domain.canSend} onClick={onAddSender} data-testid="sender-add">
            <Icon icon={Plus} size="sm" />
            {t('messaging.email.addSender')}
          </Button>
        </div>
        {domain.senders.length === 0 ? (
          <p className="text-small text-text-muted">{domain.canSend ? t('messaging.email.noSenders') : t('messaging.email.verifyFirst')}</p>
        ) : (
          <ul className="flex flex-col divide-y divide-border rounded-md border border-border">
            {domain.senders.map((s) => (
              <li key={s.id} className="flex flex-wrap items-center gap-2 px-3 py-2" data-testid="email-sender">
                <Icon icon={AtSign} size="sm" className="text-text-muted" />
                <span className="text-body-medium text-text">{s.displayName}</span>
                <Mono className="text-mono-meta text-text-secondary">{s.address}</Mono>
                {s.isSubAccountDefault ? <Badge tone="accent">{t('messaging.email.subAccountDefault')}</Badge> : null}
                {s.isMyDefault && !s.isSubAccountDefault ? <Badge>{t('messaging.email.myDefault')}</Badge> : null}
                <span className="ms-auto flex gap-1">
                  {s.isMyDefault ? null : (
                    <Button size="sm" variant="ghost" onClick={() => void change({ tool: 'email-senders.update', input: { id: s.id, default: 'mine' }, done: () => t('messaging.email.myDefaultSet', { address: s.address }), refresh: READS, manage: false })}>
                      {t('messaging.email.makeMine')}
                    </Button>
                  )}
                  {s.isSubAccountDefault ? null : (
                    <Button size="sm" variant="ghost" disabled={readOnly} onClick={() => void change({ tool: 'email-senders.update', input: { id: s.id, default: 'sub-account' }, done: () => t('messaging.email.subAccountDefaultSet', { address: s.address }), refresh: READS })}>
                      {t('messaging.email.makeSubAccount')}
                    </Button>
                  )}
                  <Button
                    size="icon-sm"
                    variant="ghost"
                    aria-label={t('messaging.email.removeSender')}
                    disabled={readOnly}
                    onClick={() => void change({ tool: 'email-senders.delete', input: { id: s.id }, done: () => t('messaging.email.senderRemoved', { address: s.address }), refresh: READS })}
                  >
                    <Icon icon={Trash2} size="sm" />
                  </Button>
                </span>
                {s.forwardingAddress ? (
                  <span className="flex basis-full flex-wrap items-center gap-1 ps-6 text-small text-text-muted" data-testid="sender-forwarding">
                    {t('messaging.email.forwardTo')}
                    <CopyValue value={s.forwardingAddress} copyLabel={t('messaging.email.copyForwarding')} copiedLabel={t('dns.copied')} />
                  </span>
                ) : null}
              </li>
            ))}
          </ul>
        )}
      </div>
    </SettingsCard>
  );
}

function FooterCard() {
  const { t } = useApp();
  const read = useTracking();
  return (
    <SettingsCard title={t('messaging.emailFooter.title')} data-testid="email-footer">
      <SettingsCardBody>
        {read.data ? (
          <>
            <TrackingToggle read={read.data} field="emailAddress" label={t('messaging.emailFooter.address')} testId="email-footer-address" />
            <TrackingToggle read={read.data} field="marketingUnsubscribe" label={t('messaging.emailFooter.marketingUnsubscribe')} testId="email-footer-marketing" />
            <TrackingToggle read={read.data} field="bulkUnsubscribe" label={t('messaging.emailFooter.bulkUnsubscribe')} testId="email-footer-bulk" />
          </>
        ) : read.error ? (
          <div className="sm:col-span-2">
            <ReadError error={read.error} onRetry={() => void read.refresh()} />
          </div>
        ) : (
          <TrackingLoading rows={3} />
        )}
      </SettingsCardBody>
    </SettingsCard>
  );
}

function TrackingCard() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { refused } = useSettingsAccess();
  const read = useTracking();
  return (
    <SettingsCard
      title={t('messaging.emailTracking.title')}
      data-testid="email-tracking"
    >
      <SettingsCardBody>
        {read.error ? (
          <div className="sm:col-span-2">
            <ReadError error={read.error} onRetry={() => void read.refresh()} />
          </div>
        ) : null}
        {read.data ? (
          <>
            <h3 className="text-body-medium text-text sm:col-span-2" data-testid="tracking-marketing">
              {t('messaging.emailTracking.marketing')}
            </h3>
            <TrackingToggle read={read.data} field="marketingOpens" label={t('messaging.emailTracking.opens')} testId="tracking-marketing-opens" />
            <TrackingToggle read={read.data} field="marketingClicks" label={t('messaging.emailTracking.clicks')} testId="tracking-marketing-clicks" />
            <h3 className="text-body-medium text-text sm:col-span-2" data-testid="tracking-one-to-one">
              {t('messaging.emailTracking.oneToOne')}
            </h3>
            <TrackingToggle read={read.data} field="opens" label={t('messaging.emailTracking.opens')} testId="tracking-opens" />
            <TrackingToggle read={read.data} field="clicks" label={t('messaging.emailTracking.clicks')} testId="tracking-clicks" />
            {chosenHere(read.data) && !read.data.locked ? (
              <div className="sm:col-span-2">
                <Button
                  type="button"
                  variant="secondary"
                  disabled={refused !== null || !read.data.editable}
                  onClick={() =>
                    void change({
                      tool: 'tracking.set',
                      input: { opens: null, clicks: null, marketingOpens: null, marketingClicks: null },
                      done: () => t('messaging.emailTracking.backDone'),
                      refresh: ['settings.get'],
                    })
                  }
                  data-testid="tracking-back-to-default"
                >
                  {t('messaging.emailTracking.backToDefault')}
                </Button>
              </div>
            ) : null}
          </>
        ) : read.error ? null : (
          <TrackingLoading rows={4} />
        )}
      </SettingsCardBody>
    </SettingsCard>
  );
}

function ReplyCard({ readOnly }: { readOnly: boolean }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const read = useToolQuery('email-reply-settings.get', {});
  const [copyTo, setCopyTo] = useState('');
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => setCopyTo(read.data?.forwardCopyTo ?? ''), [read.data?.forwardCopyTo]);
  const settings = read.data;
  const save = () =>
    void change({
      tool: 'email-reply-settings.update',
      input: { forwardCopyTo: copyTo.trim() || null },
      done: (r) => (r.forwardCopyTo ? t('messaging.email.copySet', { address: r.forwardCopyTo }) : t('messaging.email.copyCleared')),
      refresh: ['email-reply-settings.get'],
      onError: (error) => {
        setProblem(error.message);
        return true;
      },
    }).then((r) => (r.ok ? setProblem(null) : undefined));
  return (
    <SettingsCard
      title={t('messaging.email.replies')}
      data-testid="reply-settings"
      footer={
        settings ? (
          <Button variant="primary" disabled={readOnly || copyTo.trim() === (settings.forwardCopyTo ?? '')} onClick={save} data-testid="reply-copy-save">
            {t('records.save')}
          </Button>
        ) : null
      }
    >
      <SettingsCardBody>
        {read.error ? (
          <div className="sm:col-span-2">
            <ReadError error={read.error} onRetry={() => void read.refresh()} />
          </div>
        ) : null}
        {!settings ? (
          read.error ? null : <Skeleton className="h-control w-1/2" />
        ) : (
          <>
            <SettingsField label={t('messaging.email.replyDomains')}>
              <ul className="flex flex-col gap-1 text-small">
                {settings.replyDomains.map((d) => (
                  <li key={d.domainId}>
                    <Mono className="text-mono-meta">{d.replyDomain}</Mono>
                  </li>
                ))}
                <li>
                  <Mono className="text-mono-meta">{settings.neutralReplyDomain}</Mono>
                </li>
              </ul>
            </SettingsField>
            <SettingsField label={t('messaging.email.copyTo')} htmlFor="reply-copy" error={problem}>
              <Input id="reply-copy" type="email" value={copyTo} disabled={readOnly} placeholder={t('messaging.email.copyToPlaceholder')} onChange={(e) => setCopyTo(e.target.value)} data-testid="reply-copy" />
            </SettingsField>
          </>
        )}
      </SettingsCardBody>
    </SettingsCard>
  );
}

function Mailboxes() {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const list = useToolQuery('mailboxes.list', {});
  const [keep, setKeep] = useState<'keep' | 'delete'>('keep');
  const [imap, setImap] = useState(false);
  const [gmailOpen, setGmailOpen] = useState(false);
  const [fresh, setFresh] = useState<Mailbox | null>(null);
  const [asking, setAsking] = useState<Mailbox | null>(null);
  const { session } = useSession();
  const show = useWhoSees();
  const signIn = useMailboxSignIn();
  const [from, setFrom] = useState<string | null>(null);
  const [leaving, setLeaving] = useState<readonly string[]>([]);
  const ringing = (button: string) => signIn.busy && signIn.waiting?.provider === 'outlook' && from === button;
  const outlookFrom = (button: string) => {
    setFrom(button);
    signIn.start('outlook', connected);
  };
  const gmail = useToolQuery('mailboxes.sign-in-link', { provider: 'gmail' });
  const outlook = useToolQuery('mailboxes.sign-in-link', { provider: 'outlook' });
  const offered = [...(gmail.data?.available ? (['gmail'] as const) : []), ...(outlook.data?.available ? (['outlook'] as const) : [])];
  const mailboxes = (list.data?.mailboxes ?? []).filter((m) => m.status !== 'disconnected');
  const connected = (mailbox: Mailbox) => {
    if (!mailbox.sendOnly && !mailboxes.some((m) => m.id === mailbox.id)) setFresh(mailbox);
  };
  const disconnect = async (m: Mailbox, syncedMail?: 'keep' | 'delete') => {
    setAsking(null);
    setLeaving((now) => [...now, m.id]);
    await change({ tool: 'mailboxes.disconnect', input: { id: m.id, ...(syncedMail ? { syncedMail } : {}) }, done: () => t('messaging.email.mailboxDisconnected', { address: m.address }), refresh: ['mailboxes.list', 'needs-attention.list'], manage: false, onError: (error) => {
      if (error.fieldMessage('syncedMail') === null) return false;
      setAsking(m);
      void list.refresh();
      return true;
    } });
    setLeaving((now) => now.filter((id) => id !== m.id));
  };
  const disclosure = useGoogleDisclosure();
  const askGoogle = (go: () => void) => disclosure.ask('gmail', go);
  const signInAgain = (provider: SignInProvider, id: string) => {
    if (provider !== 'gmail') return outlookFrom(id);
    setGmailOpen(true);
    askGoogle(() =>
      signIn.start('gmail', (mailbox, newest) => {
        if (newest) setGmailOpen(false);
        connected(mailbox);
      }),
    );
  };
  return (
    <SettingsCard
      title={t('messaging.email.mailboxes')}
      data-testid="mailboxes"
      aside={
        <>
          <Button size="sm" variant="secondary" disabled={signIn.busy} onClick={() => setGmailOpen(true)} data-testid="mailbox-connect-gmail">
            <Icon icon={Plus} size="sm" />
            {t('messaging.email.connectProvider.gmail')}
          </Button>
          {offered.includes('outlook') ? (
            <Button size="sm" variant="secondary" disabled={signIn.busy} aria-busy={ringing('new') || undefined} onClick={() => outlookFrom('new')} data-testid="mailbox-connect-outlook">
              <BusyIcon busy={ringing('new')} icon={Plus} />
              {t('messaging.email.connectProvider.outlook')}
            </Button>
          ) : null}
          <Button size="sm" variant="secondary" onClick={() => setImap(true)} data-testid="mailbox-connect-imap">
            <Icon icon={Plus} size="sm" />
            {t('messaging.email.connectImap')}
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-3 px-6 py-4">
        <GmailDialog open={gmailOpen} onOpenChange={setGmailOpen} onConnected={connected} link={gmail.data ? { available: gmail.data.available, clientId: gmail.data.clientId, googleAppName: gmail.data.googleAppName } : null} signIn={signIn} askGoogle={askGoogle} />
        {disclosure.dialog}
        {signIn.waiting && signIn.waiting.provider !== 'gmail' ? (
          <Notice
            tone={signIn.waiting.problem ? 'danger' : 'info'}
            title={t('messaging.email.signingIn', { provider: t(`messaging.email.provider.${signIn.waiting.provider}` as MessageKey) })}
            description={signIn.waiting.problem ?? t(signIn.phase === 'connecting' ? CONNECTING : 'messaging.email.signingInHint')}
            action={
              <Button size="sm" variant="ghost" onClick={signIn.cancel}>
                {t('records.cancel')}
              </Button>
            }
          />
        ) : null}
        <ImapDialog open={imap} onOpenChange={setImap} onConnected={connected} />
        {fresh ? <ConnectedDialog key={fresh.id} mailbox={fresh} onClose={() => setFresh(null)} /> : null}
        {asking ? (
          <Dialog open onOpenChange={(open) => (open ? undefined : setAsking(null))}>
            <DialogContent title={t('messaging.email.disconnectTitle', { address: asking.address })} closeLabel={t('shell.close')} data-testid="mailbox-disconnect">
              <div className="flex flex-col gap-4">
                <div className="flex flex-col gap-1">
                  <p className="text-body-medium text-text">{t('messaging.email.onDisconnect')}</p>
                  <p className="text-body text-text-secondary">{t('messaging.email.deleteMailFinal')}</p>
                </div>
                <div className="flex flex-wrap justify-end gap-2">
                  <Button variant="danger" onClick={() => void disconnect(asking, 'delete')} data-testid="mailbox-disconnect-delete">
                    {t('messaging.email.deleteMail')}
                  </Button>
                  <Button onClick={() => void disconnect(asking, 'keep')} data-testid="mailbox-disconnect-keep">
                    {t('messaging.email.keepMailTeam')}
                  </Button>
                </div>
              </div>
            </DialogContent>
          </Dialog>
        ) : null}
        {list.error ? <ReadError error={list.error} onRetry={() => void list.refresh()} /> : null}
        {!list.data ? (
          list.error ? null : <Skeleton className="h-control w-1/2" />
        ) : mailboxes.length === 0 ? null : (
          <>
            <ul className="flex flex-col divide-y divide-border rounded-md border border-border">
              {mailboxes.map((m) => (
                <li key={m.id} className="flex flex-wrap items-center gap-2 px-3 py-2">
                  <Mono>{m.address}</Mono>
                  <Badge>{t(`messaging.email.provider.${m.provider}` as MessageKey)}</Badge>
                  {m.status === 'connected' ? <SyncStatus id={m.id} /> : <ConnectionBadge connection={socialConnection(m.status)} />}
                  {m.status === 'needs-reconnect' && m.provider !== 'imap' && offered.includes(m.provider) ? (
                    <Button size="sm" variant="primary" disabled={signIn.busy} aria-busy={ringing(m.id) || undefined} onClick={() => signInAgain(m.provider as SignInProvider, m.id)} data-testid="mailbox-reconnect">
                      <BusyIcon busy={ringing(m.id)} />
                      {t('connections.reconnect')}
                    </Button>
                  ) : m.status === 'needs-reconnect' && m.provider === 'imap' ? (
                    <Button size="sm" variant="primary" onClick={() => setImap(true)} data-testid="mailbox-reconnect">
                      {t('connections.reconnect')}
                    </Button>
                  ) : null}
                  <span className="ms-auto">{m.sendOnly ? null : m.ownerId === session?.userId ? <WhoSees value={m.visibility} onChange={(visibility) => void show(m, visibility)} /> : <Badge>{t('messaging.email.whoSees.shared')}</Badge>}</span>
                  <Button
                    size="sm"
                    variant={m.status === 'connected' ? 'danger' : 'ghost'}
                    disabled={leaving.includes(m.id)}
                    aria-busy={leaving.includes(m.id) || undefined}
                    onClick={() => (m.visibility === 'private' ? setAsking(m) : void disconnect(m, keep === 'delete' ? keep : undefined))}
                  >
                    <BusyIcon busy={leaving.includes(m.id)} icon={Unplug} />
                    {m.status === 'connected' ? t('messaging.channels.disconnect') : t('connections.remove')}
                  </Button>
                </li>
              ))}
            </ul>
            {mailboxes.some((m) => m.visibility === 'shared') ? <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
              <span className="text-body-medium text-text">{t('messaging.email.onDisconnect')}</span>
              <Select value={keep} onValueChange={(v) => setKeep(v as 'keep' | 'delete')}>
                <SelectTrigger aria-label={t('messaging.email.onDisconnect')} className="w-full sm:w-64">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="keep">{t('messaging.email.keepMail')}</SelectItem>
                  <SelectItem value="delete">{t('messaging.email.deleteMail')}</SelectItem>
                </SelectContent>
              </Select>
            </div> : null}
          </>
        )}
      </div>
    </SettingsCard>
  );
}

export function EmailSection() {
  const { t } = useApp();
  const { refused } = useSettingsAccess();
  const list = useToolQuery('email-domains.list', {});
  const [adding, setAdding] = useState(false);
  const [senderFor, setSenderFor] = useState<Domain | null>(null);
  const readOnly = refused !== null;
  const domains = list.data?.domains ?? [];
  return (
    <SettingsSection data-testid="settings-email">
      <SectionHeader
        title={t('settings.section.email')}
        actions={
          <Button variant="primary" disabled={readOnly} onClick={() => setAdding(true)} data-testid="domain-add">
            <Icon icon={Plus} size="sm" />
            {t('messaging.email.addDomain')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      {list.error ? <ReadError error={list.error} onRetry={() => void list.refresh()} /> : null}
      {list.loading ? (
        <Skeleton className="h-24 w-full" />
      ) : list.error ? null : domains.length === 0 ? (
        <SettingsCard title={t('messaging.email.domains')}>
          <EmptyState icon={Globe} title={list.data?.sharedFrom ? t('messaging.email.noDomainsFrom', { address: list.data.sharedFrom }) : t('messaging.email.noDomains')} />
        </SettingsCard>
      ) : (
        domains.map((d) => <DomainCard key={d.id} domain={d} readOnly={readOnly} onAddSender={() => setSenderFor(d)} />)
      )}
      <SettingsColumns>
        <IfMay tool="settings.get">
          <TrackingCard />
          <FooterCard />
        </IfMay>
        <IfMay tool="email-reply-settings.get">
          <ReplyCard readOnly={readOnly} />
        </IfMay>
      </SettingsColumns>
      <IfMay tool="mailboxes.list">
        <Mailboxes />
      </IfMay>
      <AddDomainDialog open={adding} onOpenChange={setAdding} />
      {senderFor ? <AddSenderDialog key={senderFor.id} domain={senderFor} onClose={() => setSenderFor(null)} /> : null}
    </SettingsSection>
  );
}
