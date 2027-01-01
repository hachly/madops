// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ToolOutput } from '../api/tools.generated.ts';
import type { MessageKey } from '../i18n/translator.ts';

export type ConversationStatus = 'open' | 'snoozed' | 'closed' | 'spam';

export type MessageStatus = 'scheduled' | 'queued' | 'sent' | 'delivered' | 'read' | 'undelivered' | 'failed' | 'blocked' | 'cancelled' | 'received' | 'complained';

export interface Conversation {
  id: string;
  contactId: string;
  contactVerified: boolean;
  channel: string;
  channelAccountId: string | null;
  replyChannel: 'sms' | 'email' | null;
  status: ConversationStatus;
  snoozedUntil: string | null;
  starred: boolean;
  unreadCount: number;
  assigneeId: string | null;
  lastMessage: {
    id: string;
    kind: string;
    direction: string;
    body: string;
    at: string;
    status?: MessageStatus;
    call: { direction: 'inbound' | 'outbound'; result: string; durationSeconds: number | null } | null;
    files?: number;
    shared?: SharedKind | null;
    byAi?: boolean;
    aiAgentName?: string | null;
    author?: Author | null;
  } | null;
  lastActivityAt: string;
  openTicketId: string | null;
  waitingSince: string | null;
  sla: 'none' | 'within' | 'due-soon' | 'overdue';
  draft: { id?: string; body: string; savedAt: string; suggested: boolean; lastMessageId?: string | null } | null;
  deletedAt: string | null;
}

export interface Author {
  kind: string;
  id: string;
  name?: string | null;
}

export type OpenedConversation = Conversation & Pick<ToolOutput<'conversations.get'>, 'answerChannel' | 'replies' | 'senders'> & Partial<Pick<ToolOutput<'conversations.get'>, 'typed' | 'draftAddresses' | 'imported'>>;

export interface ConversationFilter {
  unread?: boolean;
  channel?: string;
  assignee?: string;
  status?: ConversationStatus;
  starred?: boolean;
  openTicket?: boolean;
  tags?: string[];
  followed?: boolean;
  lastDirection?: 'inbound' | 'outbound';
  sla?: 'waiting' | 'due-soon' | 'overdue';
}

export interface CallEntry {
  callId: string;
  direction: 'inbound' | 'outbound';
  result: string;
  durationSeconds: number | null;
  answeredBy: string | null;
  recording: boolean;
  transcript: string | null;
  outcome: string | null;
  notes?: string | null;
  spam: boolean;
  logged: boolean;
  recordingUnavailable?: true;
  noVoicemail?: true;
  recordingState: 'none' | 'kept' | 'stopped' | 'expired' | 'not-consented' | 'failed';
  transcriptNote: string | null;
  byAiAgent: boolean | null;
  aiAgentName?: string;
}

export interface Snippet {
  id: string;
  name: string;
  body: string;
  subject: string | null;
  folder: string | null;
  mergeFields: string[];
}

export interface WhatsAppTemplate {
  id: string;
  channelAccountId: string;
  name: string;
  category: 'utility' | 'marketing' | 'authentication';
  language: string;
  status: 'draft' | 'pending' | 'approved' | 'rejected' | 'paused';
  rejectionReason: string | null;
  body: string;
  variables: { name: string; sample?: string }[];
}

export interface InboxView {
  id: string;
  name: string;
  filter: ConversationFilter;
  ownerId: string;
  sharedWith: 'nobody' | 'sub-account' | string[];
  unreadCount: number;
}

export type SharedKind = 'post' | 'reel' | 'story' | 'story-reply' | 'story-mention' | 'link' | 'location' | 'ad' | 'page' | 'product' | 'referral';

export interface Attachment {
  id: string;
  fileId?: string | null;
  fileName: string;
  contentType: string;
  sizeBytes: number;
  blocked: boolean;
}

export type Answered = Pick<Message, 'id' | 'direction' | 'author' | 'writtenByAi' | 'attachments'> & { aiAgentName: string | null; shared: NonNullable<Message['shared']> | null };

