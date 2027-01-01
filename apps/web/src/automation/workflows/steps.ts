// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  ArrowRightLeft,
  Award,
  Banknote,
  Bell,
  BellOff,
  BookCheck,
  BookOpen,
  BookPlus,
  BookX,
  Bot,
  BotOff,
  Brackets,
  Bug,
  Building2,
  Calculator,
  CalendarCheck,
  CalendarClock,
  CalendarPlus,
  CalendarX,
  CircleDollarSign,
  CirclePlay,
  CirclePlus,
  ClipboardList,
  Clock,
  Code,
  CornerDownRight,
  CreditCard,
  Database,
  Eye,
  FileCheck,
  FilePen,
  FileText,
  FileX,
  Flag,
  FlaskConical,
  FolderCheck,
  FolderKanban,
  FolderOpen,
  Gauge,
  Gift,
  GitBranch,
  GitFork,
  Globe,
  GraduationCap,
  HandCoins,
  Handshake,
  Hash,
  Hourglass,
  Droplets,
  Image,
  Inbox,
  Languages,
  Link,
  ListTodo,
  Link2,
  ListChecks,
  ListPlus,
  Lock,
  LockOpen,
  LogIn,
  Mail,
  MailCheck,
  MailOpen,
  MailWarning,
  MailX,
  Megaphone,
  Merge,
  MessageCircle,
  MessageCircleMore,
  MessageSquare,
  MessageSquareMore,
  MessageSquarePlus,
  MessageSquareReply,
  MessagesSquare,
  MousePointerClick,
  NotebookPen,
  NotebookText,
  Pencil,
  Phone,
  PhoneCall,
  PhoneForwarded,
  PhoneIncoming,
  PhoneMissed,
  PhoneOutgoing,
  Presentation,
  Puzzle,
  Receipt,
  RefreshCw,
  Repeat,
  Route,
  Search,
  SearchCheck,
  Send,
  ShieldCheck,
  ShieldX,
  ShoppingBag,
  ShoppingCart,
  Sparkles,
  Split,
  SquareKanban,
  Star,
  StickyNote,
  Tag,
  Tags,
  Tent,
  Ticket,
  Trash2,
  Trophy,
  Type,
  Unlink,
  Upload,
  UserCheck,
  UserMinus,
  UserPlus,
  UserSearch,
  UserX,
  Users,
  Video,
  VideoOff,
  Voicemail,
  Webhook,
  Workflow,
  Wrench,
  Zap,
  type LucideIcon,
} from 'lucide-react';
import type { WorkApp } from '../../account/work-apps.ts';
import type { ToolInput } from '../../api/tools.generated.ts';
import type { MessageKey, Translate } from '../../i18n/translator.ts';
import type { Branch, Definition, Step, Trigger } from './types.ts';

export type StepKind = NonNullable<ToolInput<'workflows.steps.list'>['kinds']>[number];

export interface NewStep {
  kind: string;
  branches?: Branch[];
  [key: string]: unknown;
}

export type StepGroup = 'contact' | 'communication' | 'send-data' | 'internal' | 'ai' | 'appointments' | 'opportunity' | 'payments' | 'memberships' | 'marketing' | 'apps';

export interface StepChoice {
  id: string;
  kind: StepKind;
  group: StepGroup;
  icon: LucideIcon;
  label: MessageKey;
  make: (me?: string) => NewStep;
  then?: (firstId: string) => NewStep;
  unlisted?: true;
  fits?: (step: Step) => boolean;
  app?: WorkApp['id'];
}

const code = 'async function main(inputs, tools) {\n  return {};\n}\n';
const APPOINTMENT = '{{trigger.bookingId}}';
export const CONTACT = '{{contact.id}}';
export const RECORD = '{{record.id}}';
const CONTACT_BODY = { id: CONTACT, first_name: '{{contact.first_name}}', last_name: '{{contact.last_name}}', email: '{{contact.email}}', phone: '{{contact.phone}}' };
export const isContact = (value: unknown): boolean => value === CONTACT || value === RECORD;
const inputField = (step: Step, field: string): unknown => {
  const input = step['input'];
  return input !== null && typeof input === 'object' && !Array.isArray(input) ? (input as Record<string, unknown>)[field] : undefined;
};
const onlyOne = (value: unknown, one: string): boolean => Array.isArray(value) && value.length === 1 && value[0] === one;
export const ENROLLED = RECORD;
export const foundBy = (stepId: string): string => `{{steps.${stepId}.id}}`;
const namesFound = (value: unknown): boolean => value === '' || value === RECORD || (typeof value === 'string' && /^\{\{steps\.[A-Za-z0-9_-]+\.id\}\}$/.test(value));
const paths = (...ids: string[]): Branch[] => ids.map((id) => ({ id, next: null }));

