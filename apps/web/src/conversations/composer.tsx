// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Menu, MenuContent, MenuItem, MenuLabel, MenuSeparator, MenuTrigger, Mono, Notice, Popover, PopoverContent, PopoverTrigger, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Tag, Textarea, cn } from '@mados/ui';
import { CalendarClock, FileText, HardDrive, Images, LayoutTemplate, Lock, MessageSquareQuote, MessageSquareText, Paperclip, Plus, Send, Settings2, Smile, Sparkles, CircleDollarSign, MousePointerClick, X } from 'lucide-react';
import { Link, useParams } from '@tanstack/react-router';
import { Fragment, useEffect, useRef, useState, type ChangeEvent, type ClipboardEvent, type DragEvent, type KeyboardEvent, type SyntheticEvent } from 'react';
import { MediaPicker } from '../money/media-picker.tsx';
import type { PickedMedia } from '../shared/media.ts';
import { MergeFieldPicker, UnknownMergeFields, useMergeCheck } from '../shared/merge-fields.tsx';
import { textSegments } from '@mados/shared';
import { track } from '../api/analytics.ts';
import { useApi, useNamedToolQuery, useToolQuery } from '../api/api-context.tsx';
import { ToolCallError, transportError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { fromZonedInput } from '../i18n/format.ts';
import type { MessageKey } from '../i18n/translator.ts';
import { useToast } from '../shell/toasts.tsx';
import { TemplateLibrary } from '../shared/templates/template-library.tsx';
import { PostThumb } from './thread.tsx';
import { useConversationChange } from './change.ts';
import { DIRECT_DAYS, META_COMMENT_CHANNELS, privateRoute } from './private-route.ts';
import { droppedFiles, fileStamp, pastedFiles, type PickedFile } from './pasted-files.ts';
import { channelText, CONVERSATION_READS, type Attachment, type ChannelAccount, type Conversation, type Message, type Snippet, type WhatsAppTemplate } from './types.ts';
import { numberLabel } from '../messaging/phone/types.ts';
import { contactKind } from '../records/kinds.ts';
import type { RecordRow } from '../records/types.ts';
import { channelIcon } from './channel-icon.ts';
import { WalletSendNotice } from './not-sent.tsx';
import { ReconnectLine, channelConnection } from '../shared/reconnect.tsx';
import { DictateButton } from '../shared/ai-box.tsx';
import { EmailFromSelect, useEmailFrom } from './email-from.tsx';
import { WriteWithAi, editorAdapter, textareaAdapter } from '../shared/write-with-ai.tsx';
import { GAP_MARKER, UnfilledGaps } from '../shared/write-with-ai-sources.tsx';
import { addresses, EmailEditor, type EmailEditorHandle } from './email-editor.tsx';
import { displayPhone } from '@mados/shared/phone';

type Mode = 'reply' | 'comment';
const EMAIL = 'email';

const finePointer = (): boolean => window.matchMedia('(pointer: fine)').matches;
const TAP = 'pointer-coarse:size-control';
const TAP_H = 'pointer-coarse:h-control';

const escapeText = (text: string) => text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
const paragraphsOf = (text: string) => text.split('\n').map((line) => `<p>${escapeText(line)}</p>`).join('');


const VIA_COMMENT: Readonly<Record<string, MessageKey>> = {
  facebook: 'conversations.composer.viaComment.facebook',
  instagram: 'conversations.composer.viaComment.instagram',
};

const firstLine = (text: string) => text.trim().split('\n')[0] ?? '';

function replySubject(messages: readonly Message[]): string {
  const last = messages.filter((m) => m.channel === EMAIL && m.kind === 'message' && !m.deletedAt && (m.subject ?? '').trim() !== '').reduce<Message | null>((newest, m) => (newest === null || Date.parse(m.at) >= Date.parse(newest.at) ? m : newest), null);
  const said = last?.subject?.trim() ?? '';
  return said === '' || /^re:/i.test(said) ? said : `Re: ${said}`;
}

const BY_HANDLE: ReadonlySet<string> = new Set(['instagram', 'telegram', 'tiktok']);

function channelsOf(accounts: readonly ChannelAccount[], current: string): string[] {
  const seen = new Set<string>([...accounts.map((a) => a.channel), EMAIL]);
  if (current !== 'social-comment' && current !== 'call') seen.add(current === 'mms' ? 'sms' : current);
  return [...seen];
}


export async function base64Of(blob: Blob): Promise<string> {
  const bytes = new Uint8Array(await blob.arrayBuffer());
  let text = '';
  for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(text);
}

function templateVariables(template: WhatsAppTemplate): string[] {
  if (template.variables.length) return template.variables.map((v) => v.name);
  return [...new Set([...template.body.matchAll(/\{\{\s*([^}\s]+)\s*\}\}/g)].map((m) => m[1] ?? ''))].filter(Boolean);
}

const EMOJI = ['😀', '😊', '🙂', '😉', '😍', '🥰', '😂', '🤣', '😅', '😢', '😮', '🤔', '👍', '👎', '👏', '🙏', '💪', '👋', '🎉', '✅', '❌', '⭐', '❤️', '🔥', '📅', '📞', '📍', '💬', '✨', '🚗', '🏠', '☕'];

function EmojiPicker({ onPick }: { onPick: (emoji: string) => void }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  const pick = (emoji: string) => {
    setOpen(false);
    onPick(emoji);
  };
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.composer.emoji')} title={t('conversations.composer.emoji')} data-testid="emoji-open">
          <Icon icon={Smile} size="sm" />
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="grid w-auto grid-cols-8 gap-0.5 p-2 max-sm:grid-cols-6" aria-label={t('conversations.composer.emoji')} onCloseAutoFocus={(e) => e.preventDefault()}>
        {EMOJI.map((emoji) => (
          <Button key={emoji} size="icon-sm" variant="ghost" className={cn('text-heading', TAP)} aria-label={emoji} onClick={() => pick(emoji)} data-testid="emoji-option">
            {emoji}
          </Button>
        ))}
      </PopoverContent>
    </Popover>
  );
}