export interface Message {
  id: string;
  conversationId: string | null;
  imported?: true;
  contactId: string;
  kind: 'message' | 'comment' | 'call' | 'voicemail' | 'feedback';
  direction: 'inbound' | 'outbound' | 'internal';
  channel: string;
  channelAccountId: string | null;
  from: string | null;
  otherAddress?: string;
  to: string[];
  notSentTo?: { role: 'cc' | 'bcc'; address: string; why: string }[];
  subject: string | null;
  body: string;
  attachments: Attachment[];
  status: MessageStatus;
  statusDetail: string | null;
  statusReason?: string | null;
  at: string;
  scheduledFor: string | null;
  mailboxId: string | null;
  author: Author | null;
  writtenByAi: boolean;
  aiAgentName?: string | null;
  comment: { postId: string; hidden: boolean; privateReplyId: string | null } | null;
  inReplyTo?: { kind: string; externalId: string; quote?: string; gone?: true; message?: Answered } | null;
  commentReply?: 'public' | 'private' | null;
  call: CallEntry | null;
  rating: number | null;
  shared?: { kind: SharedKind; title: string | null; url: string | null } | null;
  reactions?: { by: 'contact' | 'business'; emoji: string }[];
  reactionRefused?: string;
  edits?: { body: string; at: string }[];
  unsentAt?: string | null;
  editedAt: string | null;
  deletedAt: string | null;
}

export interface ChannelAccount {
  id: string;
  channel: string;
  name: string;
  address: string | null;
  status: 'healthy' | 'failing' | 'revoked' | 'disconnected';
  statusReason: string | null;
  abilities: string[];
}

export type TicketStatus = 'open' | 'waiting' | 'solved' | 'closed';
export type SlaState = 'none' | 'running' | 'paused' | 'met' | 'breached';
export type Priority = 'low' | 'normal' | 'high' | 'urgent';

export interface Ticket {
  id: string;
  conversationId: string;
  contactId: string;
  subject: string;
  tags: string[];
  messageIds: string[];
  solvedAt: string | null;
  status: TicketStatus;
  priority: Priority;
  assigneeId: string | null;
  sla: {
    response: { state: SlaState; dueAt: string | null; at: string | null };
    resolution: { state: SlaState; dueAt: string | null; at: string | null };
  };
  createdAt: string;
}

export const CHANNELS = ['sms', 'whatsapp', 'email', 'facebook', 'instagram', 'telegram', 'tiktok', 'live-chat'] as const;

export const STATUSES: readonly ConversationStatus[] = ['open', 'snoozed', 'closed', 'spam'];
export const TICKET_STATUSES: readonly TicketStatus[] = ['open', 'waiting', 'solved', 'closed'];
export const PRIORITIES: readonly Priority[] = ['low', 'normal', 'high', 'urgent'];

export function channelText(channel: string): MessageKey {
  if (channel.startsWith('provider:')) return 'conversations.channel.app';
  return `conversations.channel.${channel}` as MessageKey;
}

export const EMOJI = ['😀', '😊', '🙂', '😉', '😍', '🥰', '😂', '🤣', '😅', '😢', '😮', '🤔', '👍', '👎', '👏', '🙏', '💪', '👋', '🎉', '✅', '❌', '⭐', '❤️', '🔥', '📅', '📞', '📍', '💬', '✨', '🚗', '🏠', '☕'];

export const CONVERSATION_READS = ['conversations.list', 'conversations.get', 'conversations.messages.list', 'conversations.search', 'tickets.list'] as const;

export const META_COMMENT_CHANNELS: ReadonlySet<string> = new Set(['facebook', 'instagram']);

export const threadInput = (conversationId: string) => ({ conversationId, sort: 'newest' as const, limit: 200 });

export const GONE: ReadonlySet<string> = new Set(['not_found', 'forbidden']);

export const NOT_SENT: Readonly<Record<string, MessageKey>> = {
  'wallet-empty': 'conversations.notSent.agencyPaused',
  'client-wallet-empty': 'conversations.notSent.walletEmpty',
  'spending-cap': 'conversations.notSent.spendingCap',
  'sending-paused': 'conversations.notSent.sendingPaused',
  'sender-refused': 'conversations.notSent.senderGone',
};
