// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { BadgeCheck, BookOpen, Globe2, Hash, KeyRound, LifeBuoy, ListChecks, ListTree, Mail, MailCheck, MessageCircle, MessageSquareQuote, Phone, PhoneCall, PhoneIncoming, Plug, ShieldCheck, Signpost, Timer, ListTodo, MessagesSquare } from 'lucide-react';
import { lazyPart } from '../areas/lazy.ts';
import { preloadable } from '../routes/intent.ts';
import { softphone } from '../routes/screens.ts';
import { useApi } from '../api/api-context.tsx';
import { IfMay } from '../shared/may.tsx';
import type { Area } from '../areas/types.ts';
import { Suspense } from 'react';

const LazySoftphone = preloadable(softphone).View;
function Softphone() {
  const { subAccountId } = useApi();
  return (
    <IfMay key={subAccountId} tool="calls.list">
      <Suspense fallback={null}>
        <LazySoftphone />
      </Suspense>
    </IfMay>
  );
}

export const area: Area = {
  settings: [
    { id: 'channels', group: 'messaging', icon: Plug, needsApi: true, tool: 'channels.list', component: lazyPart(async () => (await import('./settings/channels.tsx')).ChannelsSection) },
    { id: 'phone-numbers', group: 'messaging', icon: Phone, needsApi: true, tool: 'phone-numbers.list', component: lazyPart(async () => (await import('./settings/phone-numbers.tsx')).PhoneNumbersSection) },
    { id: 'phone-calls', group: 'messaging', icon: PhoneIncoming, needsApi: true, tool: 'phone-settings.get', component: lazyPart(async () => (await import('./settings/phone-system.tsx')).PhoneCallsSection) },
    { id: 'phone-menus', group: 'messaging', icon: ListTree, needsApi: true, tool: 'ivr.list', component: lazyPart(async () => (await import('./settings/phone-menus.tsx')).PhoneMenusSection) },
    { id: 'number-pools', group: 'messaging', icon: Hash, needsApi: true, tool: 'number-pools.list', component: lazyPart(async () => (await import('./settings/number-pools.tsx')).NumberPoolsSection) },
    { id: 'call-tracking', group: 'messaging', icon: Signpost, needsApi: true, tool: 'call-tracking.sources.list', component: lazyPart(async () => (await import('./settings/call-tracking.tsx')).CallTrackingSection) },
    { id: 'phone-registration', group: 'messaging', icon: BadgeCheck, needsApi: true, tool: 'a2p-brands.list', component: lazyPart(async () => (await import('./settings/phone-system.tsx')).PhoneRegistrationSection) },
    { id: 'texting-countries', group: 'messaging', icon: Globe2, needsApi: true, tool: 'texting-countries.list', component: lazyPart(async () => (await import('./settings/texting-countries.tsx')).TextingCountriesSection) },
    { id: 'call-outcomes', group: 'messaging', icon: ListChecks, needsApi: true, tool: 'call-outcomes.list', component: lazyPart(async () => (await import('./settings/calls-and-sla.tsx')).CallOutcomesSection) },
    { id: 'email', group: 'messaging', icon: Mail, needsApi: true, tool: 'email-domains.list', component: lazyPart(async () => (await import('./settings/email.tsx')).EmailSection) },
    { id: 'email-delivery', group: 'messaging', icon: MailCheck, needsApi: true, tool: 'email-health.get', component: lazyPart(async () => (await import('./settings/email-delivery.tsx')).EmailDeliverySection) },
    { id: 'consent', group: 'messaging', icon: ShieldCheck, needsApi: true, tool: 'consent-settings.get', component: lazyPart(async () => (await import('./settings/consent.tsx')).ConsentSection) },
    { id: 'live-chat', group: 'messaging', icon: MessageCircle, needsApi: true, tool: 'sites.chat-widgets.list', component: lazyPart(async () => (await import('./settings/inbox-settings.tsx')).LiveChatSection), home: 'sites/chat-widgets' },
    { id: 'snippets', group: 'messaging', icon: MessageSquareQuote, needsApi: true, tool: 'conversations.snippets.list', component: lazyPart(async () => (await import('./settings/inbox-settings.tsx')).SnippetsSection), home: 'conversations/snippets' },
    { id: 'ticket-sla', group: 'messaging', icon: Timer, needsApi: true, tool: 'sla-policies.get', component: lazyPart(async () => (await import('./settings/calls-and-sla.tsx')).TicketSlaSection) },
    { id: 'help-centre', group: 'messaging', icon: BookOpen, needsApi: true, tool: 'help-centre.get', component: lazyPart(async () => (await import('./settings/inbox-settings.tsx')).HelpCentreSection), home: 'conversations/settings/help-centre', homeTab: 'help-articles' },
    { id: 'own-providers', group: 'integrations', icon: KeyRound, needsApi: true, tool: 'own-providers.list', component: lazyPart(async () => (await import('./settings/providers.tsx')).ProvidersSection) },
  ],
  commands: [
    { id: 'calls', path: 'conversations/calls', label: 'messaging.tab.calls', keywords: 'messaging.command.calls.keywords', icon: PhoneCall },
    { id: 'tickets', tool: 'tickets.list', path: 'conversations/tickets', label: 'messaging.tab.tickets', keywords: 'messaging.command.tickets.keywords', icon: LifeBuoy },
    { id: 'help-articles', tool: 'help-articles.list', path: 'conversations/articles', label: 'messaging.tab.articles', keywords: 'messaging.command.articles.keywords', icon: BookOpen, under: 'tickets' },
    { id: 'help-centre-settings', tool: 'help-centre.get', path: 'conversations/settings/help-centre', label: 'settings.section.help-centre', keywords: 'settings.section.help-centre.keywords', icon: BookOpen, under: 'tickets' },
    { id: 'conversations-manual-actions', path: 'conversations/manual-actions', label: 'messaging.tab.manualActions', keywords: 'messaging.command.manualActions.keywords', icon: ListTodo },
    { id: 'conversations-internal-chat', path: 'conversations/internal-chat', label: 'messaging.tab.internalChat', keywords: 'messaging.command.internalChat.keywords', icon: MessagesSquare },
    { id: 'conversations-snippets', path: 'conversations/snippets', label: 'messaging.tab.snippets', keywords: 'messaging.command.snippets.keywords', icon: MessageSquareQuote },
  ],
  shell: [Softphone],
};
