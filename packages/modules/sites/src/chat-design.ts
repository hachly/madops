// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export type ChatDevice = 'desktop' | 'mobile';

export const CHAT_TYPES = ['all-in-one', 'sms-email', 'live', 'facebook', 'instagram', 'whatsapp'] as const;
export type ChatType = (typeof CHAT_TYPES)[number];
export const OFFERED_CHANNELS = ['live', 'sms-email', 'whatsapp', 'facebook', 'instagram'] as const;
export type OfferedChannel = (typeof OFFERED_CHANNELS)[number];
export const PALETTES = { blue: '#155eef', teal: '#0e9384', tan: '#b54708', golden: '#ca8504', lavender: '#6938ef' } as const;
export type Palette = keyof typeof PALETTES | 'custom';

export interface ChatConsent {
  wording: string;
  channel: 'sms' | 'email';
  purpose: string;
  required: boolean;
  ticked: boolean;
}

export interface ChatDesign {
  theme: 'light' | 'dark' | 'auto';
  position: 'right' | 'left';
  vertical: 'bottom' | 'middle' | 'top';
  placement: 'sticky' | 'inline';
  offsetX: number;
  offsetY: number;
  launcherIcon: 'chat' | 'message' | 'help' | 'headset' | 'avatar' | 'bubbles' | 'square' | 'dots' | 'custom';
  iconUrl: string | null;
  palette: Palette;
  launcherShape: 'circle' | 'rounded' | 'square';
  launcherSize: 'small' | 'medium' | 'large';
  launcherText: string | null;
  panelSize: 'compact' | 'standard' | 'large';
  dimension: 'auto' | 'custom';
  width: number;
  height: number;
  font: 'system' | 'page' | 'serif' | 'rounded' | 'mono';
  corners: 'square' | 'soft' | 'round';
  headerColor: string | null;
  replyColor: string | null;
  logoUrl: string | null;
  avatarUrl: string | null;
  avatarOn: boolean;
  avatarAlt: string;
  title: string;
  subtitle: string | null;
  teamName: string;
  aiName: string;
  customCss: string | null;

  prompt: string | null;
  promptOn: boolean;
  promptStyle: 'avatar' | 'plain';
  returningPrompt: string | null;
  promptDelaySeconds: number;
  quickReplies: string[];
  formIntro: string;
  optionalFields: ('name' | 'email' | 'phone')[];
  nameLabel: string;
  emailLabel: string;
  phoneLabel: string;
  startLabel: string;
  successMessage: string | null;
  placeholder: string;
  sendLabel: string;
  typingText: string;
  awayStatus: string;
  legalText: string | null;
  consent: ChatConsent | null;
  consentNeeded: string;
  attachments: boolean;
  voiceNotes: boolean;
  attachLabel: string;
  rating: boolean;
  rateText: string;
  ratedText: string;

  devices: ChatDevice[];
  pagesShown: string[];
  pagesHidden: string[];
  trigger: 'load' | 'delay' | 'scroll' | 'exit';
  triggerSeconds: number;
  triggerPercent: number;
  autoOpenSeconds: number | null;
  oncePerVisitor: boolean;
  hideWhenAway: boolean;
  sound: boolean;

  contactForm: boolean;
  messageLabel: string;
  liveMessage: string | null;
  liveWelcome: string | null;
  idleMinutes: number | null;
  idleMessage: string;
  closeMinutes: number | null;
  closedMessage: string;
  redirectOn: boolean;
  redirectText: string;
  redirectLabel: string;
  redirectUrl: string | null;
  loadOnInteraction: boolean;
  poweredBy?: boolean;
  brandingOn: boolean;
  brandingTitle: string;
  brandingName: string | null;
  brandingUrl: string | null;
  endedText: string;
  feedbackTitle: string;
  restartText: string;
  restartLabel: string;
  ackIcon: 'chat' | 'smile' | 'check';
  ackColor: string;
  language: 'en-US';
  channelsOffered: OfferedChannel[];
}