export const STEP_CHOICES = [
  { id: 'copy-contact', kind: 'copy-contact', group: 'contact', icon: Building2, label: 'automation.step.copy-contact', make: () => ({ kind: 'copy-contact', toSubAccountId: '' }) },
  { id: 'create-contact', kind: 'find-create', group: 'contact', icon: UserPlus, label: 'automation.picker.action.create-contact', make: () => ({ kind: 'find-create', recordKind: 'contact', by: { field: 'email', value: '' }, create: {} }) },
  { id: 'find-contact', kind: 'find-create', group: 'contact', icon: UserSearch, label: 'automation.picker.action.find-contact', make: () => ({ kind: 'find-create', recordKind: 'contact', by: { field: 'email', value: '' }, branches: paths('found', 'created', 'several') }) },
  { id: 'update', kind: 'update', group: 'contact', icon: Pencil, label: 'automation.step.update', make: () => ({ kind: 'update', changes: [{ field: '', op: 'set', value: '' }] }) },
  { id: 'add-tag', kind: 'tags', group: 'contact', icon: Tag, label: 'automation.step.add-tag', make: () => ({ kind: 'tags', action: 'add', tags: [] }) },
  { id: 'remove-tag', kind: 'tags', group: 'contact', icon: Tags, label: 'automation.step.remove-tag', make: () => ({ kind: 'tags', action: 'remove', tags: [] }) },
  { id: 'assign', kind: 'assign', group: 'contact', icon: UserCheck, label: 'automation.step.assign', make: () => ({ kind: 'assign', action: 'owner', userIds: [] }) },
  { id: 'remove-assigned-user', kind: 'assign', group: 'contact', icon: UserX, label: 'automation.picker.action.remove-assigned-user', make: () => ({ kind: 'assign', action: 'clear-owner' }) },
  { id: 'add-followers', kind: 'assign', group: 'contact', icon: Users, label: 'automation.picker.action.add-followers', make: () => ({ kind: 'assign', action: 'add-followers', userIds: [] }) },
  { id: 'remove-followers', kind: 'assign', group: 'contact', icon: UserMinus, label: 'automation.picker.action.remove-followers', make: () => ({ kind: 'assign', action: 'remove-followers', userIds: [] }) },
  { id: 'note', kind: 'note', group: 'contact', icon: NotebookPen, label: 'automation.step.note', make: () => ({ kind: 'note', body: '' }) },
  { id: 'task', kind: 'task', group: 'contact', icon: ListPlus, label: 'automation.step.task', make: (me) => ({ kind: 'task', title: '', assignee: me ? { userId: me } : 'owner' }) },
  { id: 'delete', kind: 'delete', group: 'contact', icon: Trash2, label: 'automation.step.delete', make: () => ({ kind: 'delete' }) },
  {
    id: 'dnd',
    kind: 'tool',
    group: 'contact',
    icon: BellOff,
    label: 'automation.picker.action.dnd',
    make: () => ({ kind: 'tool', tool: 'contacts.dnd.set', input: { id: CONTACT, channels: 'all', on: true } }),
    fits: (step) => isContact(inputField(step, 'id')),
  },
  {
    id: 'engagement-score',
    kind: 'tool',
    group: 'contact',
    icon: Gauge,
    label: 'automation.picker.action.engagement-score',
    make: () => ({ kind: 'tool', tool: 'contacts.engagement-score.modify', input: { id: CONTACT, action: 'add', points: 10 } }),
    fits: (step) => isContact(inputField(step, 'id')),
  },
  {
    id: 'verify-email',
    kind: 'tool',
    group: 'contact',
    icon: MailCheck,
    label: 'automation.picker.action.verify-email',
    make: () => ({ kind: 'tool', tool: 'contacts.emails.verify', input: { ids: [CONTACT] } }),
    fits: (step) => onlyOne(inputField(step, 'ids'), CONTACT) || onlyOne(inputField(step, 'ids'), RECORD),
  },
  {
    id: 'link-records',
    kind: 'tool',
    group: 'contact',
    icon: Link2,
    label: 'automation.picker.action.link-records',
    make: () => ({ kind: 'tool', tool: 'records.links.add', input: { fromId: RECORD, toId: '', labelId: '' } }),
    fits: (step) => isContact(inputField(step, 'fromId')),
  },
  {
    id: 'unlink-records',
    kind: 'tool',
    group: 'contact',
    icon: Unlink,
    label: 'automation.picker.action.unlink-records',
    make: () => ({ kind: 'tool', tool: 'records.links.between.remove', input: { fromId: RECORD, toId: '', labelId: '' } }),
    fits: (step) => isContact(inputField(step, 'fromId')),
  },
  {
    id: 'merge-contacts',
    kind: 'tool',
    group: 'contact',
    icon: Merge,
    label: 'automation.picker.action.merge-contacts',
    make: () => ({ kind: 'tool', tool: 'contacts.merge.apply', input: { keepId: CONTACT, mergeId: '' } }),
    fits: (step) => inputField(step, 'previewId') === undefined && (isContact(inputField(step, 'keepId')) || isContact(inputField(step, 'mergeId'))),
  },
  { id: 'email', kind: 'send', group: 'communication', icon: Mail, label: 'automation.step.email', make: () => ({ kind: 'send', channel: 'email', subject: '', body: '' }) },
  { id: 'sms', kind: 'send', group: 'communication', icon: MessageSquare, label: 'automation.step.sms', make: () => ({ kind: 'send', channel: 'sms', body: '' }) },
  { id: 'whatsapp', kind: 'send', group: 'communication', icon: MessageCircle, label: 'automation.picker.action.whatsapp', make: () => ({ kind: 'send', channel: 'whatsapp', body: '' }) },
  { id: 'whatsapp-window', kind: 'channel-window', group: 'communication', icon: Clock, label: 'automation.picker.action.whatsapp-window', make: () => ({ kind: 'channel-window', channel: 'whatsapp', branches: paths('open', 'closed') }) },
  { id: 'messenger', kind: 'send', group: 'communication', icon: MessagesSquare, label: 'automation.picker.action.messenger', make: () => ({ kind: 'send', channel: 'facebook', body: '' }) },
  { id: 'instagram', kind: 'send', group: 'communication', icon: MessagesSquare, label: 'automation.picker.action.instagram', make: () => ({ kind: 'send', channel: 'instagram', body: '' }) },
  { id: 'interactive', kind: 'interactive', group: 'communication', icon: ListChecks, label: 'automation.picker.action.interactive', make: () => ({ kind: 'interactive', channel: 'sms', body: '', choices: [''], waitMinutes: 1440, branches: paths('choice-1', 'no-answer') }) },
  { id: 'live-chat', kind: 'send', group: 'communication', icon: Globe, label: 'automation.picker.action.live-chat', make: () => ({ kind: 'send', channel: 'live-chat', body: '' }) },
  { id: 'comment-reply', kind: 'comment-reply', group: 'communication', icon: MessageSquareReply, label: 'automation.picker.action.comment-reply', make: () => ({ kind: 'comment-reply', publicReply: '' }) },
  { id: 'call', kind: 'call', group: 'communication', icon: PhoneCall, label: 'automation.picker.action.call', make: () => ({ kind: 'call', channelAccountId: '', ringFirst: 'owner', detectVoicemail: true, branches: paths('answered', 'voicemail', 'busy', 'user-no-answer', 'no-answer') }) },
  { id: 'voicemail', kind: 'voicemail-drop', group: 'communication', icon: Voicemail, label: 'automation.picker.action.voicemail', make: () => ({ kind: 'voicemail-drop', channelAccountId: '', recordingId: '' }) },
  { id: 'ai-call', kind: 'ai-call', group: 'communication', icon: Phone, label: 'automation.picker.action.ai-call', make: () => ({ kind: 'ai-call', agentId: '', branches: paths('answered', 'voicemail', 'no-answer', 'busy', 'failed', 'outside-hours') }) },
  { id: 'phone-menu', kind: 'phone-menu', group: 'communication', icon: PhoneForwarded, label: 'automation.picker.action.phone-menu', make: () => ({ kind: 'phone-menu', transferTo: { option: '' } }) },
  { id: 'manual-sms', kind: 'manual-action', group: 'communication', icon: MessageSquareMore, label: 'automation.step.manual-sms', make: () => ({ kind: 'manual-action', action: 'sms', message: '' }) },
  { id: 'manual-call', kind: 'manual-action', group: 'communication', icon: PhoneOutgoing, label: 'automation.step.manual-call', make: () => ({ kind: 'manual-action', action: 'call' }) },
  { id: 'notify', kind: 'notify', group: 'communication', icon: Bell, label: 'automation.step.notify', make: (me) => ({ kind: 'notify', to: [me ? { userId: me } : 'owner'], title: '' }) },
  { id: 'review-request', kind: 'review-request', group: 'communication', icon: Star, label: 'automation.picker.action.review-request', make: () => ({ kind: 'review-request', channels: ['sms'] }) },
  { id: 'edit-conversation', kind: 'conversation', group: 'communication', icon: Inbox, label: 'automation.picker.action.edit-conversation', make: () => ({ kind: 'conversation', action: 'mark-read' }) },
  {
    id: 'internal-comment',
    kind: 'tool',
    group: 'communication',
    icon: MessageSquarePlus,
    label: 'automation.picker.action.internal-comment',
    make: () => ({ kind: 'tool', tool: 'conversations.comments.contact.add', input: { contactId: CONTACT, body: '' } }),
    fits: (step) => isContact(inputField(step, 'contactId')),
  },
  { id: 'slack-post', kind: 'tool', group: 'communication', icon: Hash, label: 'automation.picker.action.slack-post', app: 'slack', make: () => ({ kind: 'tool', tool: 'slack.messages.post', input: { connectionId: '', channel: '', text: '' } }) },
  {
    id: 'linear-issue',
    kind: 'tool',
    group: 'internal',
    icon: SquareKanban,
    label: 'automation.picker.action.linear-issue',
    app: 'linear',
    make: () => ({ kind: 'tool', tool: 'linear.issues.create', input: { connectionId: '', team: '', ticketId: RECORD, include: ['message'] } }),
  },
  { id: 'discord-post', kind: 'tool', group: 'communication', icon: MessageCircleMore, label: 'automation.picker.action.discord-post', app: 'discord', make: () => ({ kind: 'tool', tool: 'discord.messages.post', input: { connectionId: '', channel: '', text: '' } }) },
  {
    id: 'asana-project',
    kind: 'tool',
    group: 'send-data',
    icon: FolderKanban,
    label: 'automation.picker.action.asana-project',
    app: 'asana',
    make: () => ({ kind: 'tool', tool: 'asana.projects.create', input: { connectionId: '', template: '', name: '{{contact.name}}', startInDays: 0 } }),
  },
  { id: 'asana-task', kind: 'tool', group: 'send-data', icon: ListTodo, label: 'automation.picker.action.asana-task', app: 'asana', make: () => ({ kind: 'tool', tool: 'asana.tasks.create', input: { connectionId: '', project: '', title: '' } }) },
  {
    id: 'basecamp-project',
    kind: 'tool',
    group: 'send-data',
    icon: Tent,
    label: 'automation.picker.action.basecamp-project',
    app: 'basecamp',
    make: () => ({ kind: 'tool', tool: 'basecamp.projects.create', input: { connectionId: '', template: '', name: '{{contact.name}}', startInDays: 0 } }),
  },
  { id: 'basecamp-todo', kind: 'tool', group: 'send-data', icon: ListTodo, label: 'automation.picker.action.basecamp-todo', app: 'basecamp', make: () => ({ kind: 'tool', tool: 'basecamp.todos.create', input: { connectionId: '', project: '', list: '', title: '' } }) },
  { id: 'log-call', kind: 'log-call', group: 'communication', icon: PhoneIncoming, label: 'automation.picker.action.log-call', make: () => ({ kind: 'log-call', direction: 'outbound', durationSeconds: 0 }) },
  { id: 'notion-page', kind: 'tool', group: 'send-data', icon: NotebookText, label: 'automation.picker.action.notion-page', app: 'notion', make: () => ({ kind: 'tool', tool: 'notion.pages.create', input: { connectionId: '', database: '', columns: [] } }) },
  { id: 'webhook', kind: 'webhook', group: 'send-data', icon: Webhook, label: 'automation.step.webhook', make: () => ({ kind: 'webhook', method: 'POST', url: '', headers: {}, body: CONTACT_BODY }) },
  { id: 'tool', kind: 'tool', group: 'send-data', icon: Wrench, label: 'automation.step.tool', make: () => ({ kind: 'tool', tool: '', input: {} }) },
  { id: 'if-else', kind: 'if-else', group: 'internal', icon: GitBranch, label: 'automation.step.if-else', make: () => ({ kind: 'if-else', branches: [{ id: 'yes', name: '', condition: { field: 'tags', op: 'contains', value: '' }, next: null }, { id: 'none', name: '', next: null }] }) },
  { id: 'wait', kind: 'wait', group: 'internal', icon: Hourglass, label: 'automation.step.wait', make: () => ({ kind: 'wait', for: { amount: 1, unit: 'days' } }) },
  { id: 'drip', kind: 'drip', group: 'internal', icon: Droplets, label: 'automation.picker.action.drip', make: () => ({ kind: 'drip', batchSize: 50, every: { amount: 1, unit: 'hours' } }) },
  { id: 'goal', kind: 'goal', group: 'internal', icon: Flag, label: 'automation.step.goal', make: () => ({ kind: 'goal', condition: { tag: '' }, whenUnmet: 'continue' }) },
  { id: 'router', kind: 'router', group: 'internal', icon: Route, label: 'automation.step.router', make: () => ({ kind: 'router', value: '', branches: [{ id: 'one', name: '', values: [], next: null }, { id: 'other', name: '', next: null }] }) },
  { id: 'split', kind: 'split', group: 'internal', icon: Split, label: 'automation.step.split', make: () => ({ kind: 'split', branches: [{ id: 'a', name: '', percent: 50, next: null }, { id: 'b', name: '', percent: 50, next: null }] }) },
  { id: 'ab-test', kind: 'ab-test', group: 'internal', icon: FlaskConical, label: 'automation.picker.action.ab-test', make: () => ({ kind: 'ab-test', goal: { event: 'reply', withinDays: 7 }, autoEnd: false, branches: [{ id: 'a', name: '', percent: 50, next: null }, { id: 'b', name: '', percent: 50, next: null }] }) },
  { id: 'goto', kind: 'goto', group: 'internal', icon: CornerDownRight, label: 'automation.step.goto', make: () => ({ kind: 'goto', target: '' }) },
  { id: 'add-to-workflow', kind: 'workflow', group: 'internal', icon: Workflow, label: 'automation.step.add-to-workflow', make: () => ({ kind: 'workflow', action: 'add', workflowIds: [] }) },
  { id: 'remove-from-workflow', kind: 'workflow', group: 'internal', icon: Workflow, label: 'automation.step.remove-from-workflow', make: () => ({ kind: 'workflow', action: 'remove', workflowIds: [] }) },
  { id: 'remove-from-all-workflows', kind: 'workflow', group: 'internal', icon: Workflow, label: 'automation.picker.action.remove-from-all-workflows', make: () => ({ kind: 'workflow', action: 'remove-from-all-others' }) },
  { id: 'number-formatter', kind: 'formatter', group: 'internal', icon: Hash, label: 'automation.picker.action.number-formatter', make: () => ({ kind: 'formatter', op: 'number.round', inputs: [''], options: {}, output: 'result' }) },
  { id: 'math', kind: 'formatter', group: 'internal', icon: Calculator, label: 'automation.picker.action.math', make: () => ({ kind: 'formatter', op: 'number.add', inputs: ['', ''], options: {}, output: 'result' }) },
  { id: 'formatter', kind: 'formatter', group: 'internal', icon: Type, label: 'automation.picker.action.text-formatter', make: () => ({ kind: 'formatter', op: 'text.upper', inputs: [''], options: {}, output: 'result' }) },
  { id: 'date-formatter', kind: 'formatter', group: 'internal', icon: FileText, label: 'automation.picker.action.date-formatter', make: () => ({ kind: 'formatter', op: 'date.format', inputs: [''], options: {}, output: 'result' }) },
  { id: 'array-formatter', kind: 'formatter', group: 'internal', icon: Brackets, label: 'automation.picker.action.array-formatter', make: () => ({ kind: 'formatter', op: 'list.join', inputs: [''], options: {}, output: 'result' }) },
  { id: 'loop', kind: 'loop', group: 'internal', icon: Repeat, label: 'automation.picker.action.loop', make: () => ({ kind: 'loop', times: 3, body: '' }) },
  { id: 'approval', kind: 'approval', group: 'internal', icon: ShieldCheck, label: 'automation.picker.action.approval', make: () => ({ kind: 'approval', approverIds: [], subject: '', waitHours: 24, branches: paths('approved', 'rejected', 'no-answer') }) },
  { id: 'code', kind: 'code', group: 'internal', icon: Code, label: 'automation.step.code', make: () => ({ kind: 'code', language: 'javascript', source: code, inputs: {}, allowHosts: [], secrets: {} }) },
  {
    id: 'custom-value',
    kind: 'tool',
    group: 'internal',
    icon: Database,
    label: 'automation.picker.action.custom-value',
    make: () => ({ kind: 'tool', tool: 'custom-values.update', input: { id: '', value: '' } }),
    fits: (step) => typeof inputField(step, 'id') === 'string' && inputField(step, 'name') === undefined,
  },
  { id: 'answer-agent', kind: 'answer-agent', group: 'ai', icon: MessageSquareReply, label: 'automation.step.answer-agent', make: () => ({ kind: 'answer-agent', worked: 'yes', rows: [] }) },
  { id: 'ai', kind: 'ai', group: 'ai', icon: Bot, label: 'automation.picker.action.ai-write', make: () => ({ kind: 'ai', task: 'write', prompt: '', writeTo: 'note' }) },
  { id: 'ai-summarise', kind: 'ai', group: 'ai', icon: Sparkles, label: 'automation.picker.action.ai-summarise', make: () => ({ kind: 'ai', task: 'summarise', source: 'latest-conversation', prompt: '', writeTo: 'note' }) },
  { id: 'ai-translate', kind: 'ai', group: 'ai', icon: Languages, label: 'automation.picker.action.ai-translate', make: () => ({ kind: 'ai', task: 'translate', source: 'latest-message', prompt: '', writeTo: 'note' }) },
  { id: 'ai-classify', kind: 'ai', group: 'ai', icon: Tags, label: 'automation.picker.action.ai-classify', make: () => ({ kind: 'ai', task: 'classify', source: 'latest-message', prompt: '', writeTo: 'note' }) },
  { id: 'ai-extract', kind: 'ai', group: 'ai', icon: Search, label: 'automation.picker.action.ai-extract', make: () => ({ kind: 'ai', task: 'extract', source: 'latest-message', prompt: '', fields: [] }) },
  { id: 'ai-decide', kind: 'ai', group: 'ai', icon: GitFork, label: 'automation.picker.action.ai-decide', make: () => ({ kind: 'ai', task: 'decide', source: 'latest-message', prompt: '' }) },
  { id: 'ai-agent', kind: 'ai', group: 'ai', icon: Bot, label: 'automation.picker.action.ai-agent', make: () => ({ kind: 'ai', task: 'agent', prompt: '', writeTo: 'note' }) },
  { id: 'ai-media', kind: 'ai', group: 'ai', icon: Image, label: 'automation.picker.action.ai-media', make: () => ({ kind: 'ai', task: 'media', prompt: '', media: { mode: 'image' }, writeTo: 'note' }) },
  {
    id: 'ai-agent-handoff',
    kind: 'ai',
    group: 'ai',
    icon: MessagesSquare,
    label: 'automation.picker.action.ai-agent-handoff',
    make: () => ({ kind: 'ai', task: 'agent', prompt: '', writeTo: 'note', agent: { liveAgentId: '' } }),
    fits: (step) => {
      const agent = step['agent'];
      return agent !== null && typeof agent === 'object' && typeof (agent as Record<string, unknown>)['liveAgentId'] === 'string';
    },
  },
  {
    id: 'ai-replies',
    kind: 'tool',
    group: 'ai',
    icon: BotOff,
    label: 'automation.picker.action.ai-replies',
    make: () => ({ kind: 'tool', tool: 'live-ai-agents.contact-switch.set', input: { contactId: CONTACT, on: false } }),
    fits: (step) => isContact(inputField(step, 'contactId')),
  },
  { id: 'book-appointment', kind: 'book-appointment', group: 'appointments', icon: CalendarPlus, label: 'automation.step.book-appointment', make: () => ({ kind: 'book-appointment', calendarId: '', when: 'next-open' }) },
  { id: 'appointment-status', kind: 'appointment-status', group: 'appointments', icon: CalendarCheck, label: 'automation.step.appointment-status', make: () => ({ kind: 'appointment-status', appointment: 'trigger', status: 'confirmed' }) },
  {
    id: 'booking-link',
    kind: 'tool',
    group: 'appointments',
    icon: Link,
    label: 'automation.picker.action.booking-link',
    make: () => ({ kind: 'tool', tool: 'calendars.links.create', input: { calendarId: '', contactId: CONTACT } }),
    fits: (step) => isContact(inputField(step, 'contactId')),
  },
  {
    id: 'appointment-note',
    kind: 'tool',
    group: 'appointments',
    icon: StickyNote,
    label: 'automation.picker.action.appointment-note',
    make: () => ({ kind: 'tool', tool: 'records.notes.create', input: { recordIds: [APPOINTMENT], body: '' } }),
    fits: (step) => onlyOne(inputField(step, 'recordIds'), APPOINTMENT),
  },
  { id: 'opportunity', kind: 'opportunity', group: 'opportunity', icon: CircleDollarSign, label: 'automation.step.opportunity', make: () => ({ kind: 'opportunity', pipelineId: '' }) },
  { id: 'remove-opportunity', kind: 'opportunity', group: 'opportunity', icon: Trash2, label: 'automation.picker.action.remove-opportunity', make: () => ({ kind: 'opportunity', action: 'remove', pipelineId: '' }) },
  { id: 'find-opportunity', kind: 'find-opportunity', group: 'opportunity', icon: SearchCheck, label: 'automation.picker.action.find-opportunity', make: () => ({ kind: 'find-opportunity', status: 'any', branches: paths('found', 'none') }) },
  {
    id: 'opportunity-owner',
    kind: 'tool',
    group: 'opportunity',
    icon: UserCheck,
    label: 'automation.picker.action.opportunity-owner',
    make: () => ({ kind: 'tool', tool: 'opportunities.owner.set', input: { recordId: '', ownerId: '' } }),
    fits: (step) => namesFound(inputField(step, 'recordId')) && inputField(step, 'ownerId') !== null,
  },
  {
    id: 'remove-opportunity-owner',
    kind: 'tool',
    group: 'opportunity',
    icon: UserX,
    label: 'automation.picker.action.remove-opportunity-owner',
    make: () => ({ kind: 'tool', tool: 'opportunities.owner.set', input: { recordId: '', ownerId: null } }),
    fits: (step) => namesFound(inputField(step, 'recordId')) && inputField(step, 'ownerId') === null,
  },
  {
    id: 'opportunity-add-followers',
    kind: 'tool',
    group: 'opportunity',
    icon: Users,
    label: 'automation.picker.action.opportunity-add-followers',
    make: () => ({ kind: 'tool', tool: 'opportunities.followers.add', input: { recordId: '', userIds: [] } }),
    fits: (step) => namesFound(inputField(step, 'recordId')),
  },
  {
    id: 'opportunity-remove-followers',
    kind: 'tool',
    group: 'opportunity',
    icon: UserMinus,
    label: 'automation.picker.action.opportunity-remove-followers',
    make: () => ({ kind: 'tool', tool: 'opportunities.followers.remove', input: { recordId: '', userIds: [] } }),
    fits: (step) => namesFound(inputField(step, 'recordId')),
  },
  {
    id: 'update-opportunity',
    kind: 'tool',
    group: 'opportunity',
    icon: Pencil,
    label: 'automation.picker.action.update-opportunity',
    make: () => ({ kind: 'tool', tool: 'opportunities.update', input: { id: '' } }),
    fits: (step) => namesFound(inputField(step, 'id')),
  },
  {
    id: 'move-opportunity',
    kind: 'tool',
    group: 'opportunity',
    icon: Route,
    label: 'automation.picker.action.move-opportunity',
    make: () => ({ kind: 'tool', tool: 'opportunities.move', input: { id: '', pipelineId: '' } }),
    fits: (step) => namesFound(inputField(step, 'id')),
  },
  {
    id: 'opportunity-status',
    kind: 'tool',
    group: 'opportunity',
    icon: CircleDollarSign,
    label: 'automation.picker.action.opportunity-status',
    make: () => ({ kind: 'tool', tool: 'opportunities.status.set', input: { id: '', status: 'won' } }),
    fits: (step) => namesFound(inputField(step, 'id')),
  },
  {
    id: 'remove-found-opportunity',
    kind: 'tool',
    group: 'opportunity',
    icon: Trash2,
    label: 'automation.picker.action.remove-found-opportunity',
    make: () => ({ kind: 'tool', tool: 'opportunities.delete', input: { id: '' } }),
    fits: (step) => namesFound(inputField(step, 'id')),
  },
  { id: 'invoice', kind: 'invoice', group: 'payments', icon: Receipt, label: 'automation.picker.action.invoice', make: () => ({ kind: 'invoice', document: 'invoice', items: [], channels: ['email'] }) },
  { id: 'estimate', kind: 'invoice', group: 'payments', icon: Receipt, label: 'automation.picker.action.estimate', make: () => ({ kind: 'invoice', document: 'estimate', items: [], channels: ['email'] }) },
  { id: 'charge', kind: 'charge', group: 'payments', icon: CreditCard, label: 'automation.picker.action.charge', make: () => ({ kind: 'charge', branches: paths('paid', 'failed', 'unknown') }) },
  {
    id: 'send-document',
    kind: 'tool',
    group: 'payments',
    icon: FilePen,
    label: 'automation.picker.action.send-document',
    make: () => ({ kind: 'tool', tool: 'payments.documents.create', input: { templateId: '', contactId: CONTACT } }),
    then: (firstId) => ({ kind: 'tool', tool: 'payments.documents.send', input: { ids: [foundBy(firstId)], channels: ['email'] } }),
    fits: (step) => isContact(inputField(step, 'contactId')),
  },
  {
    id: 'send-document-send',
    kind: 'tool',
    group: 'payments',
    icon: Send,
    label: 'automation.picker.action.send-document-send',
    unlisted: true,
    make: () => ({ kind: 'tool', tool: 'payments.documents.send', input: { ids: [], channels: ['email'] } }),
    fits: (step) => {
      const ids = inputField(step, 'ids');
      return Array.isArray(ids) && ids.length === 1 && namesFound(ids[0]) && ids[0] !== RECORD;
    },
  },
  { id: 'grant-offer', kind: 'offer-access', group: 'memberships', icon: Gift, label: 'automation.picker.action.grant-offer', make: () => ({ kind: 'offer-access', action: 'grant', offerId: '' }) },
  { id: 'revoke-offer', kind: 'offer-access', group: 'memberships', icon: Gift, label: 'automation.picker.action.revoke-offer', make: () => ({ kind: 'offer-access', action: 'revoke', offerId: '' }) },
  { id: 'award-badge', kind: 'badge', group: 'memberships', icon: Award, label: 'automation.picker.action.award-badge', make: () => ({ kind: 'badge', action: 'award', badgeId: '' }) },
  { id: 'revoke-badge', kind: 'badge', group: 'memberships', icon: Award, label: 'automation.picker.action.revoke-badge', make: () => ({ kind: 'badge', action: 'revoke', badgeId: '' }) },
  { id: 'grant-channel', kind: 'channel-access', group: 'memberships', icon: LockOpen, label: 'automation.picker.action.grant-channel', make: () => ({ kind: 'channel-access', action: 'grant', channelId: '' }) },
  { id: 'revoke-channel', kind: 'channel-access', group: 'memberships', icon: Lock, label: 'automation.picker.action.revoke-channel', make: () => ({ kind: 'channel-access', action: 'revoke', channelId: '' }) },
  {
    id: 'leaderboard-points',
    kind: 'tool',
    group: 'memberships',
    icon: Trophy,
    label: 'automation.picker.action.leaderboard-points',
    make: () => ({ kind: 'tool', tool: 'memberships.points.adjust', input: { contactId: CONTACT, points: 10 } }),
    fits: (step) => isContact(inputField(step, 'contactId')),
  },
  {
    id: 'issue-certificate',
    kind: 'tool',
    group: 'memberships',
    icon: GraduationCap,
    label: 'automation.picker.action.issue-certificate',
    make: () => ({ kind: 'tool', tool: 'memberships.certificates.issue', input: { templateId: '', contactIds: [CONTACT] } }),
    fits: (step) => onlyOne(inputField(step, 'contactIds'), CONTACT) || onlyOne(inputField(step, 'contactIds'), RECORD),
  },
  { id: 'add-affiliate', kind: 'affiliate', group: 'marketing', icon: Handshake, label: 'automation.picker.action.add-affiliate', make: () => ({ kind: 'affiliate', action: 'add', campaignId: '' }) },
  { id: 'update-affiliate', kind: 'affiliate', group: 'marketing', icon: Handshake, label: 'automation.picker.action.update-affiliate', make: () => ({ kind: 'affiliate', action: 'update', campaignId: '' }) },
  { id: 'remove-affiliate', kind: 'affiliate', group: 'marketing', icon: Handshake, label: 'automation.picker.action.remove-affiliate', make: () => ({ kind: 'affiliate', action: 'remove', campaignId: '' }) },
  { id: 'affiliate-sale', kind: 'affiliate', group: 'marketing', icon: Handshake, label: 'automation.picker.action.affiliate-sale', make: () => ({ kind: 'affiliate', action: 'record-sale', campaignId: '' }) },
  { id: 'refer-affiliate', kind: 'affiliate', group: 'marketing', icon: Handshake, label: 'automation.picker.action.refer-affiliate', make: () => ({ kind: 'affiliate', action: 'refer', campaignId: '' }) },
  {
    id: 'ad-conversion',
    kind: 'tool',
    group: 'marketing',
    icon: Megaphone,
    label: 'automation.picker.action.ad-conversion',
    make: () => ({ kind: 'tool', tool: 'ad-conversions.send', input: { adAccountId: '', contactId: CONTACT, name: '' } }),
    fits: (step) => isContact(inputField(step, 'contactId')),
  },
  { id: 'app-action', kind: 'app-action', group: 'apps', icon: Puzzle, label: 'automation.kind.app-action', make: () => ({ kind: 'app-action', appId: '', action: '', fields: {} }) },
] as const satisfies readonly StepChoice[];

