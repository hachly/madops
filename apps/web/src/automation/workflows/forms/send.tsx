// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Tag } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import type { TemplateCard } from '@mados/shared/templates';
import { Images } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../../api/api-context.tsx';
import { useApp } from '../../../app-context.tsx';
import type { MessageKey } from '../../../i18n/translator.ts';
import { MediaPicker } from '../../../money/media-picker.tsx';
import { SenderSelect } from '../../../shared/sender-select.tsx';
import { TemplateField } from '../../../shared/templates/template-picker.tsx';
import { changeQuestion, filled, useConfirm } from '../confirm.tsx';
import { Field, obj, str, TextField, type FormProps } from './fields.tsx';

const CHANNELS = ['sms', 'email', 'whatsapp', 'mms', 'facebook', 'instagram', 'telegram', 'tiktok', 'live-chat', 'social-comment', 'call'] as const;
const DEFAULT = 'default';
const EMAIL_ONLY = ['subject', 'fromName', 'from', 'emailTemplateId', 'cc', 'bcc', 'previewText'] as const;
const COPY_LINES = ['cc', 'bcc'] as const;
const WHATSAPP_ONLY = ['templateId', 'variables'] as const;
const FILE_CHANNELS: ReadonlySet<string> = new Set(['sms', 'mms', 'email', 'whatsapp', 'facebook', 'instagram', 'telegram', 'tiktok', 'live-chat']);
const MOST_FILES = 10;

function channelWords(t: (key: MessageKey) => string, channel: string, providers: readonly { channel: string; name: string }[]): string {
  if (channel.startsWith('provider:')) return providers.find((p) => p.channel === channel)?.name ?? channel;
  return t(`conversations.channel.${channel}` as MessageKey);
}

const OWN_ACCOUNTS: ReadonlySet<string> = new Set(['sms', 'whatsapp', 'facebook', 'instagram', 'telegram', 'tiktok', 'live-chat']);

