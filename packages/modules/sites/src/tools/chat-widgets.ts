// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { EXAMPLE_ID, Id, changed, dbOf, invalid, kept, listKey, notFound, one, placeOf, readCursor, recordTool, rows, writeCursor, type Place, type RecordUndoTarget } from '@mados/record-core';
import { safeUrl } from '@mados/shared';
import { queryBoolean } from '@mados/tools';
import { ToolError, sameValue, uuidv7, type AnyTool, type ToolContext } from '@mados/tools';
import type { ClientBase } from 'pg';
import * as z from 'zod';
import { CHAT_TYPES, DEFAULT_DESIGN, OFFERED_CHANNELS, PALETTES, designOf, starterDesign, type ChatDesign, type ChatType } from '../chat-design.ts';
import { nowIso, type Deps } from '../deps.ts';
import type { BuiltFile } from '../render/render.ts';
import { Instant } from '../schemas.ts';
import { refuse } from '../save.ts';
import { MODULE, loadProject } from '../store.ts';
import { BoundedLocalDate, isTimeZone } from '@mados/shared/local-time';

export const WIDGET_KIND = 'sites-chat-widget';
const CONNECT = 'channel-accounts.connect';
const AGENT_GET = 'live-ai-agents.get';
const AGENT_CHANNELS = 'live-ai-agents.channels.set';
const CONFIGURE = 'live-chat.widgets.configure';
const ACCOUNTS = 'channel-accounts.list';
const DEFAULT_NAME = 'Website chat';
const ACCOUNT_GET = 'channel-accounts.get';

export const ChatTypeSchema = z.enum(CHAT_TYPES);
const SpamAction = z.enum(['tag', 'tag-dnd-sms', 'tag-dnd-email', 'tag-dnd-both']);
const HandoffAccounts = z.object({
  whatsapp: Id.nullable().optional(),
  facebook: Id.nullable().optional(),
  instagram: Id.nullable().optional(),
  facebookPage: z
    .string()
    .trim()
    .regex(/^[A-Za-z0-9.]{3,80}$/, "the Page's username or id, as in m.me/<username>")
    .nullable()
    .optional(),
});
type HandoffChannel = 'whatsapp' | 'facebook' | 'instagram';
interface Channels {
  whatsapp: string | null;
  facebook: string | null;
  instagram: string | null;
  facebookPage: string | null;
}
const NO_CHANNELS: Channels = { whatsapp: null, facebook: null, instagram: null, facebookPage: null };
interface Links {
  whatsapp: string | null;
  facebook: string | null;
  instagram: string | null;
}
const NO_LINKS: Links = { whatsapp: null, facebook: null, instagram: null };
const HANDOFF_NAMES: Record<HandoffChannel, string> = { whatsapp: 'WhatsApp number', facebook: 'Facebook Page', instagram: 'Instagram account' };
const HANDOFF_CHANNELS = ['whatsapp', 'facebook', 'instagram'] as const;

function linkFor(channel: HandoffChannel, address: string | null, facebookPage: string | null): string | null {
  const at = address?.trim() ?? '';
  if (channel === 'whatsapp') return /\d/.test(at) ? `https://wa.me/${at.replace(/\D/g, '')}` : null;
  if (channel === 'instagram') return at.startsWith('@') ? `https://ig.me/m/${encodeURIComponent(at.slice(1))}` : null;
  return facebookPage ? `https://m.me/${encodeURIComponent(facebookPage)}` : null;
}

function handoffsWanted(type: ChatType, offered: readonly string[]): HandoffChannel[] {
  return HANDOFF_CHANNELS.filter((channel) => type === channel || (type === 'all-in-one' && offered.includes(channel)));
}

function handoffUnset(type: ChatType, channels: Channels): HandoffChannel | null {
  const own = HANDOFF_CHANNELS.find((channel) => channel === type);
  return own !== undefined && channels[own] === null ? own : null;
}

const answersVisitors = (state: Pick<WidgetState, 'deletedAt' | 'type' | 'channels'>): boolean => state.deletedAt === null && handoffUnset(state.type, state.channels) === null;

const connectFirst = (channel: HandoffChannel) => invalid('type', `Connect a ${HANDOFF_NAMES[channel]} in Settings › Channels first; the chat hands visitors to it.`);

const LocalTime = z.string().regex(/^([01]\d|2[0-3]):[0-5]\d$/);
const Window = z.object({ opens: LocalTime, closes: z.union([LocalTime, z.literal('24:00')]) });
const TimeZone = z.string().refine(isTimeZone, 'a named IANA time zone, such as Europe/London');
export const OfficeHours = z.object({
  timeZone: TimeZone,
  weekly: z.array(z.object({ day: z.enum(['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun']), windows: z.array(Window).min(1) })).max(7),
  exceptions: z.array(z.object({ date: BoundedLocalDate, windows: z.array(Window) })).max(366).default([]),
});
type OfficeHours = z.infer<typeof OfficeHours>;