type Unchosen = Exclude<StepKind, (typeof STEP_CHOICES)[number]['kind']>;
export const EVERY_KIND_CHOSEN: [Unchosen] extends [never] ? true : Unchosen = true;

export const STEP_GROUPS: readonly StepGroup[] = ['contact', 'communication', 'send-data', 'internal', 'ai', 'appointments', 'opportunity', 'payments', 'memberships', 'marketing'];

export const groupWords = (group: StepGroup): MessageKey => `automation.picker.group.${group}` as MessageKey;

function choiceOf(step: Step): StepChoice | undefined {
  const same = (STEP_CHOICES as readonly StepChoice[]).filter((c) => c.kind === step.kind);
  const keys = ['channel', 'action', 'op', 'task', 'document', 'tool'] as const;
  const preset = (c: StepChoice) => {
    const made = c.make();
    return keys.filter((k) => made[k] !== undefined && made[k] !== '');
  };
  const fitting = same.filter((c) => preset(c).every((k) => c.make()[k] === step[k]) && (c.fits === undefined || c.fits(step)));
  const weight = (c: StepChoice) => preset(c).length + (c.fits === undefined ? 0 : 1);
  return [...fitting].sort((a, b) => weight(b) - weight(a))[0] ?? same[0];
}

export function stepsOf(choice: StepChoice, me?: string): Step[] {
  const first: Step = { ...choice.make(me), id: newId(choice.id) };
  return choice.then ? [first, { ...choice.then(first.id), id: newId(choice.id) }] : [first];
}