function AccountSelect({ channel, value, onChange, readOnly }: { channel: string; value: string; onChange: (id: string | undefined) => void; readOnly: boolean }) {
  const { t } = useApp();
  const { subAccountId = '' } = useParams({ strict: false });
  const read = useToolQuery('channel-accounts.list', { channel });
  const accounts = read.data?.channelAccounts ?? [];
  const label = t('automation.panel.send.from');
  const name = t(`conversations.channel.${channel}` as MessageKey);
  const none = read.data !== undefined && accounts.length === 0 && OWN_ACCOUNTS.has(channel) && subAccountId !== '';
  return (
    <>
      <Field label={label}>
        {(id) => (
          <Select value={value || DEFAULT} disabled={readOnly} onValueChange={(v) => onChange(v === DEFAULT ? undefined : v)}>
            <SelectTrigger id={id} aria-label={label} data-testid="send-account">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={DEFAULT}>{t('automation.panel.send.defaultAccount')}</SelectItem>
              {accounts.map((a) => (
                <SelectItem key={a.id} value={a.id}>
                  {a.address ? `${a.displayName ?? a.name} (${a.address})` : (a.displayName ?? a.name)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        )}
      </Field>
      {none ? (
        <Notice
          tone="warning"
          title={t('automation.panel.send.noAccount', { channel: name })}
          data-testid="send-no-account"
          action={
            <Button asChild size="sm" variant="secondary">
              <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'channels' }} data-testid="send-connect">
                {t('automation.panel.send.connect', { channel: name })}
              </Link>
            </Button>
          }
        />
      ) : null}
    </>
  );
}

function EmailTemplate({ value, onChange, readOnly }: { value: string; onChange: (card: TemplateCard | null) => void; readOnly: boolean }) {
  const { t } = useApp();
  const list = useToolQuery('email-templates.list', { limit: 200 }).data;
  const named = list?.templates.find((x) => x.id === value);
  const card: TemplateCard | null = value
    ? (list?.cards.find((c) => c.id === value) ?? { id: value, type: 'email', name: named?.name ?? value, description: null, category: null, tags: [], source: 'saved', updatedAt: null, preview: { kind: 'none' } })
    : null;
  return (
    <Field label={t('automation.panel.send.emailTemplate')}>
      {(id) => <TemplateField id={id} type="email" sources={['saved', 'shared-item']} value={card} onChange={onChange} clearable disabled={readOnly} placeholder={t('automation.panel.send.noTemplate')} testId="send-email-template" />}
    </Field>
  );
}

function copiesTyped(text: string): string[] {
  return text
    .split(/,(?![^{]*\}\})/)
    .map((part) => part.trim())
    .filter((part) => part !== '');
}

type CopyLine = (typeof COPY_LINES)[number];

function listedCopies(step: FormProps['step'], line: CopyLine): string[] {
  const value = step[line];
  return Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : [];
}

function CopyButtons({ open, onOpen }: { open: Record<CopyLine, boolean>; onOpen: (line: CopyLine) => void }) {
  const { t } = useApp();
  const closed = COPY_LINES.filter((line) => !open[line]);
  if (closed.length === 0) return null;
  return (
    <div className="flex gap-1">
      {closed.map((line) => (
        <Button key={line} size="sm" variant="ghost" onClick={() => onOpen(line)} data-testid={`send-${line}-open`}>
          {t(line === 'cc' ? 'automation.panel.send.addCc' : 'automation.panel.send.addBcc')}
        </Button>
      ))}
    </div>
  );
}

function CopyLines({ step, set, readOnly, open }: Pick<FormProps, 'step' | 'set' | 'readOnly'> & { open: Record<CopyLine, boolean> }) {
  const { t } = useApp();
  const lines = COPY_LINES.filter((line) => open[line]);
  return (
    <>
      {lines.map((line) => (
        <Field key={line} label={t(line === 'cc' ? 'automation.panel.send.cc' : 'automation.panel.send.bcc')}>
          {(id) => (
            <Input
              id={id}
              autoFocus={listedCopies(step, line).length === 0}
              defaultValue={listedCopies(step, line).join(', ')}
              placeholder={t('automation.panel.send.copiesPlaceholder')}
              readOnly={readOnly}
              data-testid={`send-${line}`}
              onChange={(e) => {
                const entries = copiesTyped(e.target.value);
                set({ [line]: entries.length ? entries : undefined }, true);
              }}
            />
          )}
        </Field>
      ))}
    </>
  );
}

function WhatsAppTemplate({ step, set, readOnly }: Pick<FormProps, 'step' | 'set' | 'readOnly'>) {
  const { t } = useApp();
  const accountId = str(step['channelAccountId']);
  const list = useToolQuery('whatsapp-templates.list', accountId ? { channelAccountId: accountId, status: ['approved'] } : { status: ['approved'] }).data?.templates ?? [];
  const chosen = list.find((x) => x.id === step['templateId']);
  const variables = obj(step['variables']) as Record<string, string>;
  const label = t('automation.panel.send.whatsappTemplate');
  return (
    <>
      <Field label={label}>
        {(id) => (
          <Select
            value={str(step['templateId']) || DEFAULT}
            disabled={readOnly}
            onValueChange={(v) => {
              const template = list.find((x) => x.id === v);
              set({ templateId: v === DEFAULT ? undefined : v, variables: template && template.variables.length ? Object.fromEntries(template.variables.map((x) => [x.name, variables[x.name] ?? ''])) : undefined }, false);
            }}
          >
            <SelectTrigger id={id} aria-label={label} data-testid="send-whatsapp-template">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={DEFAULT}>{t('automation.panel.send.noWhatsappTemplate')}</SelectItem>
              {list.map((x) => (
                <SelectItem key={x.id} value={x.id}>
                  {`${x.name} (${x.language})`}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        )}
      </Field>
      {chosen ? <p className="whitespace-pre-wrap rounded-md bg-surface-subtle p-2 text-small text-text-secondary">{chosen.body}</p> : null}
      {(chosen?.variables ?? Object.keys(variables).map((name) => ({ name }))).map((v) => (
        <TextField
          key={v.name}
          label={t('automation.panel.send.variable', { name: `{{${v.name}}}` })}
          value={variables[v.name] ?? ''}
          readOnly={readOnly}
          onChange={(value, soon) => set({ variables: { ...variables, [v.name]: value } }, soon)}
        />
      ))}
    </>
  );
}

function MediaFileTag({ id, onRemove, readOnly }: { id: string; onRemove: () => void; readOnly: boolean }) {
  const { t } = useApp();
  const file = useToolQuery('media.files.get', { id });
  const name = file.error ? t('automation.panel.send.fileGone') : (file.data?.name ?? '…');
  return readOnly ? <Tag>{name}</Tag> : <Tag removeLabel={t('automation.panel.send.removeFile', { name })} onRemove={onRemove}>{name}</Tag>;
}

function MediaFiles({ ids, onChange, readOnly }: { ids: readonly string[]; onChange: (ids: string[] | undefined) => void; readOnly: boolean }) {
  const { t } = useApp();
  const [picking, setPicking] = useState(false);
  return (
    <Field label={t('automation.panel.send.files')}>
      {() => (
        <div className="flex flex-col gap-1" data-testid="send-files">
          {ids.length ? (
            <div className="flex flex-wrap gap-1">
              {ids.map((id, i) => (
                <MediaFileTag key={`${id}-${i}`} id={id} readOnly={readOnly} onRemove={() => onChange(ids.length > 1 ? ids.filter((_, n) => n !== i) : undefined)} />
              ))}
            </div>
          ) : null}
          {readOnly || ids.length >= MOST_FILES ? null : (
            <Button size="sm" variant="ghost" className="self-start" onClick={() => setPicking(true)} data-testid="send-files-add">
              <Icon icon={Images} size="sm" />
              {t('automation.panel.send.addFiles')}
            </Button>
          )}
          <MediaPicker
            open={picking}
            onOpenChange={setPicking}
            multiple
            onPick={(files) => onChange([...ids, ...files.map((f) => f.id).filter((id) => !ids.includes(id))].slice(0, MOST_FILES))}
          />
        </div>
      )}
    </Field>
  );
}

export function SendForm({ step, definition, set, readOnly }: FormProps) {
  const senders = obj(definition.settings['senders']);
  const defaultName = str(senders['fromName']);
  const defaultEmail = typeof senders['email'] === 'string' ? senders['email'] : '';
  const { t, format } = useApp();
  const channel = str(step['channel']) || 'sms';
  const allAccounts = useToolQuery('channel-accounts.list', {}).data?.channelAccounts;
  const providers = (allAccounts ?? []).filter((a) => a.channel.startsWith('provider:'));
  const unconnected = (c: string) => allAccounts !== undefined && OWN_ACCOUNTS.has(c) && !allAccounts.some((a) => a.channel === c);
  const channels = [...CHANNELS, ...new Set(providers.map((p) => p.channel))];
  if (!channels.includes(channel)) channels.push(channel);
  const email = channel === 'email';
  const whatsapp = channel === 'whatsapp';
  const templated = email && str(step['emailTemplateId']) !== '';
  const [copiesOpen, setCopiesOpen] = useState<Record<CopyLine, boolean>>({ cc: listedCopies(step, 'cc').length > 0, bcc: listedCopies(step, 'bcc').length > 0 });
  const body = str(step['body']);
  const confirm = useConfirm();
  const moveTo = async (next: string) => {
    const change: Record<string, unknown> = { channel: next, channelAccountId: undefined };
    if (next !== 'email') for (const key of EMAIL_ONLY) change[key] = undefined;
    if (next !== 'whatsapp') for (const key of WHATSAPP_ONLY) change[key] = undefined;
    if (!FILE_CHANNELS.has(next)) change['mediaFileIds'] = undefined;
    const lost = Object.keys(change).some((key) => change[key] === undefined && filled(step[key]));
    if (lost && !(await confirm.ask(changeQuestion(definition, t('automation.confirm.channel.title', { channel: channelWords(t, next, providers) }), [], t, format.list)))) return;
    if (next === 'email' && step['subject'] === undefined) change['subject'] = '';
    set(change, false);
  };
  return (
    <>
      {confirm.dialog}
      <Field label={t('automation.panel.send.channel')}>
        {(id) => (
          <Select value={channel} disabled={readOnly} onValueChange={(next) => void moveTo(next)}>
            <SelectTrigger id={id} aria-label={t('automation.panel.send.channel')} data-testid="send-channel">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {channels.map((c) => (
                <SelectItem key={c} value={c}>
                  {unconnected(c) ? t('automation.panel.send.notConnected', { channel: channelWords(t, c, providers) }) : channelWords(t, c, providers)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        )}
      </Field>
      {email ? (
        <>
          <TextField label={t('automation.panel.fromName')} value={str(step['fromName'])} merge={false} {...(defaultName ? { placeholder: defaultName } : {})} readOnly={readOnly} onChange={(fromName, soon) => set({ fromName: fromName === '' ? undefined : fromName }, soon)} />
          <Field label={t('automation.panel.send.fromEmail')}>
            {(id) => (
              <>
                <SenderSelect id={id} value={str(step['from'])} disabled={readOnly} defaultLabel={defaultEmail ? t('automation.panel.send.defaultSenderIs', { address: defaultEmail }) : t('automation.panel.send.defaultSender')} label={t('automation.panel.send.fromEmail')} onChange={(from) => set({ from: from === '' ? undefined : from }, false)} />
                {readOnly ? null : <CopyButtons open={copiesOpen} onOpen={(line) => setCopiesOpen((now) => ({ ...now, [line]: true }))} />}
              </>
            )}
          </Field>
          <CopyLines step={step} set={set} readOnly={readOnly} open={copiesOpen} />
          <TextField label={t('automation.panel.subject')} value={str(step['subject'])} mergeFor="email" write="send-subject-write-ai" place={{ kind: 'email-subject' }} readOnly={readOnly} onChange={(subject, soon) => set({ subject }, soon)} />
          <EmailTemplate value={str(step['emailTemplateId'])} readOnly={readOnly} onChange={(card) => set({ emailTemplateId: card?.id, ...(card ? {} : { previewText: undefined }) }, false)} />
          {templated ? (
            <TextField
              label={t('automation.panel.send.previewText')}
              value={str(step['previewText'])}
              mergeFor="email"
              readOnly={readOnly}
              onChange={(previewText, soon) => set({ previewText: previewText === '' ? undefined : previewText }, soon)}
            />
          ) : null}
        </>
      ) : (
        <AccountSelect channel={channel} value={str(step['channelAccountId'])} readOnly={readOnly} onChange={(id) => set({ channelAccountId: id, ...(whatsapp ? { templateId: undefined, variables: undefined } : {}) }, false)} />
      )}
      {whatsapp ? <WhatsAppTemplate step={step} set={set} readOnly={readOnly} /> : null}
      {templated ? null : (
        <>
          <TextField label={t('automation.panel.message')} value={body} multiline rows={email ? 8 : 4} {...(email ? { mergeFor: 'email' as const } : {})} write="send-write-ai" place={{ kind: email ? 'email-body' : channel === 'sms' ? 'sms' : channel === 'social-comment' ? 'comment-reply' : 'chat' }} readOnly={readOnly} onChange={(next, soon) => set({ body: next }, soon)} />
          <p className="text-caption text-text-muted" data-testid="send-count">
            {t('automation.panel.send.count', { characters: body.length, words: body.trim() === '' ? 0 : body.trim().split(/\s+/).length })}
          </p>
        </>
      )}
      {FILE_CHANNELS.has(channel) ? (
        <MediaFiles ids={Array.isArray(step['mediaFileIds']) ? step['mediaFileIds'].filter((id): id is string => typeof id === 'string') : []} readOnly={readOnly} onChange={(mediaFileIds) => set({ mediaFileIds }, false)} />
      ) : null}
    </>
  );
}
