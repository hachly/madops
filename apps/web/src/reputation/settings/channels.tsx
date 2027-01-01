// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import { Badge, Button, Dialog, DialogContent, Icon, Input, Label, Menu, MenuContent, MenuItem, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Textarea, cn } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { Copy, EllipsisVertical, Mail, MessageCircle, MessageSquareText, Pencil, Plus, Trash2, type LucideIcon } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { NO_TEMPLATE, TemplateChoice } from '../../automation/calendars/extras.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { ReadOnlyNotice, useSettingsChange } from '../../settings/access.tsx';
import { SOURCE_READS, type Channel, type ChannelSettings } from '../types.ts';
import { SectionTitle } from './common.tsx';

const READS = [...SOURCE_READS];
type Template = ChannelSettings['templates'][number];
type Delay = ChannelSettings['delay'];
type Repeat = ChannelSettings['repeat'];
type ChannelChange = NonNullable<ToolInput<'review-requests.settings.update'>['whatsapp']>;

const DELAYS: readonly Delay[] = [
  { value: 0, unit: 'minutes' },
  { value: 15, unit: 'minutes' },
  { value: 30, unit: 'minutes' },
  { value: 1, unit: 'hours' },
  { value: 2, unit: 'hours' },
  { value: 4, unit: 'hours' },
  { value: 1, unit: 'days' },
  { value: 2, unit: 'days' },
  { value: 3, unit: 'days' },
  { value: 7, unit: 'days' },
];
const REPEATS: readonly Repeat[] = [
  { every: 0, unit: 'days' },
  { every: 12, unit: 'hours' },
  { every: 1, unit: 'days' },
  { every: 2, unit: 'days' },
  { every: 3, unit: 'days' },
  { every: 5, unit: 'days' },
  { every: 7, unit: 'days' },
];
const RETRIES = [1, 2, 3, 4, 5] as const;
const USUAL = 'usual';
const FILLS = ['link', 'contact.first_name', 'business.name', 'business.phone'];

const delayKey = (d: Delay) => `${String(d.value)}-${d.unit}`;
const repeatKey = (r: Repeat) => `${String(r.every)}-${r.unit}`;

const CHANNEL_WORDS = {
  sms: { title: 'reputation.channelSettings.sms.title', toggle: 'reputation.channelSettings.sms.toggle', notReady: 'reputation.channelSettings.sms.notReady', setUp: 'reputation.channelSettings.sms.setUp', sender: 'reputation.sender.sms' },
  email: { title: 'reputation.channelSettings.email.title', toggle: 'reputation.channelSettings.email.toggle', notReady: 'reputation.channelSettings.email.notReady', setUp: 'reputation.channelSettings.email.setUp', sender: 'reputation.sender.email' },
  whatsapp: { title: 'reputation.channelSettings.whatsapp.title', toggle: 'reputation.channelSettings.whatsapp.toggle', notReady: 'reputation.channelSettings.whatsapp.notReady', setUp: 'reputation.channelSettings.whatsapp.setUp', sender: 'reputation.sender.whatsapp' },
} as const satisfies Record<Channel, Record<'title' | 'toggle' | 'notReady' | 'setUp' | 'sender', MessageKey>>;

export function useChannelReachable(channel: Channel): boolean | undefined {
  const channels = useToolQuery('channels.list', {});
  if (channel === 'email') return true;
  if (!channels.data) return undefined;
  return (channels.data.channels.find((c) => c.channel === channel)?.connectedAccounts ?? 0) > 0;
}

export function SmsRequests() {
  return <ChannelSection channel="sms" icon={MessageSquareText} setUpSection="phone-numbers" />;
}

export function EmailRequests() {
  return <ChannelSection channel="email" icon={Mail} setUpSection="email" />;
}

export function WhatsAppRequests() {
  return <ChannelSection channel="whatsapp" icon={MessageCircle} setUpSection="channels" />;
}