export function choiceIdOf(step: Step): string | undefined {
  return choiceOf(step)?.id;
}

const KIND_ICON: Readonly<Record<string, LucideIcon>> = Object.fromEntries((STEP_CHOICES as readonly StepChoice[]).map((c) => [c.kind, c.icon]));

export function stepIcon(step: Step): LucideIcon {
  if (step.kind === 'send' && !['sms', 'email', 'whatsapp', 'facebook', 'instagram', 'live-chat'].includes(String(step['channel']))) return MessageSquare;
  return choiceOf(step)?.icon ?? KIND_ICON[step.kind] ?? Wrench;
}

const KIND_WORDS: Readonly<Record<string, MessageKey>> = {
  send: 'automation.step.send',
  'channel-window': 'automation.kind.channel-window',
  interactive: 'automation.kind.interactive',
  'comment-reply': 'automation.kind.comment-reply',
  call: 'automation.kind.call',
  'ai-call': 'automation.kind.ai-call',
  'voicemail-drop': 'automation.kind.voicemail-drop',
  'phone-menu': 'automation.kind.phone-menu',
  notify: 'automation.step.notify',
  task: 'automation.step.task',
  'manual-action': 'automation.step.manual-action',
  'copy-contact': 'automation.step.copy-contact',
  tags: 'automation.step.add-tag',
  update: 'automation.step.update',
  'find-create': 'automation.kind.find-create',
  assign: 'automation.step.assign',
  note: 'automation.step.note',
  delete: 'automation.step.delete',
  opportunity: 'automation.step.opportunity',
  'book-appointment': 'automation.step.book-appointment',
  'appointment-status': 'automation.step.appointment-status',
  'review-request': 'automation.kind.review-request',
  invoice: 'automation.kind.invoice',
  charge: 'automation.kind.charge',
  'offer-access': 'automation.kind.offer-access',
  badge: 'automation.kind.badge',
  'channel-access': 'automation.kind.channel-access',
  affiliate: 'automation.kind.affiliate',
  webhook: 'automation.step.webhook',
  workflow: 'automation.step.add-to-workflow',
  approval: 'automation.kind.approval',
  tool: 'automation.step.tool',
  'app-action': 'automation.kind.app-action',
  wait: 'automation.step.wait',
  'if-else': 'automation.step.if-else',
  goto: 'automation.step.goto',
  split: 'automation.step.split',
  'ab-test': 'automation.kind.ab-test',
  router: 'automation.step.router',
  loop: 'automation.kind.loop',
  goal: 'automation.step.goal',
  formatter: 'automation.step.formatter',
  code: 'automation.step.code',
  ai: 'automation.step.ai',
  'answer-agent': 'automation.step.answer-agent',
  'find-opportunity': 'automation.kind.find-opportunity',
  conversation: 'automation.kind.conversation',
  'log-call': 'automation.kind.log-call',
  drip: 'automation.kind.drip',
} satisfies Record<StepKind, MessageKey>;