function TriggerLinkPicker({ onPick }: { onPick: (link: { name: string; url: string }) => void }) {
  const { t } = useApp();
  const list = useToolQuery('links.list', { kind: 'trigger', limit: 200 });
  if (!list.data) return null;
  const links = (list.data.links ?? []).filter((l) => l.status === 'active');
  return (
    <Menu modal={false}>
      <MenuTrigger asChild>
        <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.composer.triggerLink')} title={t('conversations.composer.triggerLink')} data-testid="trigger-link-open">
          <Icon icon={MousePointerClick} size="sm" />
        </Button>
      </MenuTrigger>
      <MenuContent align="start" className="max-h-80 w-80 overflow-y-auto" onCloseAutoFocus={(e) => e.preventDefault()}>
        {links.length === 0 ? <p className="p-2 text-small text-text-muted">{t('conversations.composer.noTriggerLinks')}</p> : null}
        {links.map((link) => (
          <MenuItem key={link.id} className="flex flex-col items-start gap-0.5" onSelect={() => onPick({ name: link.name, url: link.shortUrl })} data-testid="trigger-link-option">
            <span className="text-body-medium">{link.name}</span>
            <span className="line-clamp-1 text-caption text-text-muted">{link.target}</span>
          </MenuItem>
        ))}
      </MenuContent>
    </Menu>
  );
}

function PaymentLinkPicker({ onPick }: { onPick: (link: { name: string | null; url: string }) => void }) {
  const { t } = useApp();
  const list = useToolQuery('payments.links.list', { limit: 200 });
  if (!list.data) return null;
  const links = (list.data.links ?? []).filter((l) => l.active);
  return (
    <Menu modal={false}>
      <MenuTrigger asChild>
        <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.composer.paymentLink')} title={t('conversations.composer.paymentLink')} data-testid="payment-link-open">
          <Icon icon={CircleDollarSign} size="sm" />
        </Button>
      </MenuTrigger>
      <MenuContent align="start" className="max-h-80 w-80 overflow-y-auto" onCloseAutoFocus={(e) => e.preventDefault()}>
        {links.length === 0 ? <p className="p-2 text-small text-text-muted">{t('conversations.composer.noPaymentLinks')}</p> : null}
        {links.map((link) => (
          <MenuItem key={link.id} className="flex flex-col items-start gap-0.5" onSelect={() => onPick(link)} data-testid="payment-link-option">
            <span className="text-body-medium">{link.name ?? t('conversations.composer.paymentLinkUnnamed')}</span>
            <span className="line-clamp-1 text-caption text-text-muted">{link.url}</span>
          </MenuItem>
        ))}
      </MenuContent>
    </Menu>
  );
}

function SnippetPicker({ onPick }: { onPick: (snippet: Snippet) => void }) {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const [open, setOpen] = useState(false);
  const [browsing, setBrowsing] = useState(false);
  const list = useToolQuery('conversations.snippets.list', open || browsing ? {} : null);
  const [showLoading, setShowLoading] = useState(false);
  useEffect(() => {
    if (!open || !list.loading) return;
    const timer = window.setTimeout(() => setShowLoading(true), 150);
    return () => {
      window.clearTimeout(timer);
      setShowLoading(false);
    };
  }, [open, list.loading]);
  const snippets = list.data?.snippets ?? [];
  return (
    <>
    <Menu modal={false} open={open} onOpenChange={setOpen}>
      <MenuTrigger asChild>
        <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.composer.snippets')} data-testid="snippets-open">
          <Icon icon={MessageSquareQuote} size="sm" />
        </Button>
      </MenuTrigger>
      <MenuContent align="start" className={cn('max-h-80 w-80 overflow-y-auto', list.loading && !showLoading && 'invisible')} onCloseAutoFocus={(e) => e.preventDefault()}>
        {list.loading ? <p role="status" className="p-2 text-small text-text-muted">{t('shared.loading')}</p> : null}
        {list.error ? <p className="p-2 text-small text-danger">{list.error.message}</p> : null}
        {list.data && snippets.length === 0 ? <p className="p-2 text-small text-text-muted">{t('conversations.composer.noSnippetsYet')}</p> : null}
        {[...new Set(snippets.map((snippet) => snippet.folder ?? ''))]
          .sort((a, b) => (a === '' ? -1 : b === '' ? 1 : a.localeCompare(b)))
          .map((folder) => (
            <Fragment key={folder || 'none'}>
              {folder ? <MenuLabel data-testid="snippet-folder">{folder}</MenuLabel> : null}
              {snippets
                .filter((snippet) => (snippet.folder ?? '') === folder)
                .map((snippet) => (
                  <MenuItem key={snippet.id} className="flex flex-col items-start gap-0.5" onSelect={() => onPick(snippet)} data-testid="snippet-option">
                    <span className="text-body-medium">{snippet.name}</span>
                    <span className="line-clamp-1 text-caption text-text-muted">{snippet.body}</span>
                  </MenuItem>
                ))}
            </Fragment>
          ))}
        {snippets.length ? (
          <>
            <MenuSeparator />
            <MenuItem onSelect={() => setBrowsing(true)} data-testid="snippets-browse">
              <Icon icon={LayoutTemplate} size="sm" className="text-text-muted" />
              {t('templates.picker.browse')}
            </MenuItem>
          </>
        ) : null}
        {subAccountId && (list.data || list.error) ? (
          <>
            <MenuSeparator />
            <MenuItem asChild data-testid="snippets-manage">
              <Link to="/s/$subAccountId/conversations/snippets" params={{ subAccountId }}>
                <Icon icon={Settings2} size="sm" className="text-text-muted" />
                {list.data ? t(snippets.length === 0 ? 'conversations.composer.addSnippet' : 'conversations.composer.manageSnippets') : t('settings.section.snippets')}
              </Link>
            </MenuItem>
          </>
        ) : null}
      </MenuContent>
    </Menu>
    <TemplateLibrary
      open={browsing}
      onClose={() => setBrowsing(false)}
      type="snippet"
      chooseLabel={t('conversations.composer.insert')}
      testPrefix="snippet-library"
      onChoose={(card) => {
        setBrowsing(false);
        const picked = snippets.find((snippet) => snippet.id === card.id);
        if (picked) onPick(picked);
      }}
    />
    </>
  );
}

