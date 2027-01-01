// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Button, Icon, Input, Menu, MenuContent, MenuItem, MenuLabel, MenuSeparator, MenuTrigger, Mono, Notice, Popover, PopoverAnchor, PopoverContent, PopoverTrigger, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Tag, Textarea, cn } from '@mados/ui';
import { CalendarClock, FileText, HardDrive, Images, LayoutTemplate, Lock, MessageSquareQuote, MessageSquareText, Paperclip, Plus, Send, Settings2, Smile, Sparkles, MousePointerClick, X } from 'lucide-react';
import { Link, useNavigate, useParams } from '@tanstack/react-router';
import { Fragment, useCallback, useEffect, useId, useRef, useState, useSyncExternalStore, type ChangeEvent, type ClipboardEvent, type DragEvent, type KeyboardEvent, type SyntheticEvent } from 'react';
import { DateTimeInput } from '../shared/date-input.tsx';
import { MediaPicker } from '../money/media-picker.tsx';
import type { PickedMedia } from '../shared/media.ts';
import { MergeFieldPicker, UnknownMergeFields, useMergeCheck } from '../shared/merge-fields.tsx';
import { textSegments } from '@mados/shared';
import { track } from '../api/analytics.ts';
import { useApi, useNamedToolQuery, useToolQuery } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import { ToolCallError, transportError, errorOf, mayHaveGone, newOperationId } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { useToast } from '../shell/toasts.tsx';
import { usePeople, type Person } from '../shared/people.tsx';
import { TemplateLibrary } from '../shared/templates/template-library.tsx';
import { PostThumb } from './thread.tsx';
import { useConversationChange } from './change.ts';
import { droppedFiles, fileStamp, pastedFiles, type PickedFile } from './pasted-files.ts';
import { useThread } from './thread-read.ts';
import { channelText, CONVERSATION_READS, EMOJI, META_COMMENT_CHANNELS, type Attachment, type ChannelAccount, type Message, type OpenedConversation, type Snippet, type WhatsAppTemplate } from './types.ts';
import { numberLabel } from '../messaging/phone/types.ts';
import { contactKind } from '../records/kinds.ts';
import type { RecordRow } from '../records/types.ts';
import { channelIcon } from './channel-icon.ts';
import { WalletSendNotice } from './not-sent.tsx';
import { ReconnectLine, channelConnection } from '../shared/reconnect.tsx';
import { DictateButton } from '../shared/ai-box.tsx';
import { EmailFromSelect, useEmailFrom } from './email-from.tsx';
import { PaymentLinkPicker } from './payment-link.tsx';
import { WriteWithAi, editorAdapter, textareaAdapter } from '../shared/write-with-ai.tsx';
import { GAP_MARKER, UnfilledGaps } from '../shared/write-with-ai-sources.tsx';
import { EmailField } from '../shared/email-editor/email-field.tsx';
import { addresses, EmailEditor, escapeText, htmlToSend, paragraphsOf, useMadeEmail, type EmailEditorHandle, type Made } from './email-editor.tsx';
import { displayPhone } from '@mados/shared/phone';
import { ListedPicker, TRIGGER_LINKS } from '../shared/listed-picker.tsx';

type Mode = 'reply' | 'comment';
const EMAIL = 'email';

const finePointer = (): boolean => window.matchMedia('(pointer: fine)').matches;
const TAP = 'pointer-coarse:size-control';
const TAP_H = 'pointer-coarse:h-control';

const VIA_COMMENT: Readonly<Record<string, MessageKey>> = {
  facebook: 'conversations.composer.viaComment.facebook',
  instagram: 'conversations.composer.viaComment.instagram',
};

const firstLine = (text: string) => text.trim().split('\n')[0] ?? '';