export const STEP_KINDS = Object.keys(KIND_WORDS) as StepKind[];

export function kindWords(step: Step): MessageKey {
  if (step.kind === 'send' && !['sms', 'email', 'whatsapp', 'facebook', 'instagram', 'live-chat'].includes(String(step['channel']))) return 'automation.step.send';
  if (step.kind !== 'find-create') {
    const choice = choiceOf(step);
    if (choice) return choice.label;
  }
  return KIND_WORDS[step.kind] ?? 'automation.step.other';
}

export function exitsOf(step: Step): { branch: Branch | null; next: string | null }[] {
  if (step.branches && step.branches.length > 0) return step.branches.map((branch) => ({ branch, next: branch.next ?? null }));
  if (step.kind === 'goto') return [];
  return [{ branch: null, next: step.next ?? null }];
}

export const newId = (prefix: string): string => `${prefix}-${crypto.randomUUID().slice(0, 8)}`;

export function newKey(prefix: string, taken: ReadonlySet<string>): string {
  const base = prefix.replace(/[^A-Za-z0-9_-]/g, '-').slice(0, 40) || 'step';
  for (let n = 1; ; n++) {
    const id = `${base}-${n}`;
    if (!taken.has(id)) return id;
  }
}

export type TriggerGroup =
  | 'contact'
  | 'custom-objects'
  | 'events'
  | 'communication'
  | 'tickets'
  | 'appointments'
  | 'opportunities'
  | 'payments'
  | 'ecommerce'
  | 'documents'
  | 'courses'
  | 'communities'
  | 'affiliate'
  | 'social'
  | 'reputation'
  | 'ivr'
  | 'integrations'
  | 'apps'
  | 'other';