const PreChat = z.array(z.enum(['name', 'email', 'phone'])).max(3);
const Color = z.string().regex(/^#[0-9a-fA-F]{6}$/, 'a colour as #rrggbb, such as #2563eb');
const AgentMode = z.enum(['off', 'always', 'outside-hours']);

const Words = (max: number) => z.string().trim().min(1).max(max);
const Optional = (max: number) => z.string().trim().max(max).nullable();
const Picture = z.string().trim().max(2_000).refine((url) => safeUrl(url) !== null, 'a web address, such as https://www.example.com/logo.png').nullable();
const PagePattern = z.string().trim().min(1).max(300).regex(/^\S+$/, 'a page path or address with no spaces, such as /pricing, /blog/* or shop.example.com/*');
const Seconds = z.number().int().min(0).max(600);
const Minutes = z.number().int().min(1).max(1_440);
const WebLink = z.string().trim().max(2_000).refine((url) => safeUrl(url) !== null, 'a web address, such as https://www.example.com').nullable();
const Pixels = z.number().int().min(200).max(1_200);

export const Design = z.object({
  theme: z.enum(['light', 'dark', 'auto']).describe("light, dark, or auto (the visitor's own setting)"),
  position: z.enum(['right', 'left']).describe('the side of the page it sits on'),
  vertical: z.enum(['bottom', 'middle', 'top']).describe('where on that side: the bottom corner (the default), the middle, or the top corner'),
  placement: z.enum(['sticky', 'inline']).describe("sticky: fixed in a corner of the page; inline: drawn open within the page, where its code or an element with data-chat-widget=\"<widget key>\" is"),
  offsetX: z.number().int().min(0).max(200).describe('pixels from the side of the page'),
  offsetY: z.number().int().min(0).max(200).describe('pixels from the bottom of the page'),
  launcherIcon: z.enum(['chat', 'message', 'help', 'headset', 'avatar', 'bubbles', 'square', 'dots', 'custom']).describe("the launcher's picture: one of ours, avatarUrl, or iconUrl (custom)"),
  iconUrl: Picture.describe("the launcher's own picture, for launcherIcon custom"),
  palette: z.enum(['blue', 'teal', 'tan', 'golden', 'lavender', 'custom']).describe('the preset colour theme it was given (each puts its colour on the widget, color); custom: its own colours'),
  launcherShape: z.enum(['circle', 'rounded', 'square']),
  launcherSize: z.enum(['small', 'medium', 'large']),
  launcherText: Optional(40).describe("words beside the launcher's picture, making it a pill; null for the picture alone"),
  panelSize: z.enum(['compact', 'standard', 'large']).describe("the chat window's size on a computer while dimension is auto (standard: 340 by 625 pixels; a phone's fills the screen)"),
  dimension: z.enum(['auto', 'custom']).describe('auto: the window sized by panelSize; custom: width by height'),
  width: Pixels.describe("the window's width in pixels, for dimension custom"),
  height: Pixels.describe("the window's height in pixels, for dimension custom"),
  font: z.enum(['system', 'page', 'serif', 'rounded', 'mono']).describe("the typeface; page: the website's own"),
  corners: z.enum(['square', 'soft', 'round']),
  headerColor: Color.nullable().describe("the header's colour; null: the widget's colour"),
  replyColor: Color.nullable().describe("the colour of the team's and agent's replies; null: the theme's"),
  logoUrl: Picture.describe('the logo in the header'),
  avatarUrl: Picture.describe("the team's or agent's picture beside replies and the prompt"),
  avatarOn: z.boolean().describe('whether the avatar shows'),
  avatarAlt: Words(120).describe("the avatar's words for a screen reader"),
  title: Words(60).describe("the header's title"),
  subtitle: Optional(120).describe("the header's second line"),
  teamName: Words(40).describe("who a person's replies are from"),
  aiName: Words(40).describe("who a Live AI agent's replies are from"),
  customCss: z.string().max(20_000).nullable().describe("CSS of the business's own, which styles the widget only and never the page"),
  prompt: Optional(300).describe('the welcome message beside the launcher before the chat opens; null for none'),
  promptOn: z.boolean().describe('whether the prompt shows (its words stay while off)'),
  promptStyle: z.enum(['avatar', 'plain']).describe('the prompt with the avatar beside it, or plain'),
  returningPrompt: Optional(300).describe('the prompt for a visitor who has chatted before, {{name}} their name (left out when unknown); null: the prompt'),
  promptDelaySeconds: Seconds.describe('seconds after the launcher shows before the prompt does'),
  quickReplies: z.array(z.string().trim().min(1).max(80)).max(6).describe('buttons a visitor taps to send that message, shown until they write'),
  formIntro: Words(300).describe("the pre-chat form's first line"),
  optionalFields: z.array(z.enum(['name', 'email', 'phone'])).max(3).describe('pre-chat fields a visitor may leave empty; the rest are required'),
  nameLabel: Words(40),
  emailLabel: Words(40),
  phoneLabel: Words(40),
  startLabel: Words(40).describe("the pre-chat form's button"),
  successMessage: Optional(500).describe('said once the pre-chat form is sent; null for nothing'),
  placeholder: Words(80).describe("the message box's hint"),
  sendLabel: Words(30),
  typingText: Words(40),
  awayStatus: Words(200).describe("the header's line while the team is away"),
  legalText: Optional(500).describe('a line under the form and the message box, such as the privacy policy (markdown links); null for none'),
  consent: z
    .object({
      wording: z.string().trim().min(1).max(1_000).describe('the exact words beside the box, kept with each consent it records'),
      channel: z.enum(['sms', 'email']).describe('what a tick consents to: texts to the phone typed, or email to the address typed (that field must be on the form)'),
      purpose: z.union([z.literal('marketing'), z.string().regex(/^informational:[a-z0-9-]+$/)]).describe('marketing, or informational:<kind>'),
      required: z.boolean().describe('the form needs it ticked'),
      ticked: z.boolean().describe('it starts ticked'),
    })
    .nullable()
    .describe("the pre-chat form's consent box, recorded in the consent ledger for the phone or email typed; null for none"),
  consentNeeded: Words(120).describe('what the form says when a required box is not ticked'),
  attachments: z.boolean().describe('a visitor may send pictures and PDFs (at most 5 a message, 10 MB each)'),
  voiceNotes: z.boolean().describe('a visitor may record and send voice notes (10 MB each)'),
  attachLabel: Words(60),
  rating: z.boolean().describe('a visitor may rate the chat thumbs up or down once someone answered; the figures count them'),
  rateText: Words(80),
  ratedText: Words(120),
  devices: z.array(z.enum(['desktop', 'mobile'])).min(1).max(2).describe('the devices it shows on: a computer, a phone (a screen under 768 pixels wide), or both'),
  pagesShown: z.array(PagePattern).max(50).describe('the pages it shows on (a path such as /pricing, or an address with its host; * for anything); none: every page'),
  pagesHidden: z.array(PagePattern).max(50).describe('the pages it never shows on, whatever pagesShown says'),
  trigger: z.enum(['load', 'delay', 'scroll', 'exit']).describe('when the launcher appears: at once, after triggerSeconds, once triggerPercent of the page is scrolled, or as the pointer leaves the page (after triggerSeconds on a phone)'),
  triggerSeconds: Seconds,
  triggerPercent: z.number().int().min(1).max(100),
  autoOpenSeconds: Seconds.nullable().describe('opens the chat by itself this many seconds after it shows; null never'),
  oncePerVisitor: z.boolean().describe('the prompt and the opening by itself happen once per visitor, not on every page'),
  hideWhenAway: z.boolean().describe('shows nothing while the office hours are closed and no Live AI agent answers, unless the visitor already has a chat'),
  sound: z.boolean().describe('a short sound when a reply arrives'),
  contactForm: z.boolean().describe('whether the contact form shows (its fields are preChat; off asks nothing)'),
  messageLabel: Words(40).describe("the SMS / Email form's message box label"),
  liveMessage: Optional(500).describe("said after the visitor's first message while a person is to answer; null for nothing"),
  liveWelcome: Optional(500).describe('said as a person first answers; null for nothing'),
  idleMinutes: Minutes.nullable().describe('minutes the visitor may stay quiet after an answer before idleMessage shows; null never'),
  idleMessage: Words(500),
  closeMinutes: Minutes.nullable().describe('minutes without a message, once the visitor wrote, before the chat ends in the widget with closedMessage (then the restart card); null never'),
  closedMessage: Words(500),
  redirectOn: z.boolean().describe('a message with a link button after the contact form (redirectUrl required while on)'),
  redirectText: Words(300),
  redirectLabel: Words(60),
  redirectUrl: WebLink,
  loadOnInteraction: z.boolean().describe("waits for the visitor's first scroll, click, touch or key (or 8 seconds) before it loads"),
  brandingOn: z.boolean().describe('the agency\'s own "Powered by" line instead of the Brand\'s (brandingUrl required while on)'),
  brandingTitle: Words(40),
  brandingName: Optional(80),
  brandingUrl: WebLink,
  endedText: Words(200).describe('the line once the chat has ended'),
  feedbackTitle: Words(40),
  restartText: Words(120),
  restartLabel: Words(40),
  ackIcon: z.enum(['chat', 'smile', 'check']).describe('the picture beside the feedback card'),
  ackColor: Color.describe("the feedback card picture's circle colour"),
  language: z.enum(['en-US']).describe('the widget\'s language (English only for now)'),
  channelsOffered: z.array(z.enum(OFFERED_CHANNELS)).min(1).max(5).describe('what an All-in-one widget offers (a hand-off only once its Channel account is set)'),
}) satisfies z.ZodType<ChatDesign>;

const DesignChange = Design.partial();

function designWith(was: ChatDesign, change: { [K in keyof ChatDesign]?: ChatDesign[K] | undefined } | undefined): ChatDesign {
  const next: Record<string, unknown> = { ...was, ...Object.fromEntries(Object.entries(change ?? {}).filter(([, value]) => value !== undefined)) };
  for (const [name, value] of Object.entries(next)) {
    if (value === '' && (DEFAULT_DESIGN as unknown as Record<string, unknown>)[name] === null) next[name] = null;
    else if (name.endsWith('Color') && typeof value === 'string') next[name] = value.toLowerCase();
  }
  return next as unknown as ChatDesign;
}

export const Widget = z.object({
  id: Id,
  name: z.string(),
  channelAccountId: Id,
  widgetKey: z.string(),
  installCode: z.string(),
  allowedHosts: z.array(z.string()),
  projectIds: z.array(Id),
  preChat: PreChat,
  greeting: z.string().nullable(),
  officeHours: OfficeHours.nullable(),
  awayMessage: z.string().nullable(),
  agentId: Id.nullable(),
  agentMode: AgentMode,
  aiNotice: z.string().nullable(),
  color: z.string().nullable(),
  design: Design,
  type: ChatTypeSchema,
  channels: z.object({ whatsapp: Id.nullable(), facebook: Id.nullable(), instagram: Id.nullable(), facebookPage: z.string().nullable() }),
  links: z.object({ whatsapp: z.string().nullable(), facebook: z.string().nullable(), instagram: z.string().nullable() }),
  spam: z.boolean(),
  spamAction: SpamAction,
  previewUrl: z.string(),
});

export const ListedWidget = Widget.extend({ status: z.enum(['active', 'off']), createdAt: Instant, updatedAt: Instant, deletedAt: Instant.nullable() });

export const ChatDefinition = z.object({
  type: ChatTypeSchema,
  preChat: PreChat,
  greeting: z.string().max(500).nullable(),
  officeHours: OfficeHours.nullable(),
  awayMessage: z.string().max(1_000).nullable(),
  aiNotice: z.string().max(500).nullable(),
  color: Color.nullable(),
  spam: z.boolean(),
  spamAction: SpamAction,
  design: DesignChange.optional().describe('its design; left out, or a field left out, takes the default'),
});
type ChatDefinition = z.output<typeof ChatDefinition>;

const COPIED = { snapshots: 'copy', sharedItems: 'not-applicable', reason: 'Snapshots copy chat widgets; each copy is its own live-chat Channel account.' } as const;

interface WidgetState {
  name: string;
  allowedHosts: string[];
  projectIds: string[];
  preChat: ('name' | 'email' | 'phone')[];
  greeting: string | null;
  officeHours: OfficeHours | null;
  awayMessage: string | null;
  agentId: string | null;
  agentMode: 'off' | 'always' | 'outside-hours';
  aiNotice: string | null;
  color: string | null;
  design: ChatDesign;
  type: ChatType;
  channels: Channels;
  links: Links;
  spam: boolean;
  spamAction: z.infer<typeof SpamAction>;
  deletedAt: string | null;
}

interface WidgetRow {
  id: string;
  channel_account_id: string;
  widget_key: string;
  state: WidgetState;
  version: string;
  created_at: Date;
  updated_at: Date;
}

const SELECT = 'SELECT id, channel_account_id, widget_key, state, version::text AS version, created_at, updated_at FROM sites_chat_widgets';

type Later = 'awayMessage' | 'color' | 'design' | 'type' | 'channels' | 'links' | 'spam' | 'spamAction';
type StoredRow = Omit<WidgetRow, 'state'> & { state: Omit<WidgetState, Later> & Partial<Pick<WidgetState, Later>> };

const stateOf = (state: StoredRow['state']): WidgetState => ({
  ...state,
  awayMessage: state.awayMessage ?? null,
  color: state.color ?? null,
  design: designOf(state.design),
  type: state.type !== undefined && (CHAT_TYPES as readonly string[]).includes(state.type) ? state.type : 'live',
  channels: { ...NO_CHANNELS, ...state.channels },
  links: { ...NO_LINKS, ...state.links },
  spam: state.spam ?? false,
  spamAction: state.spamAction ?? 'tag',
});

const fits = <T>(schema: z.ZodType<T>, value: unknown, fallback: T): T => {
  const parsed = schema.safeParse(value);
  return parsed.success ? parsed.data : fallback;
};

function definitionOf(state: WidgetState): ChatDefinition {
  const shape = Design.shape as Record<string, z.ZodType>;
  const design = Object.fromEntries(Object.entries(state.design).filter(([field, value]) => shape[field]?.safeParse(value).success === true)) as ChatDefinition['design'];
  return {
    type: state.type,
    preChat: fits(PreChat, state.preChat, []),
    greeting: fits(ChatDefinition.shape.greeting, state.greeting, null),
    officeHours: fits(OfficeHours.nullable(), state.officeHours, null),
    awayMessage: fits(ChatDefinition.shape.awayMessage, state.awayMessage, null),
    aiNotice: fits(ChatDefinition.shape.aiNotice, state.aiNotice, null),
    color: fits(Color.nullable(), state.color, null),
    spam: state.spam,
    spamAction: state.spamAction,
    design,
  };
}

async function loadWidget(db: ClientBase, place: Place, id: string, lock = false): Promise<WidgetRow | undefined> {
  const row = await one<StoredRow>(db, `${SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 ${lock ? 'FOR UPDATE' : ''}`, [place.subAccountId, place.accountId, id]);
  return row ? { ...row, state: stateOf(row.state) } : undefined;
}

export async function widgetChannelOf(db: ClientBase, place: Place, id: string): Promise<string | null> {
  const row = await loadWidget(db, place, id);
  return row && row.state.deletedAt === null ? row.channel_account_id : null;
}

async function writeWidget(db: ClientBase, place: Place, id: string, state: WidgetState): Promise<number> {
  const saved = await one<{ version: string }>(db, 'UPDATE sites_chat_widgets SET state = $4, version = version + 1, updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version', [
    place.subAccountId,
    place.accountId,
    id,
    JSON.stringify(state),
  ]);
  return Number(saved?.version ?? 0);
}

async function configure(context: ToolContext, channelAccountId: string, state: WidgetState): Promise<void> {
  const form = state.design.contactForm;
  const set = await context.tools.call(CONFIGURE, {
    channelAccountId,
    allowedHosts: state.allowedHosts,
    preChat: form ? state.preChat : [],
    greeting: state.greeting,
    officeHours: state.officeHours,
    awayMessage: state.awayMessage,
    agentMode: state.agentMode,
    aiNotice: state.aiNotice,
    color: state.color,
    attachments: state.design.attachments,
    voiceNotes: state.design.voiceNotes,
    rating: state.design.rating,
    consent: form ? state.design.consent : null,
    spam: state.spam,
    spamAction: state.spamAction,
    open: answersVisitors(state),
  });
  if (!set.ok) throw new ToolError(set.error);
}

export const widgetUndoTargets: Readonly<Record<string, RecordUndoTarget>> = {
  [WIDGET_KIND]: {
    includes: [CONFIGURE],
    async lockVersion(db, place, id) {
      const row = await loadWidget(db, place, id, true);
      return row ? Number(row.version) : null;
    },
    async restore(db, place, id, state) {
      const row = await loadWidget(db, place, id, true);
      if (!row) throw new Error(`chat widget ${id} is gone`);
      const at = (await one<{ now: Date }>(db, 'SELECT now() AS now'))?.now.toISOString() ?? '';
      const next = state === null ? { ...row.state, deletedAt: at } : (state as WidgetState);
      return { version: await writeWidget(db, place, id, next) };
    },
    async afterUndo(context, place, items) {
      const db = dbOf(context);
      for (const { recordId } of items) {
        const row = await loadWidget(db, place, recordId);
        if (!row) continue;
        try {
          await configure(context, row.channel_account_id, row.state);
        } catch (error) {
          if (error instanceof ToolError && error.body.code === 'not_found') continue;
          throw error;
        }
      }
    },
  },
};

const HOST = /^(?=.{1,253}$)[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?(\.[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)+$/;

export function installCode(deps: Deps, widgetKey: string): string {
  return `<script async src="${deps.sitesScheme}://${deps.sitesDomain}/_ps/chat.js" data-widget-key="${widgetKey}"></script>`;
}

export const CHAT_LOADER =
  "(function(){var d=document;d.querySelectorAll('meta[name=\"ps-chat-widget\"]').forEach(function(m){var s=d.createElement('script');s.async=true;s.src=m.getAttribute('data-src');s.setAttribute('data-widget-key',m.getAttribute('content'));d.head.appendChild(s)})})();";

export async function withChatWidgets(deps: Deps, db: ClientBase, place: Place, projectId: string, files: Record<string, BuiltFile>): Promise<Record<string, BuiltFile>> {
  const widgets = await rows<{ widget_key: string }>(
    db,
    `SELECT widget_key FROM sites_chat_widgets WHERE sub_account_id = $1 AND account_id = $2 AND state->>'deletedAt' IS NULL AND state->'projectIds' ? $3 ORDER BY created_at, id`,
    [place.subAccountId, place.accountId, projectId],
  );
  if (widgets.length === 0) return files;
  const src = `${deps.sitesScheme}://${deps.sitesDomain}/_ps/chat.js`;
  const code = `${widgets.map((w) => `<meta name="ps-chat-widget" content="${w.widget_key}" data-src="${src}">`).join('')}<script>${CHAT_LOADER}</script>`;
  const out: Record<string, BuiltFile> = {};
  for (const [path, file] of Object.entries(files)) {
    out[path] = path.endsWith('.html') && !file.base64 && file.body.includes('</body>') ? { ...file, body: file.body.replace(/<\/body>(?![\s\S]*<\/body>)/, `${code}</body>`) } : file;
  }
  return out;
}

export function chatWidgetTools(deps: Deps): AnyTool[] {
  const out = (row: Pick<WidgetRow, 'id' | 'channel_account_id' | 'widget_key'>, state: WidgetState): z.input<typeof Widget> => ({
    id: row.id,
    name: state.name,
    channelAccountId: row.channel_account_id,
    widgetKey: row.widget_key,
    installCode: installCode(deps, row.widget_key),
    allowedHosts: state.allowedHosts,
    projectIds: state.projectIds,
    preChat: state.preChat,
    greeting: state.greeting,
    officeHours: state.officeHours,
    awayMessage: state.awayMessage,
    agentId: state.agentId,
    agentMode: state.agentMode,
    aiNotice: state.aiNotice,
    color: state.color,
    design: state.design,
    type: state.type,
    channels: state.channels,
    links: state.links,
    spam: state.spam,
    spamAction: state.spamAction,
    previewUrl: `${deps.sitesScheme}://${deps.sitesDomain}/_ps/chat-preview`,
  });

  const nextName = async (db: ClientBase, place: Place): Promise<string> => {
    const taken = await rows<{ name: string }>(db, `SELECT state->>'name' AS name FROM sites_chat_widgets WHERE sub_account_id = $1 AND account_id = $2 AND state->>'name' ~ '^Website chat( [0-9]{1,6})?$'`, [
      place.subAccountId,
      place.accountId,
    ]);
    const used = new Set(taken.map((r) => (r.name === DEFAULT_NAME ? 1 : Number(r.name.slice(DEFAULT_NAME.length + 1)))));
    if (!used.has(1)) return DEFAULT_NAME;
    let n = 2;
    while (used.has(n)) n += 1;
    return `${DEFAULT_NAME} ${n}`;
  };

  const accountFor = async (context: ToolContext, channel: HandoffChannel, id: string | null): Promise<{ id: string; address: string | null } | null> => {
    if (id !== null) {
      const found = await context.tools.call(ACCOUNT_GET, { id });
      if (!found.ok) throw found.error.code === 'not_found' ? invalid(`channels.${channel}`, `That ${HANDOFF_NAMES[channel]} is not connected here.`) : new ToolError(found.error);
      const account = found.data as { id: string; channel: string; address: string | null; status: string };
      if (account.channel !== channel || account.status === 'disconnected') throw invalid(`channels.${channel}`, `That is not a connected ${HANDOFF_NAMES[channel]}.`);
      return account;
    }
    const listed = await context.tools.call(ACCOUNTS, { channel });
    if (!listed.ok) throw new ToolError(listed.error);
    return (listed.data as { channelAccounts: { id: string; address: string | null; status: string }[] }).channelAccounts.find((a) => a.status === 'healthy') ?? null;
  };

  const handoffs = async (context: ToolContext, type: ChatType, was: Channels, change: z.output<typeof HandoffAccounts> | undefined): Promise<{ channels: Channels; links: Links }> => {
    const channels: Channels = { ...was, ...Object.fromEntries(Object.entries(change ?? {}).filter(([, v]) => v !== undefined)) };
    const links: Links = { ...NO_LINKS };
    for (const channel of HANDOFF_CHANNELS) {
      const own = type === channel;
      if (channels[channel] === null && !own) continue;
      const account = await accountFor(context, channel, channels[channel]);
      if (account === null) continue;
      channels[channel] = account.id;
      links[channel] = linkFor(channel, account.address, channels.facebookPage);
    }
    const unset = handoffUnset(type, channels);
    if (unset !== null) throw connectFirst(unset);
    return { channels, links };
  };

  const checkLinks = (design: ChatDesign): void => {
    const problems: { path: string; message: string }[] = [];
    if (design.brandingOn && design.brandingUrl === null) problems.push({ path: 'design.brandingUrl', message: "Add the agency's website address: the branding links to it." });
    if (design.redirectOn && design.redirectUrl === null) problems.push({ path: 'design.redirectUrl', message: 'Add the address the redirect button opens.' });
    if (problems.length > 0) refuse(problems);
  };

  const listed = (row: WidgetRow): z.input<typeof ListedWidget> => ({
    ...out(row, row.state),
    status: answersVisitors(row.state) ? 'active' : 'off',
    createdAt: row.created_at.toISOString(),
    updatedAt: row.updated_at.toISOString(),
    deletedAt: row.state.deletedAt,
  });

  const hostsOf = (hosts: readonly string[]): string[] => {
    const problems: { path: string; message: string }[] = [];
    const named: string[] = [];
    hosts.forEach((text, i) => {
      const host = text.trim().toLowerCase().replace(/^https?:\/\//, '').split('/')[0] ?? '';
      if (!HOST.test(host)) problems.push({ path: `allowedHosts.${i}`, message: `${text} is not a host name, such as www.example.com.` });
      else if (!named.includes(host)) named.push(host);
    });
    if (problems.length > 0) refuse(problems);
    return named;
  };

  const checkProjects = async (db: ClientBase, place: Place, ids: readonly string[]): Promise<string[]> => {
    const unique = [...new Set(ids)];
    for (const id of unique) if (!(await loadProject(db, place, id, nowIso(deps)))) throw notFound();
    return unique;
  };

  const placeAgent = async (context: ToolContext, channelAccountId: string, from: string | null, to: string | null): Promise<void> => {
    const move = async (agentId: string, add: boolean) => {
      const found = await context.tools.call(AGENT_GET, { id: agentId });
      if (!found.ok) {
        if (add) throw found.error.code === 'not_found' ? notFound() : new ToolError(found.error);
        return;
      }
      const current = (found.data as { channelAccountIds: string[] }).channelAccountIds;
      const next = add ? [...new Set([...current, channelAccountId])] : current.filter((id) => id !== channelAccountId);
      if (sameValue([...next].sort(), [...current].sort())) return;
      const set = await context.tools.call(AGENT_CHANNELS, { id: agentId, channelAccountIds: next });
      if (!set.ok) throw set.error.code === 'invalid_input' ? invalid('agentId', set.error.message) : new ToolError(set.error);
    };
    if (from !== null && from !== to) await move(from, false);
    if (to !== null) await move(to, true);
  };

  const insertWidget = async (context: ToolContext, db: ClientBase, place: Place, state: WidgetState): Promise<Pick<WidgetRow, 'id' | 'channel_account_id' | 'widget_key'>> => {
    const connected = await context.tools.call(CONNECT, { channel: 'live-chat', name: state.name, credentials: {} });
    if (!connected.ok) throw new ToolError(connected.error);
    const account = (connected.data as { connected: { id: string; address: string | null }[] }).connected[0];
    if (!account?.address) throw new Error('the live-chat Channel account came back without its key');
    const id = uuidv7();
    await db.query(`INSERT INTO sites_chat_widgets (sub_account_id, account_id, id, channel_account_id, widget_key, state, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $7)`, [
      place.subAccountId,
      place.accountId,
      id,
      account.id,
      account.address,
      JSON.stringify(state),
      nowIso(deps),
    ]);
    await configure(context, account.id, state);
    changed(context, WIDGET_KIND, id, null, { value: state, version: 1 });
    return { id, channel_account_id: account.id, widget_key: account.address };
  };

  const bindHandoffs = async (context: ToolContext, type: ChatType, design: ChatDesign, was: Channels, given: z.output<typeof HandoffAccounts> | undefined): Promise<{ channels: Channels; links: Links; warnings: string[] }> => {
    const channels: Channels = { ...NO_CHANNELS, facebookPage: given?.facebookPage !== undefined ? given.facebookPage : was.facebookPage };
    const links: Links = { ...NO_LINKS };
    const warnings: string[] = [];
    const wanted = handoffsWanted(type, design.channelsOffered);
    for (const channel of HANDOFF_CHANNELS) {
      const named = given?.[channel];
      let account: { id: string; address: string | null } | null = null;
      if (named !== undefined && named !== null) account = await accountFor(context, channel, named);
      else if (named === undefined && was[channel] !== null) account = await accountFor(context, channel, was[channel]).catch(() => null);
      if (account === null && named === undefined && wanted.includes(channel)) account = await accountFor(context, channel, null);
      if (account === null) {
        if (channel === type)
          warnings.push(
            `No ${HANDOFF_NAMES[channel]} is chosen or connected here, so the widget's hand-off is left unset and the widget is off (visitors are told the chat is not available): connect one in Settings › Channels and choose it on the widget to turn it on.`,
          );
        else if (wanted.includes(channel)) warnings.push(`No ${HANDOFF_NAMES[channel]} is chosen or connected here, so its hand-off is left unset: connect one in Settings › Channels and choose it on the widget.`);
        continue;
      }
      channels[channel] = account.id;
      links[channel] = linkFor(channel, account.address, channels.facebookPage);
      if (channel === 'facebook' && links.facebook === null) warnings.push("The Facebook Page's username (channels.facebookPage) is left to give here: the Messenger hand-off links to it.");
    }
    return { channels, links, warnings };
  };

  const create = recordTool({
    name: 'sites.chat-widgets.create',
    title: 'Create a chat widget',
    description:
      "Makes a chat widget: a live-chat Channel account with its name (left out: \"Website chat\", or \"Website chat 2\" and on once that is taken), its type (type: live, sms-email, whatsapp, facebook, instagram or all-in-one; a hand-off type needs a connected account of that Channel, picked in channels or the first connected; with a type it starts from that type's design), greeting, pre-chat form (name, email, phone), colour on a page (color, #rrggbb), office hours (outside them it takes a message, marked as after hours, and tells the visitor once that the team is away, in awayMessage or the default wording) and the websites it may load on (allowedHosts; empty or left out allows any; a page on any other website is refused), spam protection (spam, spamAction), and its design (design: its look, words, prompt, quick replies and the rules for the pages, devices and moment it shows on; each field left out takes its default). It answers its install code for any website; the projects named (projectIds) carry it on every page from their next publish. Each conversation records which widget it came from.",
    input: z.object({
      name: z.string().trim().min(1).max(120).optional(),
      type: ChatTypeSchema.optional(),
      allowedHosts: z.array(z.string().max(300)).max(50).optional(),
      projectIds: z.array(Id).max(50).optional(),
      preChat: PreChat.optional(),
      greeting: z.string().max(500).optional(),
      officeHours: OfficeHours.nullable().optional(),
      awayMessage: z.string().max(1_000).nullable().optional(),
      color: Color.nullable().optional(),
      channels: HandoffAccounts.optional(),
      spam: z.boolean().optional(),
      spamAction: SpamAction.optional(),
      design: DesignChange.optional(),
    }),
    output: Widget,
    tables: ['sites_chat_widgets'],
    actionClass: 'reversible',
    permission: { module: MODULE, action: 'create' },
    includes: [CONNECT, CONFIGURE, ACCOUNTS, ACCOUNT_GET],
    examples: [{ name: 'Support', allowedHosts: [] }, { type: 'live' }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const allowedHosts = hostsOf(input.allowedHosts ?? []);
      const projectIds = await checkProjects(db, place, input.projectIds ?? []);
      const typed = input.type;
      const type: ChatType = typed ?? 'live';
      const design = designWith(typed === undefined ? DEFAULT_DESIGN : designWith(DEFAULT_DESIGN, starterDesign(typed)), input.design);
      checkLinks(design);
      const { channels, links } = await handoffs(context, type, NO_CHANNELS, input.channels);
      const name = input.name ?? (await nextName(db, place));
      const starterChat = typed === undefined ? [] : typed === 'sms-email' ? (['name', 'phone', 'email'] as const) : (['name', 'phone'] as const);
      const state: WidgetState = {
        name,
        allowedHosts,
        projectIds,
        preChat: [...new Set(input.preChat ?? starterChat)],
        greeting: input.greeting?.trim() || (typed === undefined ? null : 'Write your question below and someone from our team will get back to you.'),
        officeHours: input.officeHours ?? null,
        awayMessage: input.awayMessage?.trim() || null,
        agentId: null,
        agentMode: 'off',
        aiNotice: null,
        color: input.color !== undefined ? (input.color?.toLowerCase() ?? null) : typed === undefined ? null : design.palette === 'custom' ? null : PALETTES[design.palette],
        design,
        type,
        channels,
        links,
        spam: input.spam ?? typed !== undefined,
        spamAction: input.spamAction ?? 'tag',
        deletedAt: null,
      };
      return out(await insertWidget(context, db, place, state), state);
    },
  });

  const update = recordTool({
    name: 'sites.chat-widgets.update',
    title: 'Change a chat widget',
    description:
      "Changes a chat widget's name, greeting, colour, pre-chat form, office hours, away message, allowed websites or projects, its hand-off accounts (channels), spam protection (spam, spamAction), its design (design: only the fields named change, such as { position: 'left', prompt: 'Questions? Ask us.' }: its look, words, prompt, quick replies, and the pages, devices and moment it shows on), and the AI agent that answers it (agentId, agentMode always or outside-hours; off or a null agent takes it off). A WhatsApp, Facebook or Instagram widget that is off because its own hand-off was left unset (a copy made where none was connected) turns on once one is chosen in channels, or, with channels left out, once its Channel has a connected account; a hand-off type with none is refused only when channels are named. While an agent answers, a line saying an AI is answering (aiNotice) shows first in each chat when one is written: off by default, and null or empty turns it off (the agent can say so itself through its instructions).",
    input: z.object({
      id: Id,
      name: z.string().trim().min(1).max(120).optional(),
      addHost: z.string().max(253).optional(),
      addProjectId: Id.optional(),
      allowedHosts: z.array(z.string().max(300)).max(50).optional(),
      projectIds: z.array(Id).max(50).optional(),
      preChat: PreChat.optional(),
      greeting: z.string().max(500).optional(),
      officeHours: OfficeHours.nullable().optional(),
      awayMessage: z.string().max(1_000).nullable().optional(),
      agentId: Id.nullable().optional(),
      agentMode: AgentMode.optional(),
      aiNotice: z.string().max(500).nullable().optional(),
      color: Color.nullable().optional(),
      channels: HandoffAccounts.optional(),
      spam: z.boolean().optional(),
      spamAction: SpamAction.optional(),
      design: DesignChange.optional(),
    }),
    output: Widget,
    tables: ['sites_chat_widgets'],
    actionClass: 'reversible',
    permission: { module: MODULE, action: 'edit' },
    includes: [AGENT_GET, AGENT_CHANNELS, CONFIGURE, ACCOUNTS, ACCOUNT_GET],
    examples: [{ id: EXAMPLE_ID, greeting: 'Hi! How can we help?' }, { id: EXAMPLE_ID, design: { position: 'left', prompt: 'Questions? Ask us here.', pagesHidden: ['/checkout/*'], trigger: 'delay', triggerSeconds: 10 } }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const row = await loadWidget(db, place, input.id, true);
      if (!row || row.state.deletedAt !== null) throw notFound();
      const was = row.state;
      const hosts = input.addHost !== undefined && was.allowedHosts.length ? hostsOf([...was.allowedHosts, input.addHost]) : undefined;
      const projects = input.addProjectId ? await checkProjects(db, place, [...was.projectIds, input.addProjectId]) : undefined;
      if (hosts && hosts.length > 50) refuse([{ path: 'addHost', message: 'A Chat widget allows up to 50 hosts.' }]);
      if (projects && projects.length > 50) refuse([{ path: 'addProjectId', message: 'A Chat widget allows up to 50 Sites.' }]);
      const agentId = input.agentId !== undefined ? input.agentId : was.agentId;
      let agentMode = input.agentMode ?? was.agentMode;
      if (agentId === null) agentMode = 'off';
      else if (input.agentId !== undefined && input.agentMode === undefined && agentMode === 'off') agentMode = 'always';
      const answering = agentId !== null && agentMode !== 'off';
      const aiNotice = input.aiNotice !== undefined ? input.aiNotice?.trim() || null : was.aiNotice;
      const design = input.design !== undefined ? designWith(was.design, input.design) : was.design;
      if (input.design !== undefined) checkLinks(design);
      const unset = input.channels === undefined ? handoffUnset(was.type, was.channels) : null;
      const handoff: { channels: Channels; links: Links } =
        input.channels !== undefined ? await handoffs(context, was.type, was.channels, input.channels) : { channels: { ...was.channels }, links: { ...was.links } };
      const own = unset === null ? null : await accountFor(context, unset, null);
      if (unset !== null && own !== null) {
        handoff.channels[unset] = own.id;
        handoff.links[unset] = linkFor(unset, own.address, was.channels.facebookPage);
      }
      const next: WidgetState = {
        ...was,
        ...(input.name !== undefined ? { name: input.name } : {}),
        ...(input.allowedHosts !== undefined ? { allowedHosts: hostsOf(input.allowedHosts) } : {}),
        ...(input.projectIds !== undefined ? { projectIds: await checkProjects(db, place, input.projectIds) } : {}),
        ...(hosts ? { allowedHosts: hosts } : {}),
        ...(projects ? { projectIds: projects } : {}),
        ...(input.preChat !== undefined ? { preChat: [...new Set(input.preChat)] } : {}),
        ...(input.greeting !== undefined ? { greeting: input.greeting.trim() || null } : {}),
        ...(input.officeHours !== undefined ? { officeHours: input.officeHours } : {}),
        ...(input.awayMessage !== undefined ? { awayMessage: input.awayMessage?.trim() || null } : {}),
        ...(input.color !== undefined ? { color: input.color?.toLowerCase() ?? null } : {}),
        ...(input.color === undefined && input.design?.palette !== undefined && input.design.palette !== 'custom' ? { color: PALETTES[input.design.palette] } : {}),
        design,
        channels: handoff.channels,
        links: handoff.links,
        ...(input.spam !== undefined ? { spam: input.spam } : {}),
        ...(input.spamAction !== undefined ? { spamAction: input.spamAction } : {}),
        agentId: answering ? agentId : null,
        agentMode: answering ? agentMode : 'off',
        aiNotice,
      };
      if (sameValue(next, was)) return kept(context, out(row, was));
      await placeAgent(context, row.channel_account_id, was.agentMode === 'off' ? null : was.agentId, next.agentId);
      await configure(context, row.channel_account_id, next);
      const version = await writeWidget(db, place, row.id, next);
      changed(context, WIDGET_KIND, row.id, { value: was, version: Number(row.version) }, { value: next, version });
      return out(row, next);
    },
  });

  const list = recordTool({
    name: 'sites.chat-widgets.list',
    title: 'List chat widgets',
    description:
      'The Sub-account\'s chat widgets, newest change first: each with its install code and key, the websites it opens on, the projects that carry it, its office hours and the AI agent that answers it; by words of its name, or the trash (deleted widgets, closed to visitors until restored).',
    input: z.object({ query: z.string().max(200).optional(), trash: queryBoolean().optional(), cursor: z.string().optional(), limit: z.coerce.number().int().min(1).max(200).optional() }),
    output: z.object({ widgets: z.array(ListedWidget), cursor: z.string().nullable() }),
    tables: [],
    actionClass: 'read',
    permission: { module: MODULE, action: 'view' },
    examples: [{}, { trash: true }],
    handler: async (input, context) => {
      const place = placeOf(context.tenant);
      const query = input.query?.trim() ?? '';
      const trash = input.trash ?? false;
      const key = listKey({ list: 'sites.chat-widgets.list', query, trash });
      const offset = input.cursor === undefined ? 0 : readCursor(input.cursor, key);
      const limit = input.limit ?? 50;
      const found = await rows<StoredRow & Pick<WidgetRow, 'created_at' | 'updated_at'>>(
        dbOf(context),
        `${SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND (state->>'deletedAt' IS NOT NULL) = $3
           AND ($4 = '' OR strpos(lower(state->>'name'), lower($4)) > 0)
         ORDER BY updated_at DESC, id DESC LIMIT $5 OFFSET $6`,
        [place.subAccountId, place.accountId, trash, query, limit + 1, offset],
      );
      const widgets = found.slice(0, limit).map((row) => listed({ ...row, state: stateOf(row.state) }));
      return { widgets, cursor: found.length > limit ? writeCursor(offset + limit, key) : null };
    },
  });

  const get = recordTool({
    name: 'sites.chat-widgets.get',
    title: 'Read a chat widget',
    description: 'One chat widget with its install code (for any website) and key, its type, settings, hand-offs and spam protection, the projects that carry it, the AI agent that answers it, whether it answers visitors (status off: in the trash, or a hand-off type whose own account is unset), and the preset colour themes (palettes) a design may pick.',
    input: z.object({ id: Id }),
    output: ListedWidget.extend({ palettes: z.record(z.string(), z.string()).describe('each preset colour theme (design.palette) and the colour it puts on the widget') }),
    tables: [],
    actionClass: 'read',
    permission: { module: MODULE, action: 'view' },
    examples: [{ id: EXAMPLE_ID }],
    handler: async (input, context) => {
      const row = await loadWidget(dbOf(context), placeOf(context.tenant), input.id);
      if (!row) throw notFound();
      return { ...listed(row), palettes: { ...PALETTES } };
    },
  });

  const remove = recordTool({
    name: 'sites.chat-widgets.delete',
    title: 'Delete a chat widget',
    description:
      'Moves a chat widget to the trash: it is closed at once, so on every website and page that carries it visitors are told the chat is not available, and its projects stop carrying it from their next publish. Its conversations stay in the inbox. Restore it with sites.chat-widgets.restore, or undo.',
    input: z.object({ id: Id }),
    output: ListedWidget,
    tables: ['sites_chat_widgets'],
    actionClass: 'reversible',
    permission: { module: MODULE, action: 'delete' },
    includes: [CONFIGURE],
    examples: [{ id: EXAMPLE_ID }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const row = await loadWidget(db, place, input.id, true);
      if (!row) throw notFound();
      if (row.state.deletedAt !== null) return kept(context, listed(row));
      const next: WidgetState = { ...row.state, deletedAt: nowIso(deps) };
      await configure(context, row.channel_account_id, next);
      const version = await writeWidget(db, place, row.id, next);
      changed(context, WIDGET_KIND, row.id, { value: row.state, version: Number(row.version) }, { value: next, version });
      const saved = await loadWidget(db, place, row.id);
      if (!saved) throw notFound();
      return listed(saved);
    },
  });

  const restore = recordTool({
    name: 'sites.chat-widgets.restore',
    title: 'Restore a chat widget from the trash',
    description: 'Brings a chat widget back from the trash with its settings, key and install code: it answers visitors again at once (a hand-off type whose own account is unset stays off until one is chosen), and the projects it names carry it again from their next publish.',
    input: z.object({ id: Id }),
    output: ListedWidget,
    tables: ['sites_chat_widgets'],
    actionClass: 'reversible',
    permission: { module: MODULE, action: 'delete' },
    includes: [CONFIGURE],
    examples: [{ id: EXAMPLE_ID }],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const row = await loadWidget(db, place, input.id, true);
      if (!row) throw notFound();
      if (row.state.deletedAt === null) return kept(context, listed(row));
      const next: WidgetState = { ...row.state, deletedAt: null };
      await configure(context, row.channel_account_id, next);
      const version = await writeWidget(db, place, row.id, next);
      changed(context, WIDGET_KIND, row.id, { value: row.state, version: Number(row.version) }, { value: next, version });
      const saved = await loadWidget(db, place, row.id);
      if (!saved) throw notFound();
      return listed(saved);
    },
  });

  const exportWidget = recordTool({
    name: 'sites.chat-widgets.export',
    title: 'Export a chat widget',
    description:
      "A chat widget as a copy takes it: its definition is exactly what sites.chat-widgets.copy takes (a Snapshot carries it), its type, words, contact form, office hours, away message, AI notice, colour, spam protection and whole design. Never its live-chat Channel account, key or install code, its hand-off accounts or Facebook Page, the websites it may load on, the projects that carry it or the AI agent that answers it: each Sub-account has its own. One in the trash is not found.",
    input: z.object({ id: Id }),
    output: z.object({ id: Id, name: z.string(), definition: ChatDefinition }),
    tables: [],
    actionClass: 'read',
    permission: { module: MODULE, action: 'view' },
    copy: COPIED,
    examples: [{ id: EXAMPLE_ID }],
    handler: async (input, context) => {
      const row = await loadWidget(dbOf(context), placeOf(context.tenant), input.id);
      if (!row || row.state.deletedAt !== null) throw notFound();
      return { id: row.id, name: row.state.name, definition: definitionOf(row.state) };
    },
  });

  const copy = recordTool({
    name: 'sites.chat-widgets.copy',
    title: 'Make a chat widget from a definition',
    description:
      "Makes a chat widget from a definition as sites.chat-widgets.export answers one (its type, words, contact form, office hours, away message, AI notice, colour, spam protection and design), as a Snapshot places one in a Sub-account: a new live-chat Channel account with its own key and install code, loading on any website and carried by no project until those are set here, with no AI agent. Its hand-offs go to this Sub-account's own Channel accounts: those named in channels, else the first connected account of each Channel it hands visitors to; one with none connected is left unset and named in warnings, never refused, and a WhatsApp, Facebook or Instagram widget whose own hand-off is left so is off (its key tells visitors the chat is not available, its status off) until one is chosen with sites.chat-widgets.update. With into, changes that widget to match the definition instead, keeping its id, Channel account, key, websites, projects, agent and the hand-off accounts it still has connected; that needs edit in Sites, as sites.chat-widgets.update does.",
    input: z.object({
      name: z.string().trim().min(1).max(120).optional().describe('left out: "Website chat" (numbered once taken), or with into the widget\'s own name'),
      definition: ChatDefinition,
      channels: HandoffAccounts.optional().describe("this Sub-account's Channel accounts its hand-offs send visitors to, and the Facebook Page's username"),
      into: Id.optional().describe('A chat widget of this Sub-account to change to match the definition, instead of making one.'),
    }),
    output: Widget.extend({ warnings: z.array(z.string()).describe('what was left unset here, and where to set it') }),
    tables: ['sites_chat_widgets'],
    actionClass: 'reversible',
    permission: { module: MODULE, action: 'create' },
    needs: [{ action: 'edit', for: 'changing a chat widget (into)', when: (input) => input.into !== undefined }],
    includes: [CONNECT, CONFIGURE, ACCOUNTS, ACCOUNT_GET],
    copy: COPIED,
    examples: [
      {
        name: 'Website chat',
        definition: { type: 'live', preChat: ['name', 'email'], greeting: 'Hi! How can we help?', officeHours: null, awayMessage: null, aiNotice: null, color: '#155eef', spam: true, spamAction: 'tag', design: { position: 'right', title: 'Have a question?' } },
      },
    ],
    handler: async (input, context) => {
      const db = dbOf(context);
      const place = placeOf(context.tenant);
      const def = input.definition;
      const words = (text: string | null) => text?.trim() || null;
      const design = designWith(DEFAULT_DESIGN, def.design);
      checkLinks(design);
      const defined = {
        preChat: [...new Set(def.preChat)],
        greeting: words(def.greeting),
        officeHours: def.officeHours,
        awayMessage: words(def.awayMessage),
        aiNotice: words(def.aiNotice),
        color: def.color?.toLowerCase() ?? null,
        design,
        type: def.type,
        spam: def.spam,
        spamAction: def.spamAction,
      };
      if (input.into === undefined) {
        const bound = await bindHandoffs(context, def.type, design, NO_CHANNELS, input.channels);
        const state: WidgetState = {
          ...defined,
          name: input.name ?? (await nextName(db, place)),
          allowedHosts: [],
          projectIds: [],
          agentId: null,
          agentMode: 'off',
          channels: bound.channels,
          links: bound.links,
          deletedAt: null,
        };
        return { ...out(await insertWidget(context, db, place, state), state), warnings: bound.warnings };
      }
      const row = await loadWidget(db, place, input.into, true);
      if (!row || row.state.deletedAt !== null) throw notFound();
      const was = row.state;
      const bound = await bindHandoffs(context, def.type, design, was.channels, input.channels);
      const next: WidgetState = { ...was, ...defined, name: input.name ?? was.name, channels: bound.channels, links: bound.links };
      if (sameValue(next, was)) return kept(context, { ...out(row, was), warnings: bound.warnings });
      await configure(context, row.channel_account_id, next);
      const version = await writeWidget(db, place, row.id, next);
      changed(context, WIDGET_KIND, row.id, { value: was, version: Number(row.version) }, { value: next, version });
      return { ...out(row, next), warnings: bound.warnings };
    },
  });

  return [create, update, list, get, remove, restore, exportWidget, copy];
}