function ChannelSection({ channel, icon, setUpSection }: { channel: Channel; icon: LucideIcon; setUpSection: 'phone-numbers' | 'email' | 'channels' }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const settings = useToolQuery('review-requests.settings.get', {});
  const reachable = useChannelReachable(channel);
  const mine = settings.data?.[channel];
  const save = (next: ChannelChange, done: string) =>
    change({ tool: 'review-requests.settings.update', input: channel === 'sms' ? { sms: next } : channel === 'email' ? { email: next } : { whatsapp: next }, manage: true, done: () => done, refresh: READS });
  return (
    <div className="flex flex-col gap-6" data-testid={`reputation-${channel}-requests`}>
      <SectionTitle
        title={t(CHANNEL_WORDS[channel].title)}
        actions={
          mine && reachable ? (
            <label className="flex items-center gap-2 text-body-medium text-text">
              <Switch checked={mine.enabled} onCheckedChange={(on) => void save({ enabled: on }, on ? t('reputation.channelSettings.on') : t('reputation.channelSettings.off'))} aria-label={t(CHANNEL_WORDS[channel].toggle)} data-testid={`${channel}-requests-switch`} />
            </label>
          ) : null
        }
      />
      <ReadOnlyNotice />
      {mine === undefined || reachable === undefined ? (
        <Skeleton className="h-24 w-full rounded-lg" />
      ) : !reachable ? (
        <SetUpPanel channel={channel} icon={icon} section={setUpSection} />
      ) : (
        <>
          <TimingForm key={JSON.stringify([mine.delay, mine.repeat, mine.maxRetries, mine.sender, mine.senderName, mine.fallbackTemplateId, mine.variables])} channel={channel} settings={mine} onSave={(next) => void save(next, t('reputation.settings.saved'))} />
          <Templates channel={channel} settings={mine} onSave={(templates, done) => save({ templates }, done)} />
          {channel === 'whatsapp' ? <VideoTemplate key={JSON.stringify([mine.sender, mine.testimonialTemplateId, mine.testimonialVariables])} settings={mine} onSave={(next) => void save(next, t('reputation.settings.saved'))} /> : null}
        </>
      )}
    </div>
  );
}

function SetUpPanel({ channel, icon, section }: { channel: Channel; icon: LucideIcon; section: 'phone-numbers' | 'email' | 'channels' }) {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const whatsapp = channel === 'whatsapp';
  return (
    <div className={cn('flex flex-col items-start gap-3 rounded-lg border p-6', whatsapp ? 'border-success bg-success-soft' : 'border-transparent bg-accent-soft')} data-testid={`${channel}-requests-state`}>
      <p className={cn('text-body-medium', whatsapp ? 'text-success' : 'text-text')}>{t(CHANNEL_WORDS[channel].notReady)}</p>
      {subAccountId ? (
        <Button asChild>
          <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section }} data-testid={`${channel}-requests-setup`}>
            <Icon icon={icon} size="sm" />
            {t(CHANNEL_WORDS[channel].setUp)}
          </Link>
        </Button>
      ) : null}
    </div>
  );
}