function mentionAt(area: HTMLTextAreaElement): { at: number; query: string } | null {
  if (area.selectionStart !== area.selectionEnd) return null;
  const found = /(?:^|[\s(])@([^@\n]*)$/.exec(area.value.slice(0, area.selectionStart));
  return found ? { at: area.selectionStart - (found[1] ?? '').length - 1, query: (found[1] ?? '').toLocaleLowerCase() } : null;
}

function mentionedIn(body: string, people: readonly Person[], picked: ReadonlySet<string>): Person[] {
  const named = people.filter((p) => body.split(`@${p.name}`).slice(1).some((after) => !/^[\p{L}\p{N}]/u.test(after)));
  return named.filter((p) => picked.has(p.id) || !named.some((other) => other.name === p.name && picked.has(other.id)));
}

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
  const list = useToolQuery('links.list', { limit: 200, kind: 'trigger' });
  if (!list.data) return null;
  return (
    <ListedPicker
      of={TRIGGER_LINKS}
      value={null}
      onChange={(_, link) => (link ? onPick({ name: link.name, url: link.shortUrl }) : undefined)}
      label={t('conversations.composer.triggerLink')}
      empty={t('conversations.composer.noTriggerLinks')}
      hint={(link) => link.target}
      only={(link) => link.status === 'active'}
      testId="trigger-link"
      trigger={
        <Button size="icon-sm" variant="ghost" className={TAP} aria-label={t('conversations.composer.triggerLink')} title={t('conversations.composer.triggerLink')} data-testid="trigger-link-open">
          <Icon icon={MousePointerClick} size="sm" />
        </Button>
      }
    />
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

const HOUR = 3_600_000;
const NOT_SAID: ReadonlySet<string> = new Set(['scheduled', 'cancelled', 'blocked', 'failed', 'undelivered']);

type KeptSend = { input: ToolInput<'conversations.send'>; operationId: string; conversation: OpenedConversation; words: string; made: Made | null; after: string; by: object | null; arrived?: true };
const keptSends = new Map<string, KeptSend>();
const keptWatchers = new Set<() => void>();
const watchKept = (watcher: () => void) => {
  keptWatchers.add(watcher);
  return () => void keptWatchers.delete(watcher);
};
const keepSend = (key: string, send: KeptSend | null) => {
  if (send) keptSends.set(key, send);
  else keptSends.delete(key);
  for (const watcher of keptWatchers) watcher();
};
const newDraft = (ids: string[]) => [crypto.randomUUID(), ...ids].slice(0, 50);

let lastAnswered = '';
const answered = (id: string) => {
  if (id > lastAnswered) lastAnswered = id;
};

export function Composer({ conversation: opened, replyTo, onReplyDone, onRepliesWanted }: { conversation: OpenedConversation; replyTo: Message | null; onReplyDone: () => void; onRepliesWanted?: (wanted: boolean) => void }) {
  const api = useApi();
  const sending = useRef(false);
  const keptKey = `${api.session.userId}:${opened.id}`;
  const kept = useSyncExternalStore(watchKept, () => keptSends.get(keptKey));
  const unclear = kept && !kept.arrived && kept.by !== sending ? kept : null;
  const conversation = unclear?.conversation ?? opened;
  const { t, prefs, format } = useApp();
  const { subAccountId, conversationId } = useParams({ strict: false });
  const navigate = useNavigate();
  const toast = useToast();
  const comment = useConversationChange();
  const thread = useThread(conversation.id);
  const nothingSaid = thread.loaded && thread.cursor === null && !thread.rows.some((m) => m.kind !== 'comment' && !NOT_SAID.has(m.status) && m.body.trim() !== '');
  const accounts = useToolQuery('channel-accounts.list', { includeDisconnected: true });
  const all = accounts.data?.channelAccounts ?? [];

  const [mode, setMode] = useState<Mode>('reply');
  const locked = unclear !== null && mode === 'reply';
  const draft = opened.draft?.body ?? '';
  const [start] = useState(() => {
    const id = opened.draft?.id;
    const ids = [id ?? crypto.randomUUID()];
    const taken = kept && (id && kept.input.draftIds ? kept.input.draftIds.includes(id) : unclear ? kept.words.startsWith(draft) : kept.words === draft);
    if (!taken) return { words: draft, ids, addresses: opened.draftAddresses };
    return unclear ? { words: unclear.words, ids: unclear.input.draftIds ?? ids, addresses: null } : { words: '', ids: newDraft(ids), addresses: null };
  });
  const drafted = start.addresses;
  const draftSender = opened.senders.find((s) => s.channel === drafted?.channel);
  const startChannel = draftSender?.channel ?? opened.answerChannel ?? EMAIL;
  const startTo = drafted?.to ?? (drafted?.gone && draftSender?.to[0] !== 'hidden' ? (drafted.channel === EMAIL ? '@' : '+') : null);
  const [channel, setChannel] = useState(unclear?.input.channel ?? startChannel);
  const [accountId, setAccountId] = useState<string | null>(unclear?.input.channelAccountId ?? null);
  const [reply, setReply] = useState(start.words);
  const [note, setNote] = useState('');
  const [body, setBody] = mode === 'reply' ? [reply, setReply] : [note, setNote];
  const replyNow = useRef(reply);
  replyNow.current = reply;
  const [typedSubject, setSubject] = useState<string | null>(unclear?.input.channel === EMAIL ? (unclear.input.subject ?? '') : null);
  const [pickedFrom, setFrom] = useState<string | null>(unclear?.input.from ?? null);
  const [pickedTo, setTo] = useState<string | null>(unclear ? (unclear.input.to ?? null) : startTo);
  const [copies, setCopies] = useState<{ cc: string | null; bcc: string | null }>({ cc: unclear?.input.cc?.join(', ') ?? null, bcc: unclear?.input.bcc?.join(', ') ?? null });
  const [when, setWhen] = useState<string | null>(null);
  const [answering, setAnswering] = useState<Message | null>(null);
  const [tools, setTools] = useState(false);
  const tool = cn('contents', !tools && 'max-md:pointer-coarse:hidden');
  const placeholder = t('conversations.composer.messagePlaceholder');
  const sendHint = !finePointer() ? undefined : channel === EMAIL ? t('conversations.composer.sendHint.email') : t('conversations.composer.sendHint.enter');
  const [refusal, setRefusal] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const emailing = channel === EMAIL && (busy || unclear !== null);
  const held = mode === 'reply' && (emailing || locked);
  const [sent, setSent] = useState(0);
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
  const noteArea = useRef<HTMLTextAreaElement>(null);
  const { people } = usePeople(mode === 'comment' ? 'active' : 'none');
  const colleagues = people.filter((p) => p.id !== api.session.userId && p.name !== '');
  const [mention, setMention] = useState<{ at: number; query: string } | null>(null);
  const [mentionOn, setMentionOn] = useState(0);
  const mentioned = useRef(new Set<string>());
  const mentionList = useId();
  const offered = mode === 'comment' && mention ? colleagues.filter((p) => ` ${p.name.toLocaleLowerCase()}`.includes(` ${mention.query}`)) : [];
  const offeredOn = offered[Math.min(mentionOn, offered.length - 1)];
  const trackMention = (el: HTMLTextAreaElement) => {
    const typed = mode === 'comment' ? mentionAt(el) : null;
    const next = typed && colleagues.some((p) => mentioned.current.has(p.id) && typed.query.startsWith(`${p.name.toLocaleLowerCase()} `)) ? null : typed;
    if (next?.at === mention?.at && next?.query === mention?.query) return;
    setMention(next);
    setMentionOn(0);
  };
  const pickMention = (person: Person) => {
    const el = noteArea.current;
    if (!el || !mention) return;
    mentioned.current.add(person.id);
    el.setRangeText(`@${person.name} `, mention.at, el.selectionStart, 'end');
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.focus();
    setMention(null);
  };
  const merge = useMergeCheck();
  const pendingAt = useRef<string | null>(null);
  const [gapsHeld, setGapsHeld] = useState(false);

  useEffect(() => {
    if (!replyTo || emailing) return;
    setMode('reply');
    if (keptSends.get(keptKey)?.by !== sending) keepSend(keptKey, null);
    setAnswering(replyTo);
    setChannel(replyTo.channel);
    setAccountId(replyTo.channelAccountId);
    setTemplate(null);
    onReplyDone();
    requestAnimationFrame(() => area.current?.focus());
  }, [replyTo, onReplyDone, keptKey, emailing]);

  const sender = conversation.senders.find((s) => s.channel === channel);
  const onChannel = all.filter((a) => a.channel === channel || (channel === 'sms' && a.channel === 'mms'));
  const account = channel === EMAIL ? null : (onChannel.find((a) => a.id === (accountId ?? sender?.channelAccountId)) ?? null);
  const contact = useNamedToolQuery<RecordRow>(contactKind.tools.get, { id: conversation.contactId });
  const holds = (key: string) => {
    const value = contact.data?.[key];
    return typeof value === 'string' && value !== '';
  };
  const texts = (c: string) => holds('phone') || conversation.senders.some((s) => s.channel === c && s.to.length > 0);
  const heardOn = new Set(conversation.replies.map((r) => r.channel));
  const reachable = channelsOf(all, conversation.channel).filter((c) => c === channel || (c === EMAIL ? holds('email') : c === 'sms' || c === 'whatsapp' ? texts(c) : heardOn.has(c)));
  const picksChannel = reachable.length > 1;
  const picksAccount = channel !== EMAIL && accounts.data !== undefined && onChannel.length !== 1;
  const accountName = (a: ChannelAccount) =>
    a.address === null || a.channel === 'live-chat' || a.channel === 'facebook'
      ? a.name
      : BY_HANDLE.has(a.channel)
        ? a.address
        : numberLabel(a.name, displayPhone(a.address), (name) => t('conversations.composer.fromAccount', { name, address: displayPhone(a.address ?? '') }));
  const heard = thread.rows.filter((m) => m.direction === 'inbound' && m.channelAccountId === (account?.id ?? null));
  const onPost = answering !== null || (channel === 'tiktok' && heard.at(-1)?.comment != null);
  const wrote = conversation.replies.find((r) => r.channelAccountId === account?.id);
  const open = wrote?.wroteAt != null && (wrote.openUntil === null || Date.parse(wrote.openUntil) >= Date.now());
  const windowHours = wrote?.wroteAt && wrote.openUntil ? (Date.parse(wrote.openUntil) - Date.parse(wrote.wroteAt)) / HOUR : null;
  const waWindow = mode === 'reply' && channel === 'whatsapp' && account !== null;
  const lapsed = mode === 'reply' && !onPost && (META_COMMENT_CHANNELS.has(channel) || (channel === 'tiktok' && windowHours !== null)) && wrote !== undefined && !open;
  const viaComment = lapsed ? wrote.privateReplyTo : null;
  const noNumber = mode === 'reply' && channel === 'sms' && !texts('sms') && heard.at(-1)?.from?.startsWith('+') === false;
  const closed = noNumber || (lapsed && viaComment === null);
  const toComment = onPost || viaComment !== null;
  const repliesWanted = closed && heard.some((m) => m.comment !== null);
  useEffect(() => {
    onRepliesWanted?.(repliesWanted);
    return () => onRepliesWanted?.(false);
  }, [onRepliesWanted, repliesWanted]);
  const [counting, setCounting] = useState(body);
  useEffect(() => {
    const timer = setTimeout(() => setCounting(body), 300);
    return () => clearTimeout(timer);
  }, [body]);
  const rich = mode === 'reply' && channel === EMAIL && !template;
  const emailFrom = useEmailFrom(channel === EMAIL);
  const from = pickedFrom ?? sender?.from ?? '';
  const fromSends = emailFrom.choices.find((c) => c.address === from)?.sends === true;
  const fits = (address: string) => (channel === EMAIL ? address.includes('@') : (channel === 'sms' || channel === 'whatsapp') && address.startsWith('+'));
  const goesTo = (sender?.to ?? []).filter(fits);
  const [begunFor, setBegunFor] = useState<{ on: string; to: string } | null>(null);
  const picked = pickedTo !== null && fits(pickedTo) ? pickedTo : null;
  const wantedTo = picked ?? (begunFor?.on === channel ? begunFor.to : null);
  const chosenTo = goesTo.find((a) => a.toLowerCase() === wantedTo?.toLowerCase());
  const asksTo = wantedTo !== null && !chosenTo && (picked !== null || sender?.to[0] !== 'hidden');
  const to = asksTo ? undefined : (chosenTo ?? goesTo[0]);
  const counted = useToolQuery('conversations.texts.estimate', mode === 'reply' && channel === 'sms' && account && counting && counting === body ? { conversationId: conversation.id, channelAccountId: account.id, body: counting, ...(to ? { to } : {}) } : null).data;
  const [emailEditor, setEmailEditor] = useState<EmailEditorHandle | null>(null);
  const editorNow = useRef(emailEditor);
  editorNow.current = emailEditor;
  const editorReady = useCallback((editor: EmailEditorHandle | null) => {
    editorNow.current = editor;
    const again = keptSends.get(keptKey);
    if (again && !again.arrived && !again.made && again.input.html && replyNow.current === again.words) editor?.commands.setContent(again.input.html, { emitUpdate: false });
    setEmailEditor(editor);
  }, [keptKey]);
  const email = useMadeEmail(channel === EMAIL, emailEditor, reply, setSubject, unclear?.made);
  const { made, byHand } = email;
  const newest = thread.rows.reduce<string | null>((last, { id }) => (last && last > id ? last : id), null);
  const [seen, setSeen] = useState<string | null>(unclear?.input.lastMessageId ?? opened.draft?.lastMessageId ?? null);
  const [refused, setRefused] = useState<string | null>(null);
  const begun = reply !== '' || made !== null || Boolean(typedSubject?.trim()) || files.length > 0 || uploading || template !== null;
  useEffect(() => {
    if (begun) return setSeen((now) => (now === null || now === refused ? newest : now));
    setSeen(null);
  }, [begun, newest, refused]);
  const firstTo = goesTo[0];
  useEffect(() => {
    if (!begun) {
      setBegunFor(null);
      setTo((now) => (now === startTo ? null : now));
    } else if (firstTo) setBegunFor((now) => (now?.on === channel ? now : { on: channel, to: firstTo }));
  }, [begun, channel, firstTo, startTo]);
  const someoneElse = thread.rows.find((m) => m.otherAddress && m.otherAddress === to)?.otherAddress ?? null;
  const subject = typedSubject ?? replySubject(thread.rows.filter((m) => (m.otherAddress ?? null) === someoneElse));
  const namesTo = picked !== null && chosenTo !== undefined;
  const showsTo = asksTo || goesTo.length > 1 || (channel === EMAIL && to !== undefined && contact.data !== undefined && !holds('email'));
  const toRow = showsTo ? (
    <div className="flex items-center gap-2 border-b border-border px-3 py-1">
      <span className="w-10 shrink-0 text-small text-text-muted">{t('conversations.composer.emailTo')}</span>
      <Select value={to ?? ''} disabled={!asksTo && goesTo.length < 2} onValueChange={setTo}>
        <SelectTrigger
          aria-label={t('conversations.composer.emailTo')}
          className="h-control-sm w-auto max-w-80 min-w-0 border-0 bg-transparent px-1 text-control-sm shadow-none disabled:opacity-100 pointer-coarse:h-control"
          data-testid="composer-to"
        >
          <SelectValue placeholder={t('automation.panel.choose')} />
        </SelectTrigger>
        <SelectContent>
          {goesTo.map((address) => (
            <SelectItem key={address} value={address}>
              {channel === EMAIL ? address : displayPhone(address)}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  ) : channel !== EMAIL && sender?.to[0] === 'hidden' ? (
    <p className="flex items-center gap-2 border-b border-border px-3 py-1.5 text-small" data-testid="composer-to-hidden">
      <span className="w-10 shrink-0 text-text-muted">{t('conversations.composer.emailTo')}</span>
      <span className="min-w-0 text-text-secondary">{t('conversations.composer.toHidden')}</span>
    </p>
  ) : null;
  const waitingForEditor = rich && emailEditor === null;

  const sentText = channel === EMAIL ? `${subject}\n${body}` : body;
  const send = async (scheduledAt: string | null, anyway = false, gapsChecked = anyway, arrived?: Message) => {
    if (sending.current || (mode === 'reply' && !unclear && (closed || uploading || waitingForEditor || email.choosing || asksTo || !thread.loaded))) return;
    sending.current = true;
    const html = made ? '' : htmlToSend(editorNow.current);
    const typing = editorNow.current?.isFocused;
    const byTemplate = made !== null && 'emailTemplateId' in made;
    const words = unclear ? unclear.words : byTemplate ? '' : body;
    const ids = draftIds.current;
    if (!unclear && mode === 'reply') still.current = words;
    let input = unclear?.input;
    const operationId = unclear?.operationId ?? newOperationId();
    const after = newest !== null && newest > lastAnswered ? newest : lastAnswered;
    const settle = (next: KeptSend | null) => {
      if (keptSends.get(keptKey)?.operationId === operationId) keepSend(keptKey, next);
    };
    setBusy(true);
    try {
      if (mode === 'comment') {
        const added = await comment('conversations.comments.add', { conversationId: conversation.id, body, mentionIds: mentionedIn(body, colleagues, mentioned.current).map((p) => p.id) }, t('conversations.comment.added'), (made) => {
          const names = colleagues.filter((p) => made.unreachedMentionIds.includes(p.id)).map((p) => p.name);
          if (names.length) toast({ message: t('conversations.comment.unreached', { names: names.join(', ') }), tone: 'danger' });
        });
        if (added) {
          setBody((now) => now === body ? '' : now);
          mentioned.current.clear();
          setSent((n) => n + 1);
        }
        return;
      }
      setRefusal(null);
      if (!unclear && !gapsChecked && !template && GAP_MARKER.test(sentText)) {
        pendingAt.current = scheduledAt;
        setGapsHeld(true);
        return;
      }
      setGapsHeld(false);
      if (!unclear && !anyway && !template && (await merge.stops({ texts: [made ? email.value.html : body, ...(channel === EMAIL ? [subject] : [])] }))) {
        pendingAt.current = scheduledAt;
        return;
      }
      merge.clear();
      const usesSnippet = snippet !== null && body === snippet.body;
      const lastMessageId = seen ?? newest;
      input ??= {
        conversationId: conversation.id,
        channel,
        ...(account && accountId ? { channelAccountId: account.id } : {}),
        ...(template ? { templateId: template.id, variables } : (made ?? (usesSnippet ? { snippetId: snippet.id } : { body }))),
        ...(template || byTemplate ? {} : { draftIds: ids }),
        ...(files.length ? { attachmentIds: files.map((f) => f.id) } : {}),
        ...(channel === EMAIL && subject.trim() ? { subject } : {}),
        ...(rich && html ? { html } : {}),
        ...(channel === EMAIL && pickedFrom && fromSends ? { from } : {}),
        ...((showsTo || namesTo || refused) && to ? { to } : lastMessageId && !toComment ? { lastMessageId } : {}),
        ...(channel === EMAIL && addresses(copies.cc).length ? { cc: addresses(copies.cc) } : {}),
        ...(channel === EMAIL && addresses(copies.bcc).length ? { bcc: addresses(copies.bcc) } : {}),
        ...(answering ? { reply: 'public', commentId: answering.id } : onPost ? { reply: 'public' } : viaComment ? { reply: 'private', commentId: viaComment } : {}),
        ...(scheduledAt ? { scheduledAt } : {}),
      };
      const asked = unclear ?? { input, operationId, conversation, words, made, after, by: sending };
      if (!unclear) keepSend(keptKey, asked);
      const message = arrived ?? (await api.call('conversations.send', input, { operationId }));
      answered(message.id);
      settle(onPage.current ? null : { ...asked, by: null, arrived: true });
      const showsSent = input.draftIds !== undefined && draftIds.current === input.draftIds;
      if (showsSent) draftIds.current = newDraft(draftIds.current);
      const left = replyNow.current === words ? '' : replyNow.current;
      if (lastSaved.current === words) lastSaved.current = null;
      if (left === '') {
        if (showsSent) lastSaved.current = '';
        setBody('');
        editorNow.current?.commands.clearContent();
      }
      if (channel === EMAIL) email.clear();
      setSent((n) => n + 1);
      setSubject((now) => (now === typedSubject ? null : now));
      setCopies((now) => now === copies ? { cc: null, bcc: null } : now);
      setTo((now) => (now === pickedTo ? null : now));
      setWhen((now) => now === when ? null : now);
      setSnippet((now) => now === snippet ? null : now);
      setTemplate((now) => now === template ? null : now);
      setVariables((now) => now === variables ? {} : now);
      setFiles((now) => now.filter((f) => !files.includes(f)));
      setAnswering((now) => now === answering ? null : now);
      const moves = subAccountId && conversationId === conversation.id && message.conversationId !== conversation.id;
      api.cache.invalidate(...CONVERSATION_READS);
      if (moves && message.conversationId) {
        void navigate({ to: '/s/$subAccountId/conversations/$conversationId', params: { subAccountId, conversationId: message.conversationId } });
      }
      if (message.status !== 'blocked') track('message.sent', { channel });
    } catch (error) {
      if (input && mayHaveGone(error) && errorOf(error).code !== 'approval_required') return settle(unclear ?? { input, operationId, conversation, words, made, after, by: null });
      settle(null);
      const someoneElseWrote = errorOf(error).fieldMessage('lastMessageId') !== null;
      setRefusal(someoneElseWrote ? t('conversations.send.someoneElseWrote') : errorOf(error).message);
      if (someoneElseWrote) {
        setRefused(input?.lastMessageId ?? null);
        api.cache.invalidate(...CONVERSATION_READS);
      }
    } finally {
      sending.current = false;
      setBusy(false);
      if (typing) requestAnimationFrame(() => (document.activeElement === document.body ? editorNow.current?.commands.focus() : undefined));
    }
  };

  const sentFiles = unclear?.input.attachmentIds?.length ?? 0;
  const arrived = locked
    ? thread.rows.find((m) => (unclear.words.trim() !== '' || sentFiles > 0) && m.id > unclear.after && m.direction === 'outbound' && m.author?.id === api.session.userId && m.channel === unclear.input.channel && m.attachments.length === sentFiles && m.body.trim().startsWith(unclear.words.trim()))
    : undefined;
  useEffect(() => {
    if (arrived) void send(null, true, true, arrived);
  });
  useEffect(() => {
    if (!kept?.arrived) return;
    setChannel(startChannel);
    setAccountId(null);
    setTo(startTo);
    setFrom(null);
    setSubject(null);
    setCopies({ cc: null, bcc: null });
    email.clear();
    if (replyNow.current !== kept.words) return;
    draftIds.current = newDraft(draftIds.current);
    setReply('');
    editorNow.current?.commands.clearContent();
  }, [kept]);

  const ready = !waitingForEditor && !email.choosing && !closed && !asksTo && thread.loaded && (template ? templateVariables(template).every((v) => variables[v]?.trim()) : (!waWindow || open) && (body.trim() !== '' || made !== null || files.length > 0));
  const onKey = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (offeredOn && !event.nativeEvent.isComposing && !event.metaKey && !event.ctrlKey) {
      if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
        event.preventDefault();
        setMentionOn((offered.indexOf(offeredOn) + (event.key === 'ArrowDown' ? 1 : -1) + offered.length) % offered.length);
        return;
      }
      if (event.key === 'Enter' || event.key === 'Tab') {
        event.preventDefault();
        pickMention(offeredOn);
        return;
      }
    }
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

  const lastSaved = useRef<string | null>(draft);
  const saving = useRef<Promise<unknown>>(null);
  const onPage = useRef(false);
  useEffect(() => {
    onPage.current = true;
    return () => void (onPage.current = false);
  }, []);
  const goesNow = useRef<string | null | undefined>(null);
  goesNow.current = asksTo ? wantedTo : to;
  const chosen = `${channel} ${pickedTo ?? ''}`;
  const savedChosen = useRef(chosen);
  const draftIds = useRef(start.ids);
  const still = useRef<string | null>(reply);
  const unsaved = useRef<(() => void) | null>(null);
  useEffect(() => {
    unsaved.current = null;
    if (reply === lastSaved.current && (chosen === savedChosen.current || reply.trim() === '')) return;
    if (reply !== still.current) {
      if (still.current !== null) draftIds.current = newDraft(draftIds.current);
      still.current = null;
    }
    const save = () => {
      unsaved.current = null;
      lastSaved.current = still.current = reply;
      savedChosen.current = chosen;
      const addresses = goesNow.current ? { addresses: { channel, to: goesNow.current, cc: null, bcc: null, from: null, subject: null } } : {};
      const input = { conversationId: conversation.id, body: reply, draftIds: draftIds.current, ...addresses };
      saving.current = Promise.race([saving.current, new Promise((go) => void setTimeout(go, 5_000))]).then(() => api.call('conversations.drafts.save', input)).then(() => {
        if (keptSends.get(keptKey)?.arrived) keepSend(keptKey, null);
      }, () => {
        if (lastSaved.current !== reply) return;
        lastSaved.current = null;
        unsaved.current ??= save;
      });
    };
    unsaved.current = save;
    const timer = window.setTimeout(() => unsaved.current?.(), 1_500);
    return () => window.clearTimeout(timer);
  }, [api, conversation.id, reply, keptKey, channel, chosen, sent]);
  useEffect(() => () => unsaved.current?.(), []);

  const upload = async (blobs: PickedFile[] | Promise<PickedFile[]>) => {
    if (held) return;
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
    const at = area.current?.selectionStart ?? body.length;
    const words = link.name ? `${link.name}: ${link.url}` : link.url;
    insertField(`${/\S$/.test(body.slice(0, at)) ? ' ' : ''}${words}${/^\S/.test(body.slice(at)) ? ' ' : ''}`);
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

  return (
    <div className="flex flex-col gap-2 overflow-y-auto bg-surface px-3 pt-1 pb-3 md:px-6" data-testid="composer">
      {locked ? <Notice tone="warning" data-testid="send-unclear" title={t('conversations.send.unclear')} description={reply.startsWith(unclear.words) ? undefined : unclear.words} /> : null}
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
      ) : merge.unknown && mode === 'reply' ? (
        <UnknownMergeFields
          fields={merge.unknown}
          held={merge.held}
          byHand
          goAhead={t('shared.mergeFields.sendAnyway')}
          onGoAhead={merge.held ? null : () => {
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
      {mode === 'reply' ? <WalletSendNotice sends={[{ channel, ...(fromSends ? { from } : {}) }]} /> : null}
      <div
        className={cn('flex flex-col rounded-lg border border-border transition-colors focus-within:border-border-strong', mode === 'comment' ? 'bg-warning-soft' : 'bg-surface', mode === 'reply' && dragging > 0 && 'border-accent bg-accent-soft shadow-focus focus-within:border-accent')}
        onPasteCapture={onPaste}
        {...drop}
        data-dropping={mode === 'reply' && dragging > 0 ? true : undefined}
        data-testid="composer-box"
      >
      <div className="flex flex-wrap items-center gap-2 border-b border-border px-2 py-1.5">
        <div role="tablist" aria-label={t('conversations.composer.mode')} className="flex gap-0.5 rounded-md bg-chip p-0.5" inert={held && emailing}>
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
          <div className="contents" inert={held}>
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
          </div>
        ) : null}
      </div>
      <div className={held ? 'flex flex-col opacity-60' : 'contents'} inert={held}>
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
        <p className={cn('flex min-w-0 items-center gap-2 border-b border-border px-3 py-1.5 text-small', open ? 'text-text-secondary' : 'text-warning')} role="status" data-testid="whatsapp-window" data-open={open}>
          <Icon icon={open ? MessageSquareText : LayoutTemplate} size="sm" className="shrink-0" />
          <span className="min-w-0">
            {windowHours === null ? t('conversations.composer.whatsappNever') : open ? t('conversations.composer.whatsappOpen', { time: format.dateTime(new Date(wrote?.openUntil ?? '')) }) : t('conversations.composer.whatsappClosed', { hours: windowHours })}
          </span>
        </p>
      ) : null}
      {closed ? (
        <p className="flex min-w-0 items-center gap-2 border-b border-border px-3 py-1.5 text-small text-warning" role="status" data-testid="private-closed">
          <Icon icon={Lock} size="sm" className="shrink-0" />
          <span className="min-w-0">{noNumber ? t('conversations.composer.closed.noNumber') : windowHours === null ? t('conversations.composer.closed.never') : t(repliesWanted ? 'conversations.composer.closed.old' : 'conversations.composer.closed.wait', { days: windowHours / 24 })}</span>
        </p>
      ) : null}
      {mode === 'reply' && channel !== EMAIL ? toRow : null}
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
          {toRow}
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
      {channel === EMAIL && !template ? (
        <div className={rich ? 'contents' : 'hidden'}>
        <EmailField
          {...email.field}
          readOnly={held}
          value={{ ...email.value, subject }}
          label={t('conversations.composer.replyLabel')}
          write={
            <EmailEditor
              testId={rich ? 'composer-body' : 'composer-email'}
              toolbar={{ position: 'bottom', className: cn('border-t border-border px-2 py-1', !tools && 'max-md:pointer-coarse:hidden') }}
              initialText={reply}
              label={t('conversations.composer.replyLabel')}
              placeholder={placeholder}
              onChange={setReply}
              onSend={() => {
                if (ready) void send(null);
              }}
              onReady={editorReady}
            />
          }
        />
        </div>
      ) : null}
      {(['reply', 'comment'] as const).map((kind) => (kind === 'reply' && (channel === EMAIL || template) ? null : (
      <div key={kind} className={mode === kind ? 'contents' : 'hidden'}>
      <Popover open={mode === kind && offeredOn !== undefined} onOpenChange={(open) => (open ? undefined : setMention(null))}>
        <PopoverAnchor asChild>
          <Textarea
            aria-label={kind === 'reply' ? t('conversations.composer.replyLabel') : t('conversations.composer.commentLabel')}
            placeholder={kind === 'reply' ? placeholder : t('conversations.composer.commentPlaceholder')}
            value={kind === 'reply' ? reply : note}
            onChange={(e) => {
              (kind === 'reply' ? setReply : setNote)(e.target.value);
              trackMention(e.target);
            }}
            onSelect={(e) => trackMention(e.currentTarget)}
            onBlur={() => setMention(null)}
            onKeyDown={onKey}
            {...(offeredOn ? { 'aria-controls': mentionList, 'aria-activedescendant': `${mentionList}-${offeredOn.id}` } : {})}
            className="min-h-16 resize-none rounded-none border-0 bg-transparent text-message shadow-none focus-visible:shadow-none"
            ref={kind === 'reply' ? area : noteArea}
            data-testid={mode === kind ? 'composer-body' : `composer-${kind}`}
          />
        </PopoverAnchor>
        <PopoverContent side="top" align="start" className="max-h-60 w-72 p-1" onOpenAutoFocus={(e) => e.preventDefault()} onCloseAutoFocus={(e) => e.preventDefault()}>
          <ul id={mentionList} role="listbox" aria-label={t('conversations.composer.mention')} data-testid="mention-list">
            {offered.map((person) => (
              <li
                key={person.id}
                id={`${mentionList}-${person.id}`}
                ref={(el) => (person === offeredOn ? el?.scrollIntoView({ block: 'nearest' }) : undefined)}
                role="option"
                aria-selected={person === offeredOn}
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => pickMention(person)}
                className={cn('flex cursor-pointer items-center gap-2 rounded-md px-2 py-1.5 hover:bg-hover pointer-coarse:min-h-control', person === offeredOn && 'bg-hover')}
                data-testid="mention-option"
              >
                <Avatar name={person.name} size={22} />
                <span className="min-w-0 truncate text-body text-text">{person.name}</span>
                <span className="ms-auto min-w-0 truncate text-small text-text-muted">{person.email}</span>
              </li>
            ))}
          </ul>
        </PopoverContent>
      </Popover>
      </div>
      )))}
      </div>
      <MediaPicker open={picking} onOpenChange={setPicking} onPick={fromMedia} multiple />
      {locked ? (
        <div className="flex flex-wrap items-center justify-end gap-2 border-t border-border px-2 py-1.5">
          <Button
            variant="ghost"
            size="sm"
            className={TAP_H}
            disabled={busy}
            onClick={() => keepSend(keptKey, null)}
            data-testid="send-new"
          >
            {t('conversations.send.writeNew')}
          </Button>
          <Button variant="primary" size="sm" className={TAP_H} disabled={busy} onClick={() => void send(null)} data-testid="send-again">
            <Icon icon={Send} size="sm" />
            {t('conversations.send.again')}
          </Button>
        </div>
      ) : (
      <div className="flex flex-wrap items-center justify-end gap-2 border-t border-border px-2 py-1.5" inert={waitingForEditor || held}>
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
            {byHand ? (
              <span className={tool}>
                <SnippetPicker onPick={insertSnippet} />
              </span>
            ) : null}
            {template || !byHand ? null : (
              <span className={tool}>
                <MergeFieldPicker compact onPick={insertField} />
              </span>
            )}
            {template || !byHand ? null : (
              <span className={tool}>
                <EmojiPicker onPick={insertField} />
              </span>
            )}
            {template || !byHand ? null : (
              <span className={tool}>
                <WriteWithAi
                  key={`${String(rich)}-${sent}`}
                  compact
                  adapter={
                    rich
                      ? editorAdapter(() => emailEditor)
                      : textareaAdapter(
                          () => area.current,
                          () => replyNow.current,
                          (next) => {
                            replyNow.current = next;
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
            {template || toComment || !byHand ? null : (
              <span className={tool}>
                <PaymentLinkPicker contactId={conversation.contactId} className={TAP} onPick={insertLink} />
              </span>
            )}
            {template || toComment || !byHand ? null : (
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
                  read={() => replyNow.current}
                  field={() => area.current}
                  write={(next) => {
                    replyNow.current = next;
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
                {t('conversations.schedule.when')}
                <DateTimeInput zone={prefs.timeZone} value={when} onChange={setWhen} data-testid="schedule-at" />
              </label>
              <Button variant="primary" size="sm" className={TAP_H} disabled={!when || busy || closed || waitingForEditor || asksTo} onClick={() => void send(when)} data-testid="schedule-send">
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
      )}
      </div>
    </div>
  );
}