export interface TriggerChoice {
  id: string;
  kind: string;
  group: TriggerGroup;
  icon: LucideIcon;
  label: MessageKey;
  options?: Readonly<Record<string, unknown>>;
  starts?: Readonly<Record<string, unknown>>;
}

export const AGENT_TOOL = 'agent-tool.used';

const tc = (id: string, kind: string, group: TriggerGroup, icon: LucideIcon, options?: Record<string, unknown>): TriggerChoice => ({
  id,
  kind,
  group,
  icon,
  label: `automation.picker.trigger.${id}` as MessageKey,
  ...(options ? { options } : {}),
});

export const TRIGGER_CHOICES: readonly TriggerChoice[] = [
  tc('contact-created', 'contact.created', 'contact', UserPlus),
  tc('contact-changed', 'record.field-changed', 'contact', Pencil, { kind: 'contact' }),
  tc('tag-added', 'tag.added', 'contact', Tag, { kind: 'contact' }),
  tc('tag-removed', 'tag.removed', 'contact', Tags, { kind: 'contact' }),
  tc('contact-dnd', 'dnd.changed', 'contact', Bell),
  tc('engagement-score-changed', 'engagement-score.changed', 'contact', Gauge),
  tc('birthday', 'record.date', 'contact', Gift, { field: 'dateOfBirth', offsetDays: 0, at: '09:00', yearly: true }),
  tc('custom-date', 'record.date', 'contact', CalendarClock),
  tc('note-added', 'note.added', 'contact', NotebookPen, { kind: 'contact' }),
  tc('note-changed', 'note.changed', 'contact', NotebookPen, { kind: 'contact' }),
  tc('task-completed', 'task.completed', 'contact', ListChecks),
  tc('task-added', 'task.added', 'contact', ListPlus),
  tc('task-due', 'task.due', 'contact', Clock),
  tc('prospect-added', 'prospect.added-to-crm', 'contact', Building2),
  tc('record-created', 'record.created', 'custom-objects', Database),
  tc('records-linked', 'record.linked', 'custom-objects', Link2),
  tc('records-unlinked', 'record.unlinked', 'custom-objects', Unlink),
  { ...tc('agent-tool', AGENT_TOOL, 'events', Wrench), starts: { inputs: [], looksUp: false } },
  { ...tc('inbound-webhook', 'inbound-webhook', 'events', Webhook), starts: { mapping: { email: 'email', phone: 'phone', name: 'name' }, mayAddContacts: true } },
  { ...tc('supabase-row', 'inbound-webhook', 'integrations', Database), starts: { mapping: { email: 'record.email', phone: 'record.phone' }, keep: ['record.id', 'table'], mayAddContacts: true, requireSignature: false, secretHeader: 'x-webhook-secret', onceBy: 'record.id' } },
  tc('scheduler', 'schedule', 'events', CalendarClock),
  tc('form-submitted', 'form.submitted', 'events', ClipboardList),
  tc('survey-submitted', 'survey.answered', 'events', ClipboardList),
  tc('quiz-submitted', 'quiz.scored', 'events', Trophy),
  tc('webinar-attended', 'webinar.attended', 'events', Presentation),
  tc('webinar-missed', 'webinar.missed', 'events', VideoOff),
  tc('email-opened', 'email.opened', 'events', MailOpen),
  tc('email-clicked', 'email.clicked', 'events', MousePointerClick),
  tc('email-unsubscribed', 'email.unsubscribed', 'events', MailX),
  tc('email-delivered', 'email.event', 'events', MailCheck, { event: 'delivered' }),
  tc('email-bounced', 'email.event', 'events', MailWarning, { event: 'bounced' }),
  tc('email-complained', 'email.event', 'events', ShieldX, { event: 'complained' }),
  tc('trigger-link-clicked', 'trigger-link.clicked', 'events', Link),
  tc('page-viewed', 'page.viewed', 'events', Eye),
  tc('website-event', 'website.event', 'events', Globe),
  tc('missed-call', 'call.ended', 'events', PhoneMissed, { direction: 'inbound', outcome: 'missed' }),
  tc('call-details', 'call.ended', 'events', PhoneCall),
  tc('call-transcript', 'call.transcript-ready', 'events', FileText),
  tc('ai-handed-off', 'ai-agent.handed-off', 'events', Bot),
  tc('ai-followed-up', 'ai-agent.followed-up', 'events', Bot),
  tc('customer-replied', 'message.received', 'communication', MessageSquareReply),
  tc('inbound-email', 'message.received', 'communication', Inbox, { channel: 'email' }),
  tc('user-replied', 'message.user-replied', 'communication', MessagesSquare),
  tc('message-failed', 'message.failed', 'communication', MessageSquare),
  tc('ticket-opened', 'ticket.opened', 'tickets', Ticket),
  tc('ticket-status', 'ticket.status-changed', 'tickets', Ticket),
  tc('ticket-priority', 'ticket.priority-changed', 'tickets', Ticket),
  tc('ticket-assigned', 'ticket.assigned', 'tickets', UserCheck),
  tc('ticket-sla', 'ticket.sla-missed', 'tickets', Clock),
  tc('ticket-sla-warning', 'ticket.sla-warning', 'tickets', Clock),
  tc('appointment-booked', 'appointment.booked', 'appointments', CalendarPlus),
  tc('service-booked', 'appointment.booked', 'appointments', CalendarPlus, { itemKind: 'service' }),
  tc('rental-booked', 'appointment.booked', 'appointments', CalendarPlus, { itemKind: 'rental' }),
  tc('appointment-status', 'appointment.status-changed', 'appointments', CalendarCheck),
  tc('appointment-cancelled', 'appointment.cancelled', 'appointments', CalendarX),
  tc('appointment-rescheduled', 'appointment.rescheduled', 'appointments', CalendarClock),
  tc('class-place-opened', 'class.place-opened', 'appointments', CalendarCheck),
  tc('stage-changed', 'opportunity.stage-entered', 'opportunities', Route),
  tc('opportunity-status', 'opportunity.status-changed', 'opportunities', CircleDollarSign),
  tc('stale-opportunity', 'opportunity.stale', 'opportunities', Clock),
  tc('opportunity-created', 'record.created', 'opportunities', CirclePlus, { kind: 'opportunity' }),
  tc('opportunity-changed', 'record.field-changed', 'opportunities', Pencil, { kind: 'opportunity' }),
  tc('opportunity-date', 'record.date', 'opportunities', CalendarClock, { kind: 'opportunity' }),
  tc('invoice-paid', 'invoice.paid', 'payments', Receipt),
  tc('subscription-failed', 'subscription.payment-failed', 'payments', CreditCard),
  tc('payment-received', 'payment.received', 'payments', Banknote),
  tc('invoice-payment-failed', 'invoice.payment-failed', 'payments', Receipt),
  tc('invoice-sent', 'invoice.changed', 'payments', Send, { change: 'sent' }),
  tc('invoice-partly-paid', 'invoice.changed', 'payments', Banknote, { change: 'partly-paid' }),
  tc('invoice-overdue', 'invoice.changed', 'payments', Clock, { change: 'overdue' }),
  tc('invoice-voided', 'invoice.changed', 'payments', FileX, { change: 'voided' }),
  tc('invoice-closed', 'invoice.changed', 'payments', FileX, { change: 'closed' }),
  tc('invoice-viewed', 'invoice.changed', 'payments', Eye, { change: 'viewed' }),
  tc('estimate-sent', 'estimate.changed', 'payments', Send, { change: 'sent' }),
  tc('estimate-viewed', 'estimate.changed', 'payments', Eye, { change: 'viewed' }),
  tc('estimate-accepted', 'estimate.changed', 'payments', FileCheck, { change: 'accepted' }),
  tc('estimate-declined', 'estimate.changed', 'payments', FileX, { change: 'declined' }),
  tc('subscription-created', 'subscription.changed', 'payments', CreditCard, { change: 'created' }),
  tc('subscription-ended', 'subscription.changed', 'payments', CreditCard, { change: 'ended' }),
  tc('subscription-unpaid', 'subscription.changed', 'payments', CreditCard, { change: 'unpaid' }),
  tc('subscription-recovered', 'subscription.changed', 'payments', RefreshCw, { change: 'recovered' }),
  tc('subscription-moved', 'subscription.changed', 'payments', ArrowRightLeft, { change: 'moved' }),
  tc('refund', 'refund.made', 'payments', CircleDollarSign),
  tc('coupon-redeemed', 'coupon.redeemed', 'payments', Tag),
  tc('coupon-exhausted', 'coupon.exhausted', 'payments', Tag),
  tc('coupon-expired', 'coupon.expired', 'payments', Clock),
  tc('order-submitted', 'order.placed', 'ecommerce', ShoppingBag),
  tc('order-fulfilled', 'order.fulfilled', 'ecommerce', ShoppingBag),
  tc('abandoned-checkout', 'checkout.abandoned', 'ecommerce', ShoppingCart),
  tc('added-to-cart', 'cart.added', 'ecommerce', ShoppingCart),
  tc('product-viewed', 'product.viewed', 'ecommerce', Eye),
  tc('product-review-submitted', 'product-review.submitted', 'ecommerce', Star),
  tc('document-viewed', 'document.viewed', 'documents', Eye),
  tc('document-signed', 'document.signed', 'documents', FilePen),
  tc('document-completed', 'document.completed', 'documents', FileCheck),
  tc('document-declined', 'document.declined', 'documents', FileX),
  tc('document-expired', 'document.expired', 'documents', Clock),
  tc('offer-granted', 'offer.granted', 'courses', Gift),
  tc('course-completed', 'course.completed', 'courses', BookOpen),
  tc('lesson-completed', 'lesson.completed', 'courses', BookCheck),
  tc('course-started', 'course.started', 'courses', BookPlus),
  tc('module-started', 'module.started', 'courses', FolderOpen),
  tc('module-completed', 'module.completed', 'courses', FolderCheck),
  tc('lesson-started', 'lesson.started', 'courses', CirclePlay),
  tc('offer-removed', 'offer.removed', 'courses', BookX),
  tc('visits-low', 'visits.low', 'courses', Ticket),
  tc('visits-ending', 'visits.ending', 'courses', Ticket),
  tc('visits-ended', 'visits.ended', 'courses', Ticket),
  tc('new-signup', 'member.added', 'courses', UserPlus),
  tc('portal-file', 'portal.file-uploaded', 'courses', Upload),
  tc('certificate-issued', 'certificate.issued', 'courses', Award),
  tc('badge-awarded', 'badge.awarded', 'courses', Award),
  tc('portal-login', 'portal.signed-in', 'courses', LogIn),
  tc('group-joined', 'group.joined', 'communities', Users),
  tc('group-post', 'group.post-created', 'communities', MessagesSquare),
  tc('channel-access-granted', 'channel.access-granted', 'communities', LockOpen),
  tc('channel-access-revoked', 'channel.access-revoked', 'communities', Lock),
  tc('group-comment', 'group.comment-created', 'communities', MessageSquarePlus),
  tc('group-join-requested', 'group.join-requested', 'communities', UserPlus),
  tc('portal-access-removed', 'member.removed', 'communities', UserX),
  tc('leaderboard-level', 'leaderboard.level', 'communities', Trophy),
  tc('group-join-declined', 'group.join-declined', 'communities', UserMinus),
  tc('affiliate-sale', 'affiliate.sale', 'affiliate', HandCoins),
  tc('affiliate-referral', 'affiliate.referral', 'affiliate', Handshake),
  tc('affiliate-created', 'affiliate.created', 'affiliate', UserPlus),
  tc('affiliate-enrolled', 'affiliate.enrolled', 'affiliate', UserCheck),
  tc('post-comment', 'social-comment.received', 'social', MessageCircle),
  tc('lead-form', 'lead-form.submitted', 'social', Megaphone),
  tc('social-post-published', 'social-post.published', 'social', Send),
  tc('social-post-failed', 'social-post.failed', 'social', Send),
  tc('social-post-approved', 'social-post.approved', 'social', Send),
  tc('social-post-drafted', 'social-post.drafted', 'social', Send),
  tc('review-received', 'review.received', 'reputation', Star),
  tc('video-testimonial', 'video-testimonial.received', 'reputation', Video),
  tc('phone-menu-reached', 'phone-menu.reached', 'ivr', PhoneForwarded),
  tc('phone-menu-option', 'phone-menu.option', 'ivr', PhoneForwarded),
  tc('slack-message', 'slack.message', 'integrations', Hash),
  tc('sentry-issue', 'sentry.issue', 'integrations', Bug),
  tc('linear-status', 'linear.status-changed', 'integrations', SquareKanban),
  tc('asana-task-completed', 'asana.task-completed', 'integrations', ListTodo),
  tc('app-event', 'app.event', 'apps', Puzzle),
];