export const DEFAULT_DESIGN: ChatDesign = {
  theme: 'light',
  position: 'right',
  vertical: 'bottom',
  placement: 'sticky',
  offsetX: 20,
  offsetY: 20,
  launcherIcon: 'chat',
  iconUrl: null,
  palette: 'custom',
  launcherShape: 'circle',
  launcherSize: 'medium',
  launcherText: null,
  panelSize: 'standard',
  dimension: 'auto',
  width: 340,
  height: 625,
  font: 'system',
  corners: 'round',
  headerColor: null,
  replyColor: null,
  logoUrl: null,
  avatarUrl: null,
  avatarOn: true,
  avatarAlt: 'Team photo',
  title: 'Chat with us',
  subtitle: null,
  teamName: 'Team',
  aiName: 'AI assistant',
  customCss: null,
  prompt: null,
  promptOn: true,
  promptStyle: 'avatar',
  returningPrompt: null,
  promptDelaySeconds: 5,
  quickReplies: [],
  formIntro: 'Tell us how to reach you, then write your message.',
  optionalFields: [],
  nameLabel: 'Name',
  emailLabel: 'Email',
  phoneLabel: 'Phone',
  startLabel: 'Start chat',
  successMessage: null,
  placeholder: 'Write a message…',
  sendLabel: 'Send',
  typingText: 'Typing…',
  awayStatus: "We're away now. Leave a message and we'll reply soon.",
  legalText: null,
  consent: null,
  consentNeeded: 'Tick the box to start the chat.',
  attachments: true,
  voiceNotes: false,
  attachLabel: 'Attach a picture or PDF',
  rating: true,
  rateText: 'How was this chat?',
  ratedText: 'Thanks for letting us know.',
  devices: ['desktop', 'mobile'],
  pagesShown: [],
  pagesHidden: [],
  trigger: 'load',
  triggerSeconds: 5,
  triggerPercent: 50,
  autoOpenSeconds: null,
  oncePerVisitor: true,
  hideWhenAway: false,
  sound: true,
  contactForm: true,
  messageLabel: 'Message',
  liveMessage: null,
  liveWelcome: null,
  idleMinutes: null,
  idleMessage: 'Are you still there? Write back to keep this chat open.',
  closeMinutes: null,
  closedMessage: 'This chat closed after a quiet spell.',
  redirectOn: false,
  redirectText: 'Have a look while you wait.',
  redirectLabel: 'Visit our website',
  redirectUrl: null,
  loadOnInteraction: false,
  poweredBy: true,
  brandingOn: false,
  brandingTitle: 'Powered by',
  brandingName: null,
  brandingUrl: null,
  endedText: 'This chat has ended.',
  feedbackTitle: 'Feedback',
  restartText: 'To start a new chat,',
  restartLabel: 'click here',
  ackIcon: 'chat',
  ackColor: '#12b76a',
  language: 'en-US',
  channelsOffered: ['live', 'sms-email'],
};

export function starterDesign(type: ChatType): Partial<ChatDesign> {
  const shared: Partial<ChatDesign> = {
    palette: 'blue',
    offsetY: 24,
    title: 'Have a question?',
    prompt: 'Hi! Have a question? Chat with us here.',
    returningPrompt: null,
    liveMessage: type === 'live' || type === 'all-in-one' ? 'Thanks! Someone from our team will be with you shortly.' : null,
    formIntro: 'Please leave your details so we can reach you.',
    startLabel: 'Send',
  };
  if (type === 'sms-email') return { ...shared, optionalFields: ['email'], successMessage: "Thanks! We'll reply by text or email soon." };
  return shared;
}

export function withName(words: string, name: string | null): string {
  const first = name?.trim().split(/\s+/)[0] ?? '';
  return words
    .replace(/\{\{\s*name\s*\}\}/gi, first)
    .replace(/\s+([,.!?])/g, '$1')
    .replace(/\s{2,}/g, ' ')
    .trim();
}

export function designOf(saved: unknown): ChatDesign {
  const design: Record<string, unknown> = { ...DEFAULT_DESIGN };
  if (saved !== null && typeof saved === 'object') {
    for (const [name, value] of Object.entries(saved)) if (Object.hasOwn(DEFAULT_DESIGN, name) && value !== undefined) design[name] = value;
  }
  return design as unknown as ChatDesign;
}

const trimmed = (path: string) => (path.length > 1 ? path.replace(/\/+$/, '') : path);

export function pageMatches(pattern: string, href: string): boolean {
  let url: URL;
  try {
    url = new URL(href);
  } catch {
    return false;
  }
  const wanted = trimmed(
    pattern
      .trim()
      .toLowerCase()
      .replace(/^[a-z][a-z0-9+.-]*:\/\//, ''),
  );
  if (wanted === '') return false;
  const path = url.pathname.toLowerCase() + (wanted.includes('?') ? url.search.toLowerCase() : '');
  const subject = trimmed(wanted.startsWith('/') ? path : url.host.toLowerCase() + path);
  const source = wanted
    .split('*')
    .map((part) => part.replace(/[.+?^${}()|[\]\\]/g, '\\$&'))
    .join('.*');
  return new RegExp(`^${source}$`).test(subject);
}

export function showsOnPage(design: Pick<ChatDesign, 'pagesShown' | 'pagesHidden'>, href: string): boolean {
  if (design.pagesHidden.some((pattern) => pageMatches(pattern, href))) return false;
  return design.pagesShown.length === 0 || design.pagesShown.some((pattern) => pageMatches(pattern, href));
}
