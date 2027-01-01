// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FieldRow, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { Link, useNavigate } from '@tanstack/react-router';
import { useCallback, useEffect, useRef, useState } from 'react';
import { track } from '../api/analytics.ts';
import { useApi, useNamedToolQuery, useToolQuery } from '../api/api-context.tsx';
import { errorOf } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { contactKind } from '../records/kinds.ts';
import type { RecordRow } from '../records/types.ts';
import { RecordPicker } from '../shared/record-picker.tsx';
import { channelText, CONVERSATION_READS } from './types.ts';
import { numberLabel } from '../messaging/phone/types.ts';
import { EmailFromSelect, useEmailFrom } from './email-from.tsx';
import { EmailField } from '../shared/email-editor/email-field.tsx';
import { addresses, EmailEditor, htmlToSend, prepareEmail, useMadeEmail, type EmailEditorHandle } from './email-editor.tsx';
import { displayPhone } from '@mados/shared/phone';

const EMAIL = 'email';
const AUTOMATIC = 'automatic';

export function NewMessageDialog({ open, contactId, subAccountId, stay = false, onClose }: { open: boolean; contactId: string | null; subAccountId: string; stay?: boolean; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const navigate = useNavigate();
  const accounts = useToolQuery('channel-accounts.list', open ? {} : null);
  const live = (accounts.data?.channelAccounts ?? []).filter((a) => a.status !== 'disconnected' && a.channel !== 'email');
  const first = (c: string) => (c === 'sms' ? 0 : c === EMAIL ? 1 : 2);
  const channels = [...new Set([...live.map((a) => (a.channel === 'mms' ? 'sms' : a.channel)), EMAIL])].sort((a, b) => first(a) - first(b));
  const [to, setTo] = useState<string | null>(contactId);
  const [channel, setChannel] = useState<string | null>(null);
  const [accountId, setAccountId] = useState<string | null>(null);
  const [subject, setSubject] = useState('');
  const [body, setBody] = useState('');
  const [pickedFrom, setFrom] = useState<string | null>(null);
  const emailFrom = useEmailFrom(open);
  const [cc, setCc] = useState('');
  const [bcc, setBcc] = useState('');
  const [editor, setEditor] = useState<EmailEditorHandle | null>(null);
  const [typing, setTyping] = useState(false);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  useEffect(() => setTo(contactId), [contactId]);
  useEffect(() => void (open && prepareEmail()), [open]);

  const contact = useNamedToolQuery<RecordRow>(contactKind.tools.get, open && to ? { id: to } : null);
  const thread = useToolQuery('conversations.list', open && to ? { filter: { contactId: to }, limit: 1 } : null).data?.conversations[0] ?? null;
  const opened = useToolQuery('conversations.get', thread ? { id: thread.id, markRead: false } : null).data;
  const heardOn = new Set(opened?.replies.map((r) => r.channel));
  const from = pickedFrom ?? opened?.senders.find((s) => s.channel === EMAIL)?.from ?? emailFrom.fallback ?? '';
  const holds = (key: string) => {
    const value = contact.data?.[key];
    return typeof value === 'string' && value !== '';
  };
  const reaches = (c: string) => (c === EMAIL ? holds('email') : c === 'sms' || c === 'whatsapp' ? holds('phone') : heardOn.has(c));
  const reachable = to && contact.data ? channels.filter(reaches) : channels.filter((c) => c === EMAIL || c === 'sms' || c === 'whatsapp');
  const unreachable = !!to && contact.data !== undefined && reachable.length === 0;
  const undecided = channel === null && (typing || accounts.loading || (to !== null && to === contactId && contact.loading));
  const chosen = undecided ? '' : (channel ?? reachable[0] ?? EMAIL);
  const email = useMadeEmail(chosen === EMAIL, editor, body, setSubject);
  const { made } = email;
  const written = made !== null || [body, subject, cc, bcc].some((words) => words.trim() !== '');
  useEffect(() => {
    if (channel === null && chosen && written) setChannel(chosen);
  }, [channel, chosen, written]);
  const cannotGet = !!to && contact.data !== undefined && !undecided && !unreachable && !reachable.includes(chosen);
  useEffect(() => {
    if (!typing) return;
    const paused = window.setTimeout(() => setTyping(false), 500);
    return () => window.clearTimeout(paused);
  }, [typing, body]);
  const typedBefore = useRef(false);
  const editorReady = useCallback((ready: EmailEditorHandle | null) => {
    setEditor(ready);
    if (!ready || !typedBefore.current) return;
    requestAnimationFrame(() => {
      if (ready.isDestroyed) return;
      typedBefore.current = false;
      ready.commands.focus('end');
    });
  }, []);
  const noTexting = accounts.data !== undefined && !channels.includes('sms');
  const onChannel = live.filter((a) => a.channel === chosen || (chosen === 'sms' && a.channel === 'mms'));
  const account = chosen === EMAIL ? null : (onChannel.find((a) => a.id === accountId) ?? null);

  const waitingForChannel = undecided || accounts.loading || (to !== null && contact.loading);
  const canSend = !busy && !email.choosing && !!to && !unreachable && !cannotGet && (made !== null || !!body.trim()) && !waitingForChannel && (chosen !== EMAIL || editor !== null);
  const send = async () => {
    if (!canSend || !to) return;
    const html = chosen === EMAIL && !made ? htmlToSend(editor) : '';
    setBusy(true);
    setRefusal(null);
    try {
      const sent = await api.call('conversations.send', {
        contactId: to,
        channel: chosen,
        ...(made ?? { body }),
        ...(account ? { channelAccountId: account.id } : {}),
        ...(chosen === EMAIL && subject.trim() ? { subject: subject.trim() } : {}),
        ...(html ? { html } : {}),
        ...(chosen === EMAIL && emailFrom.choices.some((c) => c.sends && c.address === pickedFrom) ? { from } : {}),
        ...(chosen === EMAIL && addresses(cc).length ? { cc: addresses(cc) } : {}),
        ...(chosen === EMAIL && addresses(bcc).length ? { bcc: addresses(bcc) } : {}),
      });
      api.cache.invalidate(...CONVERSATION_READS);
      if (sent.status !== 'blocked') track('message.sent', { channel: chosen });
      setBody('');
      email.clear();
      setCc('');
      setBcc('');
      setSubject('');
      setChannel(null);
      onClose();
      if (!stay) void navigate({ to: '/s/$subAccountId/conversations/$conversationId', params: { subAccountId, conversationId: sent.conversationId } });
    } catch (error) {
      setRefusal(errorOf(error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <DialogContent title={t('conversations.new.title')} closeLabel={t('shell.close')} data-testid="new-message">
        <div className="flex flex-col gap-3" inert={busy && chosen === EMAIL}>
          <FieldRow label={t('conversations.new.to')} htmlFor="new-message-to">
            <RecordPicker id="new-message-to" kind={contactKind} value={to} onChange={setTo} label={t('conversations.new.to')} />
          </FieldRow>
          <FieldRow label={t('conversations.composer.channel')} htmlFor="new-message-channel">
              <Select
                value={chosen}
                disabled={undecided}
                onValueChange={(next) => {
                  setChannel(next);
                  setAccountId(null);
                }}
              >
                <SelectTrigger id="new-message-channel" className="w-full" data-testid="new-message-channel">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {reachable.map((value) => (
                    <SelectItem key={value} value={value}>
                      {t(channelText(value))}
                    </SelectItem>
                  ))}
                  {chosen && !reachable.includes(chosen) && !(noTexting && chosen === 'sms') ? (
                    <SelectItem value={chosen} disabled>
                      {t(channelText(chosen))}
                    </SelectItem>
                  ) : null}
                  {noTexting ? (
                    <SelectItem value="sms" disabled data-testid="new-message-no-texting">
                      {t('conversations.new.textNeedsNumber', { channel: t(channelText('sms')) })}
                    </SelectItem>
                  ) : null}
                </SelectContent>
              </Select>
              {noTexting ? (
                <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId: api.subAccountId, section: 'phone-numbers' }} className="text-caption text-text-accent hover:underline" data-testid="new-message-get-number">
                  {t('conversations.new.getNumber')}
                </Link>
              ) : null}
            </FieldRow>
            {undecided || chosen === EMAIL ? null : (
              <FieldRow label={t('conversations.composer.from')} htmlFor="new-message-from">
                <Select value={onChannel.length === 0 ? '' : (account?.id ?? AUTOMATIC)} onValueChange={(next) => setAccountId(next === AUTOMATIC ? null : next)} disabled={onChannel.length < 2}>
                  <SelectTrigger id="new-message-from" className="w-full" data-testid="new-message-from">
                    <SelectValue placeholder={t('conversations.composer.noAccount')} />
                  </SelectTrigger>
                  <SelectContent>
                    {onChannel.length === 0 ? null : <SelectItem value={AUTOMATIC}>{t('conversations.new.fromAutomatic')}</SelectItem>}
                    {onChannel.map((a) => (
                      <SelectItem key={a.id} value={a.id}>
                        {a.address ? numberLabel(a.name, displayPhone(a.address), (name) => t('conversations.composer.fromAccount', { name, address: displayPhone(a.address ?? '') })) : a.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
            )}
          {chosen === EMAIL ? (
            <>
              <FieldRow label={t('conversations.composer.emailFrom')} htmlFor="new-message-sender">
                <EmailFromSelect id="new-message-sender" value={from || null} choices={emailFrom.choices} loading={emailFrom.loading} onChange={setFrom} label={t('conversations.composer.emailFrom')} className="w-full disabled:opacity-100" />
              </FieldRow>
              <div className="grid grid-cols-2 gap-3">
                <FieldRow label={t('conversations.composer.cc')} htmlFor="new-message-cc">
                  <Input id="new-message-cc" value={cc} onChange={(e) => setCc(e.target.value)} placeholder={t('conversations.composer.copyPlaceholder')} data-testid="new-message-cc" />
                </FieldRow>
                <FieldRow label={t('conversations.composer.bcc')} htmlFor="new-message-bcc">
                  <Input id="new-message-bcc" value={bcc} onChange={(e) => setBcc(e.target.value)} placeholder={t('conversations.composer.copyPlaceholder')} data-testid="new-message-bcc" />
                </FieldRow>
              </div>
              <FieldRow label={t('conversations.new.subject')} htmlFor="new-message-subject">
                <Input id="new-message-subject" value={subject} onChange={(e) => setSubject(e.target.value)} />
              </FieldRow>
            </>
          ) : null}
          <FieldRow label={t('conversations.new.message')} htmlFor="new-message-body">
            {chosen === EMAIL ? (
              <div className="flex flex-col rounded-md border border-border-control bg-surface">
                <EmailField
                  {...email.field}
                  readOnly={busy}
                  value={{ ...email.value, subject }}
                  label={t('conversations.new.message')}
                  write={
                    <EmailEditor
                      toolbar={{ position: 'top', className: 'border-b border-border px-2 py-1' }}
                      testId="new-message-body"
                      initialText={body}
                      label={t('conversations.new.message')}
                      placeholder=""
                      onChange={setBody}
                      onSend={() => void send()}
                      onReady={editorReady}
                    />
                  }
                />
              </div>
            ) : (
              <Textarea
                id="new-message-body"
                rows={5}
                value={body}
                onChange={(e) => {
                  typedBefore.current = undecided;
                  if (undecided) setTyping(true);
                  setBody(e.target.value);
                }}
                data-testid="new-message-body"
              />
            )}
          </FieldRow>
          {unreachable ? <Notice tone="warning" title={t('conversations.new.noWayTitle')} data-testid="new-message-no-way" /> : null}
          {cannotGet && contact.data ? (
            <Notice
              tone="warning"
              title={t(chosen === EMAIL ? 'conversations.new.noEmail' : holds('phone') || (chosen !== 'sms' && chosen !== 'whatsapp') ? 'conversations.new.notOnChannel' : 'conversations.new.noPhone', { name: contactKind.name(contact.data), channel: t(channelText(chosen)) })}
              data-testid="new-message-cannot-get"
            />
          ) : null}
          {refusal ? <Notice tone="danger" title={t('conversations.send.refused')} description={refusal} data-testid="new-message-refused" /> : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!canSend} onClick={() => void send()} data-testid="new-message-send">
              {t('conversations.new.send')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