function TemplatePicker({ accountId, onPick }: { accountId: string | null; onPick: (template: WhatsAppTemplate) => void }) {
  const { t } = useApp();
  const toast = useToast();
  const list = useToolQuery('whatsapp-templates.list', accountId ? { channelAccountId: accountId, status: ['approved'] } : null);
  const templates = list.data?.templates ?? [];
  const [browsing, setBrowsing] = useState(false);
  return (
    <>
    <Menu>
      <MenuTrigger asChild>
        <Button size="icon-sm" variant="ghost" className={TAP} disabled={!accountId} aria-label={t('conversations.composer.template')} title={t('conversations.composer.template')} data-testid="templates-open">
          <Icon icon={FileText} size="sm" />
        </Button>
      </MenuTrigger>
      <MenuContent align="start" className="max-h-80 w-80 overflow-y-auto" onCloseAutoFocus={(e) => e.preventDefault()}>
        {list.data && templates.length === 0 ? <p className="p-2 text-small text-text-muted">{t('conversations.composer.noTemplates')}</p> : null}
        {templates.map((template) => (
          <MenuItem key={template.id} className="flex flex-col items-start gap-0.5" onSelect={() => onPick(template)} data-testid="template-option">
            <span className="flex items-center gap-2">
              <Mono className="text-mono-meta">{template.name}</Mono>
              <span className="text-caption text-text-muted">{template.language}</span>
            </span>
            <span className="line-clamp-2 text-caption text-text-muted">{template.body}</span>
          </MenuItem>
        ))}
        <MenuSeparator />
        <MenuItem onSelect={() => setBrowsing(true)} data-testid="templates-browse">
          <Icon icon={LayoutTemplate} size="sm" className="text-text-muted" />
          {t('templates.picker.browse')}
        </MenuItem>
      </MenuContent>
    </Menu>
    <TemplateLibrary
      open={browsing}
      onClose={() => setBrowsing(false)}
      type="whatsapp"
      chooseLabel={t('conversations.composer.templateUse')}
      testPrefix="whatsapp-library"
      onChoose={(card) => {
        setBrowsing(false);
        const picked = templates.find((template) => template.id === card.id);
        if (picked) onPick(picked);
        else toast({ message: t('conversations.composer.templateNotHere', { name: card.name }), tone: 'danger' });
      }}
    />
    </>
  );
}

function ConsentWarning({ contactId, channel }: { contactId: string; channel: string }) {
  const { t } = useApp();
  const consentChannel = channel === 'email' ? 'email' : channel;
  const check = useToolQuery('consent.check', { contactId, channel: consentChannel, purpose: 'informational:conversation' });
  const decision = check.data;
  if (!decision || decision.allowed) return null;
  return (
    <Notice
      tone="warning"
      data-testid="consent-warning"
      title={decision.refusal === 'dnd' ? t('conversations.consent.dnd', { channel: t(channelText(channel)) }) : decision.refusal === 'withdrawn' ? t('conversations.consent.optedOut', { channel: t(channelText(channel)) }) : t('conversations.consent.noDestination', { channel: t(channelText(channel)) })}
      description={[decision.message, decision.fix].filter(Boolean).join(' ')}
    />
  );
}

const NOT_SAID: ReadonlySet<string> = new Set(['scheduled', 'cancelled', 'blocked', 'failed']);