export const TRIGGER_GROUPS: readonly TriggerGroup[] = [
  'contact',
  'custom-objects',
  'events',
  'communication',
  'tickets',
  'appointments',
  'opportunities',
  'payments',
  'ecommerce',
  'documents',
  'courses',
  'communities',
  'affiliate',
  'social',
  'reputation',
  'ivr',
  'integrations',
  'other',
];

export const triggerGroupWords = (group: TriggerGroup): MessageKey => `automation.picker.triggerGroup.${group}` as MessageKey;

export function takesSupabaseRows({ kind, options }: Pick<Trigger, 'kind' | 'options'>): boolean {
  if (kind !== 'inbound-webhook' || options['secretHeader'] == null) return false;
  const mapping = (options['mapping'] ?? {}) as Record<string, unknown>;
  return [mapping['email'], mapping['phone'], options['onceBy']].some((path) => typeof path === 'string' && path.startsWith('record.'));
}

export const TRIGGER_VALUES: Readonly<Record<string, readonly string[]>> = {
  'ticket-status': ['open', 'waiting', 'solved', 'closed'],
  'ticket-priority': ['low', 'normal', 'high', 'urgent'],
  'sla-target': ['response', 'resolution'],
  'booking-item': ['appointment', 'service', 'rental'],
  'booking-by': ['contact', 'business'],
  'call-type': ['human', 'ai'],
  'handoff-outcome': ['person', 'waiting', 'agent', 'ticket'],
  direction: ['inbound', 'outbound'],
  'call-outcome': ['answered', 'missed', 'voicemail', 'busy', 'failed', 'blocked'],
  'opportunity-status': ['open', 'won', 'lost', 'abandoned'],
  side: ['from', 'to'],
  'subscription-change': ['created', 'ended', 'unpaid', 'recovered', 'moved'],
  'email-event': ['delivered', 'bounced', 'complained'],
  'invoice-change': ['sent', 'partly-paid', 'overdue', 'voided', 'closed', 'viewed'],
  'estimate-change': ['sent', 'viewed', 'accepted', 'declined'],
  'score-crossing': ['above', 'below'],
  'prospect-source': ['manual', 'provider'],
  'issue-change': ['new', 'returned', 'resolved'],
  'issue-level': ['fatal', 'error', 'warning', 'info', 'debug'],
  'linear-status': ['triage', 'backlog', 'unstarted', 'started', 'completed', 'canceled', 'duplicate'],
};

