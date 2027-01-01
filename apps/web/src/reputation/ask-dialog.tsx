// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent, Icon, Input, Label, Notice, Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue, cn } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { Send, UserPlus, Users } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { errorOf } from '../money/common.tsx';
import { contactKind } from '../records/kinds.ts';
import { RecordPicker } from '../shared/record-picker.tsx';
import { useToast } from '../shell/toasts.tsx';
import { TabLink } from './parts.tsx';
import { REQUEST_READS, SOURCE_READS, type Channel } from './types.ts';

const CHANNELS: readonly Channel[] = ['email', 'sms', 'whatsapp'];
const DEFAULT_LINK = 'review-link';
const SITE = 'site:';

type Outcome = { channel: Channel; status: 'sent' | 'blocked' | 'skipped'; detail: string | null };

export function AskDialog({ open, onClose, contactId: given, collectorId }: { open: boolean; onClose: () => void; contactId?: string; collectorId?: string }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const settings = useToolQuery('review-requests.settings.get', open ? {} : null);
  const channels = useToolQuery('channels.list', open ? {} : null);
  const collectors = useToolQuery('testimonials.collectors.list', open ? {} : null);
  const sources = useToolQuery('review-sources.list', open ? {} : null);
  const page = useToolQuery('review-pages.get', open ? {} : null);
  const [adding, setAdding] = useState(false);
  const [contactId, setContactId] = useState<string | null>(given ?? null);
  const [person, setPerson] = useState({ firstName: '', lastName: '', phone: '', email: '' });
  const [link, setLink] = useState(collectorId ?? DEFAULT_LINK);
  const [googleLink, setGoogleLink] = useState('');
  const [ticked, setTicked] = useState<Channel[]>([]);
  const [override, setOverride] = useState(false);
  const [sending, setSending] = useState(false);
  const [outcomes, setOutcomes] = useState<Outcome[]>([]);
  const [error, setError] = useState<ToolCallError | null>(null);
  const contact = useToolQuery('contacts.get', open && contactId && !adding ? { id: contactId } : null);

  useEffect(() => {
    if (!open) return;
    setAdding(false);
    setContactId(given ?? null);
    setPerson({ firstName: '', lastName: '', phone: '', email: '' });
    setLink(collectorId ?? DEFAULT_LINK);
    setOutcomes([]);
    setError(null);
    setOverride(false);
  }, [open, given, collectorId]);

  const phone = adding ? person.phone.trim() : (contact.data?.phone ?? '');
  const email = adding ? person.email.trim() : (contact.data?.email ?? '');
  const connected = (channel: string) => (channels.data?.channels.find((c) => c.channel === channel)?.connectedAccounts ?? 0) > 0;
  const reachable: Record<Channel, boolean> = { email: true, sms: connected('sms'), whatsapp: connected('whatsapp') };
  const setUp: Record<Channel, boolean> = { email: (settings.data?.email.enabled ?? false) && reachable.email, sms: (settings.data?.sms.enabled ?? false) && reachable.sms, whatsapp: (settings.data?.whatsapp.enabled ?? false) && reachable.whatsapp };
  const reaches: Record<Channel, boolean> = { email: email !== '', sms: phone !== '', whatsapp: phone !== '' };
  const usable = (c: Channel) => setUp[c] && reaches[c];

  useEffect(() => {
    if (!open) return;
    setTicked((now) => {
      const kept = now.filter(usable);
      if (kept.length || !settings.data) return kept;
      const first = settings.data.channel;
      return usable(first) ? [first] : [];
    });
  }, [open, settings.data, phone, email, setUp.email, setUp.sms, setUp.whatsapp]);

  const connectedSites = (sources.data?.sources ?? []).filter((x) => x.status === 'connected');
  const published = (collectors.data?.collectors ?? []).filter((c) => c.status === 'published' || c.id === collectorId);
  const ownPage = link === DEFAULT_LINK && settings.data?.customLink === null && sources.data !== undefined;
  const noPlace = ownPage && connectedSites.length === 0;
  const needsLink = noPlace && !page.data?.feedback;
  const draftPage = ownPage && !needsLink && page.data?.status === 'draft';
  const hasContact = adding ? (person.firstName.trim() !== '' || person.lastName.trim() !== '') && (phone !== '' || email !== '') : contactId !== null;

  const send = async () => {
    setError(null);
    setOutcomes([]);
    setSending(true);
    try {
      let id = contactId;
      if (adding) {
        const { data } = await api.change('contacts.create', {
          ...(person.firstName.trim() ? { firstName: person.firstName.trim() } : {}),
          ...(person.lastName.trim() ? { lastName: person.lastName.trim() } : {}),
          ...(phone ? { phone } : {}),
          ...(email ? { email } : {}),
        });
        id = data.id;
        setContactId(id);
        setAdding(false);
      }
      if (!id) return;
      if (noPlace && googleLink.trim() !== '') {
        await api.change('review-requests.settings.update', { customLink: googleLink.trim() });
        api.cache.invalidate(...SOURCE_READS);
      }
      const picked = link === DEFAULT_LINK ? {} : link.startsWith(SITE) ? { sourceId: link.slice(SITE.length) } : { collectorId: link };
      const { data } = await api.change('review-requests.send', { contactId: id, channels: CHANNELS.filter((c) => ticked.includes(c)), ...picked, ...(override ? { override: true } : {}) });
      const done: Outcome[] = data.sends.length ? data.sends.map((x) => ({ channel: x.channel, status: x.status, detail: x.statusDetail })) : ticked.map((channel) => ({ channel, status: data.status, detail: data.statusDetail }));
      setOutcomes(done);
      api.cache.invalidate(...REQUEST_READS);
      const sent = done.filter((o) => o.status === 'sent').length;
      if (sent === done.length && sent > 0) {
        toast({ message: t('reputation.ask.sentAll', { count: sent }) });
        onClose();
      }
    } catch (caught) {
      setError(errorOf(caught));
    } finally {
      setSending(false);
    }
  };

  const linkSettings = (
    <TabLink tab="settings" search={{ section: 'review-link' }} onClick={onClose} className="text-text-accent hover:underline" testId="ask-draft-open">
      {t('reputation.ask.draftOpen')}
    </TabLink>
  );

  return (
    <Dialog open={open} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('reputation.ask')} closeLabel={t('shell.close')} className="sm:max-w-170" data-testid="review-ask-dialog">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault();
            if (hasContact && ticked.length && !sending) void send();
          }}
        >
          <div className="flex flex-col gap-1.5">
            <div className="flex items-center justify-between gap-2">
              <Label htmlFor="ask-contact">{t('reputation.ask.contact')}</Label>
              <Button size="sm" variant="ghost" onClick={() => setAdding(!adding)} data-testid="ask-new-contact">
                <Icon icon={adding ? Users : UserPlus} size="sm" />
                {adding ? t('reputation.ask.pickContact') : t('reputation.ask.newContact')}
              </Button>
            </div>
            {adding ? (
              <div className="grid gap-3 sm:grid-cols-2">
                <Input id="ask-contact" aria-label={t('reputation.ask.firstName')} placeholder={t('reputation.ask.firstName')} value={person.firstName} onChange={(e) => setPerson({ ...person, firstName: e.target.value })} data-testid="ask-first-name" />
                <Input aria-label={t('reputation.ask.lastName')} placeholder={t('reputation.ask.lastName')} value={person.lastName} onChange={(e) => setPerson({ ...person, lastName: e.target.value })} data-testid="ask-last-name" />
              </div>
            ) : (
              <RecordPicker id="ask-contact" kind={contactKind} value={contactId} onChange={(next) => setContactId(next)} label={t('reputation.ask.contact')} />
            )}
          </div>
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="ask-phone">{t('reputation.ask.phone')}</Label>
              <Input id="ask-phone" type="tel" disabled={!adding} value={phone} placeholder={adding ? '' : t('reputation.ask.noPhone')} onChange={(e) => setPerson({ ...person, phone: e.target.value })} data-testid="ask-phone" />
            </div>
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="ask-email">{t('reputation.ask.email')}</Label>
              <Input id="ask-email" type="email" disabled={!adding} value={email} placeholder={adding ? '' : t('reputation.ask.noEmail')} onChange={(e) => setPerson({ ...person, email: e.target.value })} data-testid="ask-email" />
            </div>
          </div>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="ask-link">{t('reputation.ask.link')}</Label>
            <Select value={link} onValueChange={setLink}>
              <SelectTrigger id="ask-link" data-testid="ask-link">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={DEFAULT_LINK}>{t('reputation.ask.reviewLink')}</SelectItem>
                {connectedSites.length ? (
                  <SelectGroup>
                    <GroupLabel>{t('reputation.ask.sites')}</GroupLabel>
                    {connectedSites.map((s) => (
                      <SelectItem key={s.id} value={`${SITE}${s.id}`}>
                        {s.siteLabel} · {s.name}
                      </SelectItem>
                    ))}
                  </SelectGroup>
                ) : null}
                {published.length > 0 ? (
                  <SelectGroup>
                    <GroupLabel>{t('reputation.ask.collectors')}</GroupLabel>
                    {published.map((c) => (
                      <SelectItem key={c.id} value={c.id}>
                        {c.name}
                      </SelectItem>
                    ))}
                  </SelectGroup>
                ) : null}
              </SelectContent>
            </Select>
          </div>
          {noPlace ? (
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="ask-google-link">{t('reputation.ask.googleLink')}</Label>
              <Input id="ask-google-link" type="url" inputMode="url" placeholder={t('reputation.ask.googleLinkExample')} value={googleLink} onChange={(e) => setGoogleLink(e.target.value)} aria-describedby="ask-google-link-help" data-testid="ask-google-link" />
              <p id="ask-google-link-help" className="text-small text-text-muted">
                {t('reputation.ask.googleLinkHelp')}
              </p>
            </div>
          ) : null}
          <fieldset className="flex flex-col gap-2">
            <legend className="pb-1 text-small-medium text-text-secondary">{t('reputation.ask.channels')}</legend>
            {CHANNELS.map((c) => (
              <div key={c} className="flex flex-col gap-0.5">
                <label className={cn('flex items-center gap-2 text-body', usable(c) ? 'text-text' : 'text-text-muted')}>
                  <Checkbox checked={ticked.includes(c)} disabled={!usable(c)} onCheckedChange={(on) => setTicked(on === true ? [...ticked, c] : ticked.filter((x) => x !== c))} data-testid={`ask-channel-${c}`} />
                  {t(`reputation.channel.${c}` as MessageKey)}
                </label>
                <ChannelState channel={c} setUp={setUp[c]} reachable={reachable[c]} reaches={reaches[c]} hasContact={hasContact} onLeave={onClose} />
              </div>
            ))}
          </fieldset>
          {draftPage && !error?.fieldMessage('sourceId') ? <Notice tone="warning" title={t('reputation.ask.draft')} description={linkSettings} data-testid="ask-draft-warning" /> : null}
          <label className="flex items-center gap-2 text-body text-text-secondary">
            <Checkbox checked={override} onCheckedChange={(on) => setOverride(on === true)} data-testid="ask-override" />
            {t('reputation.override', { days: settings.data?.cooldownDays ?? 30 })}
          </label>
          {outcomes.length ? (
            <div className="flex flex-col gap-2" data-testid="review-ask-result">
              {outcomes.map((o) => (
                <Notice key={o.channel} tone={o.status === 'sent' ? 'success' : 'warning'} title={t('reputation.ask.outcome', { channel: t(`reputation.channel.${o.channel}` as MessageKey), status: t(`reputation.request.${o.status}` as MessageKey) })} {...(o.detail ? { description: o.detail } : {})} />
              ))}
            </div>
          ) : null}
          {error ? <Notice tone="danger" title={error.message} {...(error.fieldMessage('sourceId') ? { description: linkSettings } : {})} data-testid="review-ask-error" /> : null}
          <div className="flex justify-end gap-2 border-t border-border pt-4">
            <Button variant="primary" type="submit" disabled={!hasContact || ticked.length === 0 || sending || (needsLink && googleLink.trim() === '')} data-testid="review-ask-send">
              <Icon icon={Send} size="sm" />
              {t('reputation.ask')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function GroupLabel({ children }: { children: string }) {
  return <div className="px-2 pt-2 pb-1 text-caption-medium text-text-muted">{children}</div>;
}

const PANEL_WORDS = {
  sms: { missing: 'reputation.ask.panel.sms.missing', action: 'reputation.ask.panel.sms.action' },
  email: { missing: 'reputation.ask.panel.email.missing', action: 'reputation.ask.panel.email.action' },
  whatsapp: { missing: 'reputation.ask.panel.whatsapp.missing', action: 'reputation.ask.panel.whatsapp.enable' },
} as const satisfies Record<Channel, Record<'missing' | 'action', MessageKey>>;

function ChannelState({ channel, setUp, reachable, reaches, hasContact, onLeave }: { channel: Channel; setUp: boolean; reachable: boolean; reaches: boolean; hasContact: boolean; onLeave: () => void }) {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const look = 'ps-6 text-small text-text-muted';
  if (setUp) {
    if (!hasContact || reaches) return null;
    return (
      <p className={look} data-testid={`ask-channel-state-${channel}`}>
        {t(PANEL_WORDS[channel].missing)}
      </p>
    );
  }
  const link = 'text-text-accent hover:underline';
  return (
    <p className={look} data-testid={`ask-channel-state-${channel}`}>
      {channel === 'whatsapp' && !reachable && subAccountId ? (
        <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'channels' }} onClick={onLeave} className={link} data-testid="ask-enable-whatsapp">
          {t('reputation.ask.panel.whatsapp.action')}
        </Link>
      ) : (
        <TabLink tab="settings" search={{ section: channel }} onClick={onLeave} className={link} testId={`ask-enable-${channel}`}>
          {t(PANEL_WORDS[channel].action)}
        </TabLink>
      )}
    </p>
  );
}