export function Composer({ conversation, replyTo, onReplyDone, onRepliesWanted }: { conversation: Conversation; replyTo: Message | null; onReplyDone: () => void; onRepliesWanted?: (wanted: boolean) => void }) {
  const { t, prefs, format } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const api = useApi();
  const toast = useToast();
  const comment = useConversationChange();
  const catalogue = useToolQuery('channels.list', {});
  const thread = useToolQuery('conversations.messages.list', { conversationId: conversation.id, limit: 200 });
  const nothingSaid = thread.data !== undefined && thread.data.cursor === null && !thread.data.messages.some((m) => m.kind !== 'comment' && !NOT_SAID.has(m.status) && m.body.trim() !== '');
  const accounts = useToolQuery('channel-accounts.list', { includeDisconnected: true });
  const all = accounts.data?.channelAccounts ?? [];
  const lastAccount = all.find((a) => a.id === conversation.channelAccountId) ?? null;

  const [mode, setMode] = useState<Mode>('reply');
  const replyChannel = (c: string) => (c === 'mms' || c === 'call' ? 'sms' : c === 'social-comment' ? 'facebook' : c === 'feedback' ? EMAIL : c);
  const [channel, setChannel] = useState(replyChannel(lastAccount?.channel ?? conversation.channel));
  const [accountId, setAccountId] = useState<string | null>(conversation.channelAccountId);
  const [fromPicked, setFromPicked] = useState(false);
  const [body, setBody] = useState(conversation.draft?.body ?? '');
  const bodyNow = useRef(body);
  bodyNow.current = body;
  const [typedSubject, setSubject] = useState<string | null>(null);
  const subject = typedSubject ?? replySubject(thread.data?.messages ?? []);
  const [pickedFrom, setFrom] = useState<string | null>(null);
  const [copies, setCopies] = useState<{ cc: string | null; bcc: string | null }>({ cc: null, bcc: null });
  const [when, setWhen] = useState('');
  const [answering, setAnswering] = useState<Message | null>(null);
  const [tools, setTools] = useState(false);
  const tool = cn('contents', !tools && 'max-md:pointer-coarse:hidden');
  const placeholder = t('conversations.composer.messagePlaceholder');
  const sendHint = !finePointer() ? undefined : channel === EMAIL ? t('conversations.composer.sendHint.email') : t('conversations.composer.sendHint.enter');
  const [refusal, setRefusal] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [snippet, setSnippet] = useState<Snippet | null>(null);
  const [template, setTemplate] = useState<WhatsAppTemplate | null>(null);
  const [variables, setVariables] = useState<Record<string, string>>({});
  const [files, setFiles] = useState<Attachment[]>([]);
  const [uploads, setUploads] = useState(0);
  const uploading = uploads > 0;
  const [dragging, setDragging] = useState(0);
  const pastedNames = useRef(new Set<string>());
  const [picking, setPicking] = useState(false);
  const fileInput = useRef<HTMLInputElement>(null);
  const area = useRef<HTMLTextAreaElement>(null);
  const merge = useMergeCheck();
  const pendingAt = useRef<string | null>(null);
  const [gapsHeld, setGapsHeld] = useState(false);

  useEffect(() => {
    if (!replyTo) return;
    setMode('reply');
    setAnswering(replyTo);
    setChannel(replyTo.channel);
    setAccountId(replyTo.channelAccountId);
    setTemplate(null);
    onReplyDone();
    area.current?.focus();
  }, [replyTo, onReplyDone]);

  const onChannel = all.filter((a) => a.channel === channel || (channel === 'sms' && a.channel === 'mms'));
  const account = channel === EMAIL ? null : (onChannel.find((a) => a.id === accountId) ?? onChannel.find((a) => a.status !== 'disconnected') ?? onChannel[0] ?? null);
  const contact = useNamedToolQuery<RecordRow>(contactKind.tools.get, { id: conversation.contactId });
  const holds = (key: string) => {
    const value = contact.data?.[key];
    return typeof value === 'string' && value !== '';
  };
  const heardOn = new Set((thread.data?.messages ?? []).filter((m) => m.direction === 'inbound').map((m) => (m.channel === 'mms' ? 'sms' : m.channel)));
  const reachable = channelsOf(all, conversation.channel).filter((c) => c === channel || (c === EMAIL ? holds('email') : c === 'sms' || c === 'whatsapp' ? holds('phone') : heardOn.has(c)));
  const picksChannel = reachable.length > 1;
  const picksAccount = channel !== EMAIL && accounts.data !== undefined && onChannel.length !== 1;
  const accountName = (a: ChannelAccount) =>
    a.address === null || a.channel === 'live-chat' || a.channel === 'facebook'
      ? a.name
      : BY_HANDLE.has(a.channel)
        ? a.address
        : numberLabel(a.name, displayPhone(a.address), (name) => t('conversations.composer.fromAccount', { name, address: displayPhone(a.address ?? '') }));
  const lastHeard = (thread.data?.messages ?? []).filter((m) => m.direction === 'inbound' && m.channelAccountId === (account?.id ?? null)).at(-1) ?? null;
  const onPost = answering !== null || (channel === 'tiktok' && lastHeard?.comment != null);
  const waHours = catalogue.data?.channels.find((c) => c.channel === 'whatsapp')?.replyWindowHours ?? null;
  const waOpenUntil = lastHeard === null ? null : Date.parse(lastHeard.at) + (waHours ?? 0) * 3_600_000;
  const waWindow =
    mode !== 'reply' || channel !== 'whatsapp' || account === null || waHours === null || thread.data === undefined
      ? null
      : waOpenUntil !== null && waOpenUntil > Date.now()
        ? ({ open: true, until: waOpenUntil } as const)
        : lastHeard === null && thread.data.cursor !== null
          ? null
          : ({ open: false, wrote: lastHeard !== null } as const);
  const route = mode === 'reply' && !onPost && META_COMMENT_CHANNELS.has(channel) ? privateRoute(thread.data, account?.id ?? null, Date.now()) : null;
  const viaComment = route?.kind === 'private-reply' ? route.comment : null;
  const closed = route?.kind === 'closed' ? route : null;
  const toComment = onPost || viaComment !== null;
  const held = route?.kind === 'unknown' || closed !== null;
  const repliesWanted = closed !== null;
  useEffect(() => {
    onRepliesWanted?.(repliesWanted);
    return () => onRepliesWanted?.(false);
  }, [onRepliesWanted, repliesWanted]);
  const [counting, setCounting] = useState(body);
  useEffect(() => {
    const timer = setTimeout(() => setCounting(body), 300);
    return () => clearTimeout(timer);
  }, [body]);
  const counted = useToolQuery('conversations.texts.estimate', mode === 'reply' && channel === 'sms' && account && counting && counting === body ? { conversationId: conversation.id, channelAccountId: account.id, body: counting } : null).data;
  const rich = mode === 'reply' && channel === EMAIL && !template;
  const emailFrom = useEmailFrom(thread.data?.messages ?? null, channel === EMAIL);
  const from = pickedFrom ?? emailFrom.fallback ?? '';
  const fromSends = emailFrom.choices.find((c) => c.address === from)?.sends === true;
  const [html, setHtml] = useState('');
  const [emailEditor, setEmailEditor] = useState<EmailEditorHandle | null>(null);
  const waitingForEditor = rich && emailEditor === null;

  const sentText = channel === EMAIL ? `${subject}\n${body}` : body;
  const sending = useRef(false);
  const htmlNow = useRef(html);
  htmlNow.current = html;
  const send = async (scheduledAt: string | null, anyway = false, gapsChecked = anyway) => {
    if (sending.current || (mode === 'reply' && (held || uploading || waitingForEditor))) return;
    sending.current = true;
    setBusy(true);
    try {
      if (mode === 'comment') {
        const added = await comment('conversations.comments.add', { conversationId: conversation.id, body }, t('conversations.comment.added'));
        if (added) setBody((now) => now === body ? '' : now);
        return;
      }
      setRefusal(null);
      if (!gapsChecked && !template && GAP_MARKER.test(sentText)) {
        pendingAt.current = scheduledAt;
        setGapsHeld(true);
        return;
      }
      setGapsHeld(false);
      if (!anyway && !template && (await merge.stops({ texts: [body, ...(channel === EMAIL ? [subject] : [])] }))) {
        pendingAt.current = scheduledAt;
        return;
      }
      merge.clear();
      const usesSnippet = snippet !== null && body === snippet.body;
      const sent = await api.call('conversations.send', {
        conversationId: conversation.id,
        channel,
        ...(account && (channel !== 'sms' || fromPicked) ? { channelAccountId: account.id } : {}),
        ...(template ? { templateId: template.id, variables } : usesSnippet ? { snippetId: snippet.id } : { body }),
        ...(files.length ? { attachmentIds: files.map((f) => f.id) } : {}),
        ...(channel === EMAIL && subject.trim() ? { subject } : {}),
        ...(rich && html ? { html } : {}),
        ...(channel === EMAIL && fromSends ? { from } : {}),
        ...(channel === EMAIL && addresses(copies.cc).length ? { cc: addresses(copies.cc) } : {}),
        ...(channel === EMAIL && addresses(copies.bcc).length ? { bcc: addresses(copies.bcc) } : {}),
        ...(answering ? { reply: 'public', commentId: answering.id } : onPost ? { reply: 'public' } : viaComment ? { reply: 'private', commentId: viaComment.id } : {}),
        ...(scheduledAt ? { scheduledAt } : {}),
      });
      if (bodyNow.current === body && htmlNow.current === html) {
        setBody('');
        setHtml('');
        emailEditor?.commands.clearContent();
      }
      setSubject((now) => (now === typedSubject ? null : now));
      setCopies((now) => now === copies ? { cc: null, bcc: null } : now);
      setWhen((now) => now === when ? '' : now);
      setSnippet((now) => now === snippet ? null : now);
      setTemplate((now) => now === template ? null : now);
      setVariables((now) => now === variables ? {} : now);
      setFiles((now) => now.filter((f) => !files.includes(f)));
      setAnswering((now) => now === answering ? null : now);
      api.cache.invalidate(...CONVERSATION_READS);
      if (sent.status !== 'blocked') track('message.sent', { channel });
    } catch (error) {
      setRefusal(error instanceof ToolCallError ? error.message : String(error));
    } finally {
      sending.current = false;
      setBusy(false);
    }
  };

  const ready = !waitingForEditor && !held && (template ? templateVariables(template).every((v) => variables[v]?.trim()) : waWindow?.open !== false && (body.trim() !== '' || files.length > 0));
  const onKey = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key === 'Escape' && answering && mode === 'reply') {
      event.preventDefault();
      setAnswering(null);
      return;
    }
    const sends = event.key === 'Enter' && !event.nativeEvent.isComposing && (event.metaKey || event.ctrlKey || (!event.shiftKey && !event.altKey && channel !== EMAIL && mode === 'reply' && finePointer()));
    if (sends && (mode === 'reply' ? ready : body.trim() !== '')) {
      event.preventDefault();
      void send(null);
    }
  };

  const lastSaved = useRef(conversation.draft?.body ?? '');
  useEffect(() => {
    if (mode !== 'reply' || body === lastSaved.current) return;
    const timer = window.setTimeout(() => {
      lastSaved.current = body;
      void api.call('conversations.drafts.save', { conversationId: conversation.id, body }).catch(() => undefined);
    }, 1_500);
    return () => window.clearTimeout(timer);
  }, [api, body, conversation.id, mode]);

  const upload = async (blobs: PickedFile[] | Promise<PickedFile[]>) => {
    setRefusal(null);
    setUploads((n) => n + 1);
    try {
      for (const file of await blobs) {
        const added = await api.call('conversations.attachments.upload', {
          conversationId: conversation.id,
          fileName: file.name,
          contentType: file.type || 'application/octet-stream',
          contentBase64: await base64Of(file.blob),
          ...(channel === EMAIL ? {} : { channel }),
        });
        setFiles((now) => [...now, added]);
      }
    } catch (error) {
      setRefusal((error instanceof ToolCallError ? error : transportError(true, error)).message);
    } finally {
      setUploads((n) => n - 1);
    }
  };
  const onFiles = (event: ChangeEvent<HTMLInputElement>) => {
    const chosen = [...(event.target.files ?? [])];
    event.target.value = '';
    void upload(chosen.map((f) => ({ name: f.name, type: f.type, blob: f })));
  };
  const inBox = (event: SyntheticEvent<HTMLElement>) => event.target instanceof Node && event.currentTarget.contains(event.target);
  const onPaste = (event: ClipboardEvent<HTMLDivElement>) => {
    if (!inBox(event)) return;
    const pasted = pastedFiles(event.clipboardData, t('conversations.composer.pastedName', { time: fileStamp(new Date()) }), pastedNames.current);
    if (pasted.length === 0) return;
    for (const file of pasted) pastedNames.current.add(file.name);
    event.preventDefault();
    if (mode === 'comment') toast({ message: t('conversations.composer.commentNoFiles'), tone: 'danger' });
    else void upload(pasted);
  };
  const carriesFiles = (event: DragEvent<HTMLDivElement>) => inBox(event) && event.dataTransfer.types.includes('Files');
  const drop = {
    onDragEnter: (event: DragEvent<HTMLDivElement>) => {
      if (!carriesFiles(event)) return;
      event.preventDefault();
      setDragging((n) => n + 1);
    },
    onDragOver: (event: DragEvent<HTMLDivElement>) => {
      if (!carriesFiles(event)) return;
      event.preventDefault();
      event.dataTransfer.dropEffect = mode === 'reply' ? 'copy' : 'none';
    },
    onDragLeave: (event: DragEvent<HTMLDivElement>) => {
      if (carriesFiles(event)) setDragging((n) => Math.max(0, n - 1));
    },
    onDropCapture: (event: DragEvent<HTMLDivElement>) => {
      if (!carriesFiles(event)) return;
      event.preventDefault();
      setDragging(0);
      const dropped = droppedFiles(event.dataTransfer);
      if (mode === 'reply' && dropped.length) void upload(dropped);
    },
  };
  const fromMedia = (picked: PickedMedia[]) => {
    void upload(
      (async () => {
        const blobs: PickedFile[] = [];
        for (const media of picked) {
          const response = await fetch(media.url);
          if (!response.ok) throw new Error(`Media download failed (HTTP ${response.status})`);
          blobs.push({ name: media.name, type: media.contentType, blob: await response.blob() });
        }
        return blobs;
      })(),
    );
  };
  const insertSnippet = (picked: Snippet) => {
    if (channel === EMAIL && picked.subject && !subject.trim()) setSubject(picked.subject);
    if (rich && emailEditor) {
      const wasEmpty = emailEditor.isEmpty;
      emailEditor.chain().focus().insertContent(paragraphsOf(picked.body)).run();
      setSnippet(wasEmpty ? picked : null);
      return;
    }
    insertField(picked.body);
    setSnippet(body ? null : picked);
  };
  const insertLink = (link: { name: string | null; url: string }) => {
    if (rich && emailEditor) {
      emailEditor.chain().focus().insertContent(`<a href="${escapeText(link.url).replace(/"/g, '&quot;')}">${escapeText(link.name ?? link.url)}</a> `).run();
      return;
    }
    insertField(link.name ? `${link.name}: ${link.url}` : link.url);
  };
  const insertField = (field: string) => {
    if (rich && emailEditor) {
      emailEditor.chain().focus().insertContent(escapeText(field)).run();
      return;
    }
    const el = area.current;
    if (!el) return setBody((previous) => previous + field);
    el.setRangeText(field, el.selectionStart, el.selectionStart, 'end');
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.focus();
  };

  const scheduledAt = when ? fromZonedInput(when, prefs.timeZone) : null;

  return (
    <div className="flex shrink-0 flex-col gap-2 bg-surface px-3 pt-1 pb-3 md:px-6" data-testid="composer">
      {refusal ? <Notice tone="danger" data-testid="send-refused" title={t('conversations.send.refused')} description={refusal} /> : null}
      {gapsHeld && mode === 'reply' && !template && GAP_MARKER.test(sentText) ? (
        <UnfilledGaps
          testId="composer-gaps"
          onFix={() => {
            setGapsHeld(false);
            if (rich) emailEditor?.commands.focus();
            else area.current?.focus();
          }}
          onSendAnyway={() => {
            setGapsHeld(false);
            void send(pendingAt.current, false, true);
          }}
        />
      ) : merge.unknown ? (
        <UnknownMergeFields
          fields={merge.unknown}
          goAhead={t('shared.mergeFields.sendAnyway')}
          onGoAhead={() => {
            merge.clear();
            void send(pendingAt.current, true);
          }}
          onBack={() => {
            merge.clear();
            area.current?.focus();
          }}
        />
      ) : null}
      {mode === 'reply' && account && account.status !== 'healthy' ? <ReconnectLine account={account} subAccountId={subAccountId} /> : null}
      {mode === 'reply' ? <ConsentWarning contactId={conversation.contactId} channel={channel} /> : null}
      {mode === 'reply' ? <WalletSendNotice sends={[{ channel, ...(fromSends ? { from } : {}), byUser: true }]} /> : null}
      <div
        className={cn('flex flex-col rounded-lg border border-border transition-colors focus-within:border-border-strong', mode === 'comment' ? 'bg-warning-soft' : 'bg-surface', mode === 'reply' && dragging > 0 && 'border-accent bg-accent-soft shadow-focus focus-within:border-accent')}
        onPasteCapture={onPaste}
        {...drop}
        data-dropping={mode === 'reply' && dragging > 0 ? true : undefined}
        data-testid="composer-box"
      >
      <div className="flex flex-wrap items-center gap-2 border-b border-border px-2 py-1.5">
        <div role="tablist" aria-label={t('conversations.composer.mode')} className="flex gap-0.5 rounded-md bg-chip p-0.5">
          {(['reply', 'comment'] as const).map((value) => (
            <Button
              key={value}
              role="tab"
              size="sm"
              aria-selected={mode === value}
              variant="ghost"
              className={cn('h-control-sm rounded-sm px-2.5', TAP_H, mode === value && 'bg-surface text-text shadow-xs hover:bg-surface')}
              onClick={() => setMode(value)}
              data-testid={`mode-${value}`}
            >
              <Icon icon={value === 'reply' ? Send : MessageSquareText} size="sm" />
              {t(`conversations.composer.${value}` as MessageKey)}
            </Button>
          ))}
        </div>
        {mode === 'reply' ? (
          <>
            {picksChannel ? (
            <Select
              value={channel}
              onValueChange={(next) => {
                setChannel(next);
                setAccountId(null);
                setAnswering(null);
                setTemplate(null);
              }}
            >
              <SelectTrigger aria-label={t('conversations.composer.channel')} className="h-control-sm w-auto min-w-28 border-transparent bg-transparent px-2 text-control-sm shadow-none hover:bg-hover pointer-coarse:h-control" data-testid="reply-channel">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {reachable.map((value) => (
                  <SelectItem key={value} value={value}>
                    {t(channelText(value))}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            ) : null}
            {picksAccount ? (
              <Select
                value={account?.id ?? ''}
                onValueChange={(next) => {
                  setAccountId(next);
                  setFromPicked(true);
                  setAnswering(null);
                }}
                disabled={onChannel.length === 0}
              >
                <SelectTrigger aria-label={t('conversations.composer.from')} className={cn('h-control-sm w-auto max-w-56 border-transparent bg-transparent px-2 text-control-sm shadow-none hover:bg-hover', TAP_H, onChannel.length === 0 ? 'shrink-0' : 'min-w-0 flex-1')} data-testid="reply-from">
                  <SelectValue placeholder={t('conversations.composer.noAccount')} />
                </SelectTrigger>
                <SelectContent>
                  {onChannel.map((a) => (
                    <SelectItem key={a.id} value={a.id}>
                      {a.status === 'healthy' ? accountName(a) : t('conversations.composer.fromAccountStatus', { name: accountName(a), status: t(`connections.state.${channelConnection(a.status)}` as MessageKey) })}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            ) : account && channel !== EMAIL ? (
              <span className="min-w-0 truncate px-2 text-control-sm text-text-muted max-sm:flex-1 max-sm:basis-0" title={t('conversations.composer.from')} data-testid="reply-from-fixed">
                {accountName(account)}
              </span>
            ) : null}
            {picksChannel ? null : (
              <span className="ms-auto inline-flex items-center pe-1 text-text-muted" title={t(channelText(channel))} data-testid="reply-on" data-channel={channel}>
                <Icon icon={channelIcon(channel)} size="sm" />
                <span className="sr-only">{t(channelText(channel))}</span>
              </span>
            )}
          </>
        ) : null}
      </div>
      {mode === 'reply' && answering ? (
        <div className="flex min-w-0 items-center gap-2 border-b border-border py-1.5 ps-3 pe-2" data-testid="reply-to">
          <span aria-hidden className="w-0.5 self-stretch rounded-full bg-accent" />
          {META_COMMENT_CHANNELS.has(answering.channel) ? <PostThumb message={answering} /> : null}
          <span className="flex min-w-0 flex-1 flex-col" data-testid="reply-to-comment">
            <span className="text-caption-medium text-text-accent">{t('conversations.composer.replyingToComment')}</span>
            <span className="truncate text-small text-text-secondary">{t('conversations.composer.quoted', { comment: firstLine(answering.body) })}</span>
          </span>
          <Button size="icon-sm" variant="ghost" className="shrink-0" aria-label={t('conversations.composer.replyCancel')} title={t('conversations.composer.replyCancel')} onClick={() => setAnswering(null)} data-testid="reply-to-cancel">
            <Icon icon={X} size="sm" />
          </Button>
        </div>
      ) : null}
      {viaComment ? (
        <p className="flex min-w-0 items-center gap-2 border-b border-border px-3 py-1.5 text-small text-text-secondary" data-testid="private-via-comment">
          <Icon icon={Lock} size="sm" className="shrink-0" />
          <span className="min-w-0">{t(VIA_COMMENT[channel] ?? 'conversations.composer.viaComment.facebook')}</span>
        </p>
      ) : null}
      {waWindow && !template ? (
        <p className={cn('flex min-w-0 items-center gap-2 border-b border-border px-3 py-1.5 text-small', waWindow.open ? 'text-text-secondary' : 'text-warning')} role="status" data-testid="whatsapp-window" data-open={waWindow.open}>
          <Icon icon={waWindow.open ? MessageSquareText : LayoutTemplate} size="sm" className="shrink-0" />
          <span className="min-w-0">
            {waWindow.open ? t('conversations.composer.whatsappOpen', { time: format.dateTime(new Date(waWindow.until)) }) : waWindow.wrote ? t('conversations.composer.whatsappClosed', { hours: waHours ?? 24 }) : t('conversations.composer.whatsappNever')}
          </span>
        </p>
      ) : null}
      {closed ? (
        <p className="flex min-w-0 items-center gap-2 border-b border-border px-3 py-1.5 text-small text-warning" role="status" data-testid="private-closed">
          <Icon icon={Lock} size="sm" className="shrink-0" />
          <span className="min-w-0">{closed.wrote ? t('conversations.composer.closed.old', { days: DIRECT_DAYS }) : t('conversations.composer.closed.never')}</span>
        </p>
      ) : null}
      {mode === 'reply' && channel === EMAIL ? (
        <>
          <div className="flex items-center gap-2 border-b border-border px-3 py-1">
            <span className="w-10 shrink-0 text-small text-text-muted">{t('conversations.composer.emailFrom')}</span>
            <EmailFromSelect
              value={from || null}
              choices={emailFrom.choices}
              loading={emailFrom.loading}
              onChange={setFrom}
              label={t('conversations.composer.emailFrom')}
              className="h-control-sm w-auto max-w-80 min-w-0 border-0 bg-transparent px-1 text-control-sm shadow-none disabled:opacity-100 pointer-coarse:h-control"
            />
            <span className="ms-auto flex gap-1">
              {(['cc', 'bcc'] as const).map((line) =>
                copies[line] === null ? (
                  <Button key={line} size="sm" variant="ghost" className={cn('px-2', TAP_H, 'pointer-coarse:min-w-control')} onClick={() => setCopies((now) => ({ ...now, [line]: '' }))} data-testid={`composer-${line}-open`}>
                    {t(`conversations.composer.${line}` as MessageKey)}
                  </Button>
                ) : null,
              )}
            </span>
          </div>
          {(['cc', 'bcc'] as const).map((line) =>
            copies[line] === null ? null : (
              <label key={line} className="flex items-center gap-2 border-b border-border px-3">
                <span className="w-10 shrink-0 text-small text-text-muted">{t(`conversations.composer.${line}` as MessageKey)}</span>
                <Input
                  autoFocus
                  value={copies[line] ?? ''}
                  onChange={(e) => setCopies((now) => ({ ...now, [line]: e.target.value }))}
                  placeholder={t('conversations.composer.copyPlaceholder')}
                  className="rounded-none border-0 bg-transparent px-0 shadow-none focus-visible:shadow-none"
                  data-testid={`composer-${line}`}
                />
              </label>
            ),
          )}
          <Input
            aria-label={t('conversations.composer.subject')}
            placeholder={t('conversations.composer.subject')}
            value={subject}
            onChange={(e) => setSubject(e.target.value)}
            className="rounded-none border-0 border-b border-border bg-transparent shadow-none focus-visible:border-border focus-visible:shadow-none"
          />
        </>
      ) : null}
      {mode === 'reply' && template ? (
        <div className="m-2 flex flex-col gap-2 rounded-md border border-border bg-surface-subtle p-3" data-testid="template-chosen">
          <div className="flex items-center justify-between gap-2">
            <span className="flex items-center gap-2 text-small">
              <Icon icon={FileText} size="sm" />
              <Mono className="text-mono-meta">{template.name}</Mono>
            </span>
            <Button size="sm" variant="ghost" className={TAP_H} onClick={() => setTemplate(null)}>
              {t('conversations.composer.templateClear')}
            </Button>
          </div>
          <p className="whitespace-pre-wrap text-message text-text">{template.body}</p>
          {templateVariables(template).map((name) => (
            <label key={name} className="flex items-center gap-2 text-small text-text-secondary">
              <Mono className="w-24 shrink-0 text-mono-meta">{`{{${name}}}`}</Mono>
              <Input value={variables[name] ?? ''} onChange={(e) => setVariables({ ...variables, [name]: e.target.value })} aria-label={t('conversations.composer.variable', { name })} />
            </label>
          ))}
        </div>
      ) : null}
      {files.length ? (
        <div className="flex flex-wrap gap-1 px-3 pt-2 pointer-coarse:gap-2 pointer-coarse:pt-2.5 pointer-coarse:pb-3" aria-label={t('conversations.composer.attachments')} data-testid="attachments">
          {files.map((file) => (
            <Tag key={file.id} removeLabel={t('conversations.composer.removeFile', { name: file.fileName })} onRemove={() => setFiles((now) => now.filter((f) => f.id !== file.id))}>
              {file.blocked ? t('conversations.attachment.blocked', { name: file.fileName }) : file.fileName}
            </Tag>
          ))}
        </div>
      ) : null}
      {mode === 'reply' && conversation.draft?.suggested && body === conversation.draft.body ? (
        <span className="flex items-center gap-1.5 px-3 pt-2 text-caption-medium text-text-accent" data-testid="suggested-reply">
          <Icon icon={Sparkles} size="sm" />
          {t('conversations.composer.suggested')}
        </span>
      ) : null}
      {rich ? (
        <EmailEditor
          toolbar={{ position: 'bottom', className: cn('border-t border-border px-2 py-1', !tools && 'max-md:pointer-coarse:hidden') }}
          initialText={body}
          label={t('conversations.composer.replyLabel')}
          placeholder={placeholder}
          onChange={(nextHtml, text) => {
            setHtml(nextHtml);
            setBody(text);
          }}
          onSend={() => {
            if (ready) void send(null);
          }}
          onReady={setEmailEditor}
        />
      ) : template && mode === 'reply' ? null : (
      <Textarea
        aria-label={mode === 'reply' ? t('conversations.composer.replyLabel') : t('conversations.composer.commentLabel')}
        placeholder={mode === 'reply' ? placeholder : t('conversations.composer.commentPlaceholder')}
        value={body}
        onChange={(e) => setBody(e.target.value)}
        onKeyDown={onKey}
        className="min-h-16 resize-none rounded-none border-0 bg-transparent text-message shadow-none focus-visible:shadow-none"
        ref={area}
        data-testid="composer-body"
      />
      )}
      <MediaPicker open={picking} onOpenChange={setPicking} onPick={fromMedia} multiple />
      <div className="flex flex-wrap items-center justify-end gap-2 border-t border-border px-2 py-1.5" inert={waitingForEditor}>
        {mode === 'reply' ? (
          <div className={cn('me-auto flex min-w-0 flex-wrap items-center gap-0.5', !tools && 'max-md:pointer-coarse:flex-1 max-md:pointer-coarse:flex-nowrap')}>
            <Button
              size="icon-sm"
              variant={tools ? 'secondary' : 'ghost'}
              className={cn(TAP, 'hidden max-md:pointer-coarse:inline-flex')}
              aria-label={t('conversations.composer.tools')}
              aria-expanded={tools}
              onClick={() => setTools((open) => !open)}
              data-testid="composer-tools"
            >
              <Icon icon={Plus} size="sm" className={cn('transition-transform', tools && 'rotate-45')} />
            </Button>
            <span className={tool}>
              <SnippetPicker onPick={insertSnippet} />
            </span>
            {template ? null : (
              <span className={tool}>
                <MergeFieldPicker compact onPick={insertField} />
              </span>
            )}
            {template ? null : (
              <span className={tool}>
                <EmojiPicker onPick={insertField} />
              </span>
            )}
            {template ? null : (
              <span className={tool}>
                <WriteWithAi
                  compact
                  adapter={
                    rich
                      ? editorAdapter(() => emailEditor)
                      : textareaAdapter(
                          () => area.current,
                          () => bodyNow.current,
                          (next) => {
                            bodyNow.current = next;
                            setBody(next);
                          },
                        )
                  }
                  context={{ conversationId: conversation.id, recordId: conversation.contactId }}
                  nothingSaid={nothingSaid}
                  place={{ kind: channel === EMAIL ? 'email-body' : channel === 'sms' ? 'sms' : toComment ? 'comment-reply' : 'chat' }}
                  testId="composer-write-ai"
                />
              </span>
            )}
            {template || toComment ? null : (
              <span className={tool}>
                <PaymentLinkPicker onPick={insertLink} />
              </span>
            )}
            {template || toComment ? null : (
              <span className={tool}>
                <TriggerLinkPicker onPick={insertLink} />
              </span>
            )}
            <Menu>
              <MenuTrigger asChild>
                <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.composer.attach')} disabled={uploading} data-testid="attach-open">
                  <Icon icon={Paperclip} size="sm" />
                </Button>
              </MenuTrigger>
              <MenuContent align="start">
                <MenuItem onSelect={() => fileInput.current?.click()} data-testid="attach-computer">
                  <Icon icon={HardDrive} size="sm" />
                  {t('conversations.composer.fromComputer')}
                </MenuItem>
                <MenuItem onSelect={() => setPicking(true)} data-testid="attach-media">
                  <Icon icon={Images} size="sm" />
                  {t('conversations.composer.fromMedia')}
                </MenuItem>
              </MenuContent>
            </Menu>
            <input ref={fileInput} type="file" multiple hidden onChange={onFiles} data-testid="attach-input" />
            {channel !== 'email' ? (
              <span className={tool}>
                <DictateButton
                  testId="composer-dictate"
                  read={() => bodyNow.current}
                  field={() => area.current}
                  write={(next) => {
                    bodyNow.current = next;
                    setBody(next);
                  }}
                  onProblem={(message) => toast({ message, tone: 'danger' })}
                />
              </span>
            ) : null}
            {channel === 'whatsapp' ? (
              <span className={tool}>
                <TemplatePicker
                  accountId={account?.id ?? null}
                  onPick={(picked) => {
                    setTemplate(picked);
                    setVariables({});
                  }}
                />
              </span>
            ) : null}
            {channel === 'sms' && body ? (
              <Mono className="min-w-0 ps-1 text-mono-meta text-text-muted max-md:pointer-coarse:break-words" data-testid="sms-segments">
                {t('conversations.composer.length', { characters: t('conversations.composer.characters', { count: counted?.characters ?? body.length }), segments: t('conversations.composer.segments', { count: counted?.segments ?? textSegments(body).segments }) })}
              </Mono>
            ) : null}
          </div>
        ) : null}
        {mode === 'reply' ? (
          <Popover>
            <PopoverTrigger asChild>
              <Button variant="ghost" size="icon-sm" className={TAP} disabled={!ready} aria-label={t('conversations.schedule.button')} title={t('conversations.schedule.button')} data-testid="schedule-open">
                <Icon icon={CalendarClock} size="sm" />
              </Button>
            </PopoverTrigger>
            <PopoverContent className="flex w-72 flex-col gap-2" aria-label={t('conversations.schedule.button')}>
              <label className="flex flex-col gap-1 text-small text-text-secondary">
                {t('conversations.schedule.when', { zone: prefs.timeZone })}
                <Input type="datetime-local" value={when} onChange={(e) => setWhen(e.target.value)} data-testid="schedule-at" />
              </label>
              <Button variant="primary" size="sm" className={TAP_H} disabled={!scheduledAt || busy || held || waitingForEditor} onClick={() => void send(scheduledAt)} data-testid="schedule-send">
                {t('conversations.schedule.send')}
              </Button>
            </PopoverContent>
          </Popover>
        ) : null}
        <Button variant="primary" size="sm" className={TAP_H} disabled={(mode === 'reply' ? !ready : !body.trim()) || busy || uploading} title={mode === 'reply' ? sendHint : undefined} onClick={() => void send(null)} data-testid="composer-send">
          <Icon icon={mode === 'reply' ? Send : MessageSquareText} size="sm" />
          {mode === 'reply' ? t(onPost ? 'conversations.composer.sendOnPost' : 'conversations.composer.send') : t('conversations.composer.addComment')}
        </Button>
      </div>
      </div>
    </div>
  );
}