function TimingForm({ channel, settings, onSave }: { channel: Channel; settings: ChannelSettings; onSave: (next: ChannelChange) => void }) {
  const { t } = useApp();
  const [delay, setDelay] = useState(settings.delay);
  const [repeat, setRepeat] = useState(settings.repeat);
  const [retries, setRetries] = useState(settings.maxRetries);
  const [sender, setSender] = useState(settings.sender);
  const [senderName, setSenderName] = useState(settings.senderName ?? '');
  const saved = { templateId: settings.fallbackTemplateId, variables: settings.variables };
  const [after, setAfter] = useState(saved);
  const off = !settings.enabled;
  const delays = DELAYS.some((d) => delayKey(d) === delayKey(delay)) ? DELAYS : [...DELAYS, delay];
  const repeats = REPEATS.some((r) => repeatKey(r) === repeatKey(repeat)) ? REPEATS : [...REPEATS, repeat];
  const changed = delayKey(delay) !== delayKey(settings.delay) || repeatKey(repeat) !== repeatKey(settings.repeat) || retries !== settings.maxRetries || sender !== settings.sender || (senderName.trim() || null) !== settings.senderName || JSON.stringify(after) !== JSON.stringify(saved);
  return (
    <fieldset disabled={off} className={cn('flex flex-col gap-4', off && 'opacity-60')} data-testid={`${channel}-timing`}>
      {off ? <p className="text-small text-text-muted">{t('reputation.channelSettings.turnOnFirst')}</p> : null}
      <div className="grid gap-4 md:grid-cols-3">
        <div className="flex flex-col gap-1.5">
          <Label htmlFor={`${channel}-delay`}>{t(`reputation.timing.${channel === 'email' ? 'delayEmail' : channel === 'sms' ? 'delaySms' : 'delayWhatsapp'}` as MessageKey)}</Label>
          <Select value={delayKey(delay)} onValueChange={(v) => setDelay(delays.find((d) => delayKey(d) === v) ?? delay)}>
            <SelectTrigger id={`${channel}-delay`} data-testid={`${channel}-delay`}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {delays.map((d) => (
                <SelectItem key={delayKey(d)} value={delayKey(d)}>
                  {d.value === 0 ? t('reputation.timing.now') : t(`reputation.timing.after.${d.unit}` as MessageKey, { count: d.value })}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor={`${channel}-repeat`}>{t('reputation.timing.repeat')}</Label>
          <Select value={repeatKey(repeat)} onValueChange={(v) => setRepeat(repeats.find((r) => repeatKey(r) === v) ?? repeat)}>
            <SelectTrigger id={`${channel}-repeat`} data-testid={`${channel}-repeat`}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {repeats.map((r) => (
                <SelectItem key={repeatKey(r)} value={repeatKey(r)}>
                  {r.every === 0 ? t('reputation.timing.noRepeat') : t(`reputation.timing.every.${r.unit}` as MessageKey, { count: r.every })}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor={`${channel}-retries`}>{t('reputation.timing.retries')}</Label>
          <Select value={String(retries)} disabled={repeat.every === 0} onValueChange={(v) => setRetries(Number(v))}>
            <SelectTrigger id={`${channel}-retries`} data-testid={`${channel}-retries`}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {(RETRIES.includes(retries as (typeof RETRIES)[number]) ? RETRIES : [...RETRIES, retries]).map((n) => (
                <SelectItem key={n} value={String(n)}>
                  {t('reputation.timing.retriesCount', { count: n })}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
      </div>
      <SenderField
        channel={channel}
        value={sender}
        onChange={(next) => {
          setSender(next);
          setAfter(NO_TEMPLATE);
        }}
      />
      {channel === 'whatsapp' ? (
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="whatsapp-after">{t('automation.panel.send.afterWindow')}</Label>
          <TemplateChoice
            id="whatsapp-after"
            testId="whatsapp-after"
            fills={FILLS}
            value={{ channel, channelAccountId: sender, ...after }}
            onChange={({ channelAccountId, ...next }) => {
              setAfter({ ...after, ...next });
              if (channelAccountId) setSender(channelAccountId);
            }}
          />
        </div>
      ) : null}
      {channel === 'email' ? (
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="email-sender-name">{t('reputation.sender.name')}</Label>
          <Input id="email-sender-name" value={senderName} maxLength={100} placeholder={t('reputation.sender.nameHint')} onChange={(e) => setSenderName(e.target.value)} data-testid="email-sender-name" />
        </div>
      ) : null}
      <div className="flex justify-end gap-2">
        <Button
          variant="ghost"
          disabled={!changed}
          onClick={() => {
            setDelay(settings.delay);
            setRepeat(settings.repeat);
            setRetries(settings.maxRetries);
            setSender(settings.sender);
            setSenderName(settings.senderName ?? '');
            setAfter(saved);
          }}
        >
          {t('records.cancel')}
        </Button>
        <Button variant="primary" disabled={!changed} onClick={() => onSave({ delay, repeat, maxRetries: retries, sender, ...(channel === 'email' ? { senderName: senderName.trim() || null } : {}), ...(channel === 'whatsapp' ? { fallbackTemplateId: after.templateId, variables: after.variables, ...(sender !== settings.sender ? { testimonialTemplateId: null, testimonialVariables: {} } : {}) } : {}) })} data-testid={`${channel}-timing-save`}>
          {t('reputation.settings.save')}
        </Button>
      </div>
    </fieldset>
  );
}

function VideoTemplate({ settings, onSave }: { settings: ChannelSettings; onSave: (next: ChannelChange) => void }) {
  const { t } = useApp();
  const saved = { channelAccountId: settings.sender, templateId: settings.testimonialTemplateId, variables: settings.testimonialVariables };
  const [chosen, setChosen] = useState(saved);
  const changed = JSON.stringify(chosen) !== JSON.stringify(saved);
  const moved = chosen.channelAccountId !== settings.sender;
  const review = useToolQuery('whatsapp-templates.list', moved && settings.fallbackTemplateId ? { channelAccountId: chosen.channelAccountId ?? '', status: ['approved'] } : null);
  const elsewhere = review.data !== undefined && !review.data.templates.some((x) => x.id === settings.fallbackTemplateId);
  return (
    <section className="flex flex-col gap-3" data-testid="whatsapp-video">
      <SectionTitle title={t('reputation.tab.video-testimonials')} />
      <div className="flex flex-col gap-1.5">
        <Label htmlFor="whatsapp-video-after">{t('automation.panel.send.afterWindow')}</Label>
        <TemplateChoice id="whatsapp-video-after" testId="whatsapp-video-after" fills={FILLS} linkLabel="calendars.extras.fill.videoLink" value={{ channel: 'whatsapp', ...chosen }} onChange={(next) => setChosen({ ...chosen, ...next })} />
      </div>
      <div className="flex justify-end gap-2">
        <Button variant="ghost" disabled={!changed} onClick={() => setChosen(saved)}>
          {t('records.cancel')}
        </Button>
        <Button variant="primary" disabled={!changed || review.refreshing} onClick={() => onSave({ sender: chosen.channelAccountId, testimonialTemplateId: chosen.templateId, testimonialVariables: chosen.variables, ...(moved && elsewhere ? { fallbackTemplateId: null, variables: {} } : {}) })} data-testid="whatsapp-video-save">
          {t('reputation.settings.save')}
        </Button>
      </div>
    </section>
  );
}

function SenderField({ channel, value, onChange }: { channel: Channel; value: string | null; onChange: (sender: string | null) => void }) {
  const { t } = useApp();
  const accounts = useToolQuery('channel-accounts.list', channel === 'email' ? null : { channel });
  const domains = useToolQuery('email-domains.list', channel === 'email' ? {} : null);
  const options =
    channel === 'email'
      ? (domains.data?.domains ?? []).filter((d) => d.canSend).flatMap((d) => d.senders.filter((s) => s.ready).map((s) => ({ id: s.address, label: s.displayName ? `${s.displayName} <${s.address}>` : s.address })))
      : (accounts.data?.channelAccounts ?? []).filter((a) => a.status !== 'disconnected').map((a) => ({ id: a.id, label: a.address ? `${a.name} · ${displayPhone(a.address)}` : a.name }));
  const shown = value === null || options.some((o) => o.id === value) ? options : [...options, { id: value, label: value }];
  return (
    <div className="flex flex-col gap-1.5">
      <Label htmlFor={`${channel}-sender`}>{t(CHANNEL_WORDS[channel].sender)}</Label>
      <Select value={value ?? USUAL} onValueChange={(v) => onChange(v === USUAL ? null : v)}>
        <SelectTrigger id={`${channel}-sender`} data-testid={`${channel}-sender`}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value={USUAL}>{t('reputation.sender.usual')}</SelectItem>
          {shown.map((o) => (
            <SelectItem key={o.id} value={o.id}>
              {o.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );
}

function Templates({ channel, settings, onSave }: { channel: Channel; settings: ChannelSettings; onSave: (templates: NonNullable<ChannelChange['templates']>, done: string) => Promise<unknown> }) {
  const { t } = useApp();
  const [editing, setEditing] = useState<Template | 'new' | null>(null);
  const list = settings.templates;
  const asInput = (items: readonly Template[]) => items.map((x) => ({ id: x.id, name: x.name, subject: x.subject, body: x.body, live: x.live }));
  const makeLive = (id: string) => void onSave(asInput(list).map((x) => ({ ...x, live: x.id === id })), t('reputation.templates.madeLive'));
  const remove = (id: string) => void onSave(asInput(list.filter((x) => x.id !== id)), t('reputation.templates.deleted'));
  const copy = (x: Template) => void onSave([...asInput(list), { name: t('reputation.templates.copyName', { name: x.name }), subject: x.subject, body: x.body, live: false }], t('reputation.templates.copied'));
  return (
    <section className={cn('flex flex-col gap-3', !settings.enabled && 'opacity-60')} data-testid={`${channel}-templates`}>
      <SectionTitle
        title={t('reputation.templates.title')}
        actions={
          <Button variant="primary" disabled={!settings.enabled} onClick={() => setEditing('new')} data-testid={`${channel}-template-new`}>
            <Icon icon={Plus} size="sm" />
            {t('reputation.templates.new')}
          </Button>
        }
      />
      {list.length === 0 ? (
        <p className="rounded-md border border-border px-3 py-4 text-center text-body text-text-muted">{t('reputation.templates.none')}</p>
      ) : (
        <div className="overflow-hidden">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t('reputation.templates.name')}</TableHead>
                <TableHead>{t('reputation.templates.words')}</TableHead>
                <TableHead>{t('marketing.col.status')}</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">{t('marketing.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {list.map((x) => (
                <TableRow key={x.id} data-testid={`template-${x.name}`}>
                  <TableCell className="font-medium">{x.name}</TableCell>
                  <TableCell className="max-w-96">
                    {x.subject ? <span className="block truncate text-small text-text-muted">{x.subject}</span> : null}
                    <span className="line-clamp-2 whitespace-normal text-text-secondary">{x.body}</span>
                  </TableCell>
                  <TableCell>{x.live ? <Badge tone="success">{t('reputation.templates.live')}</Badge> : <span className="text-text-muted">—</span>}</TableCell>
                  <TableCell className="text-end">
                    <Menu>
                      <MenuTrigger asChild>
                        <Button size="icon-sm" variant="ghost" disabled={!settings.enabled} aria-label={t('marketing.actions')} data-testid="template-menu">
                          <Icon icon={EllipsisVertical} size="sm" />
                        </Button>
                      </MenuTrigger>
                      <MenuContent>
                        {!x.live ? <MenuItem onSelect={() => makeLive(x.id)}>{t('reputation.templates.makeLive')}</MenuItem> : null}
                        <MenuItem onSelect={() => setEditing(x)}>
                          <Icon icon={Pencil} size="sm" />
                          {t('reputation.templates.edit')}
                        </MenuItem>
                        <MenuItem onSelect={() => copy(x)}>
                          <Icon icon={Copy} size="sm" />
                          {t('reputation.templates.copy')}
                        </MenuItem>
                        <MenuItem className="text-danger" onSelect={() => remove(x.id)}>
                          <Icon icon={Trash2} size="sm" />
                          {t('reputation.templates.delete')}
                        </MenuItem>
                      </MenuContent>
                    </Menu>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
      <TemplateDialog
        channel={channel}
        template={editing}
        onClose={() => setEditing(null)}
        onSave={async (draft) => {
          const items = asInput(list);
          const next = editing === 'new' || editing === null ? [...items, { ...draft, live: items.length === 0 }] : items.map((x) => (x.id === editing.id ? { ...x, ...draft } : x));
          await onSave(next, t('reputation.templates.saved'));
          setEditing(null);
        }}
      />
    </section>
  );
}

function TemplateDialog({ channel, template, onClose, onSave }: { channel: Channel; template: Template | 'new' | null; onClose: () => void; onSave: (draft: { name: string; subject: string | null; body: string }) => Promise<void> }) {
  const { t } = useApp();
  const [name, setName] = useState('');
  const [subject, setSubject] = useState('');
  const [body, setBody] = useState('');
  useEffect(() => {
    if (template === null) return;
    setName(template === 'new' ? '' : template.name);
    setSubject(template === 'new' ? '' : (template.subject ?? ''));
    setBody(template === 'new' ? '' : template.body);
  }, [template]);
  const ready = name.trim() !== '' && body.trim() !== '';
  return (
    <Dialog open={template !== null} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={template === 'new' ? t('reputation.templates.new') : t('reputation.templates.edit')} closeLabel={t('shell.close')} data-testid="template-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            if (ready) void onSave({ name: name.trim(), subject: channel === 'email' ? subject.trim() || null : null, body: body.trim() });
          }}
        >
          <Label htmlFor="template-name">{t('reputation.templates.name')}</Label>
          <Input id="template-name" value={name} maxLength={100} onChange={(e) => setName(e.target.value)} data-testid="template-name" />
          {channel === 'email' ? (
            <>
              <Label htmlFor="template-subject">{t('reputation.settings.subject')}</Label>
              <Input id="template-subject" value={subject} onChange={(e) => setSubject(e.target.value)} data-testid="template-subject" />
            </>
          ) : null}
          <Label htmlFor="template-body">{t('reputation.templates.words')}</Label>
          <Textarea id="template-body" rows={5} value={body} onChange={(e) => setBody(e.target.value)} data-testid="template-body" />
          <Notice title={t('reputation.templates.linkHint')} />
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={!ready} data-testid="template-save">
              {t('reputation.settings.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