const RECORD_CHANGED = tc('record-changed', 'record.field-changed', 'custom-objects', Pencil);

export function triggerChoiceOf(trigger: Pick<Trigger, 'kind' | 'options'>): TriggerChoice | undefined {
  if (takesSupabaseRows(trigger)) return TRIGGER_CHOICES.find((c) => c.id === 'supabase-row');
  const same = TRIGGER_CHOICES.filter((c) => c.kind === trigger.kind);
  return same.find((c) => c.options && Object.entries(c.options).every(([k, v]) => trigger.options[k] === v)) ?? same.find((c) => !c.options) ?? (trigger.kind === RECORD_CHANGED.kind ? RECORD_CHANGED : same[0]);
}

export function triggerIcon(trigger: Pick<Trigger, 'kind' | 'options'>): LucideIcon {
  return triggerChoiceOf(trigger)?.icon ?? Zap;
}

export function nameOf(definition: Definition, id: string, t: Translate): string | null {
  const step = definition.steps.find((s) => s.id === id);
  if (step) return step.name || t(kindWords(step));
  const trigger = definition.triggers.find((tr) => tr.id === id);
  if (!trigger) return null;
  const choice = triggerChoiceOf(trigger);
  return trigger.name || (choice ? t(choice.label) : t('automation.editor.trigger'));
}

