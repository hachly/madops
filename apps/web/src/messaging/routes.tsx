// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { prepareOpen } from '../conversations/open-screen.ts';
import { screens } from '../routes/screens.ts';
import { createRoute, lazyRouteComponent, redirect } from '@tanstack/react-router';
import { rootRoute, subAccountRoute } from '../routes/base.tsx';

const parent = () => subAccountRoute;

const validateInboxSearch = (search: Record<string, unknown>): { to?: string } => (typeof search['to'] === 'string' && search['to'] !== '' ? { to: search['to'] } : {});
const conversations = createRoute({ getParentRoute: parent, path: 'conversations', validateSearch: validateInboxSearch, component: lazyRouteComponent(screens.conversations, 'ConversationsScreen') });
const conversation = createRoute({
  getParentRoute: () => conversations,
  path: '$conversationId',
  beforeLoad: () => { prepareOpen(); },
});

const calls = createRoute({ getParentRoute: parent, path: 'conversations/calls', component: lazyRouteComponent(() => import('./phone/calls-page.tsx'), 'CallsScreen') });
const snippets = createRoute({ getParentRoute: parent, path: 'conversations/snippets', component: lazyRouteComponent(() => import('./inbox-pages.tsx'), 'SnippetsScreen') });
const manualActions = createRoute({ getParentRoute: parent, path: 'conversations/manual-actions', component: lazyRouteComponent(() => import('./manual-actions.tsx'), 'ManualActionsScreen') });
const validateChatSearch = (search: Record<string, unknown>): { chat?: string } => (typeof search['chat'] === 'string' && search['chat'] !== '' ? { chat: search['chat'] } : {});
const internalChat = createRoute({ getParentRoute: parent, path: 'conversations/internal-chat', validateSearch: validateChatSearch, component: lazyRouteComponent(() => import('./internal-chat.tsx'), 'InternalChatScreen') });
const analytics = createRoute({
  getParentRoute: parent,
  path: 'conversations/analytics',
  beforeLoad: ({ params }) => {
    // eslint-disable-next-line @typescript-eslint/only-throw-error -- TanStack Router redirects by throwing
    throw redirect({ href: `/s/${params.subAccountId}/reporting?view=conversations`, replace: true });
  },
});
const triggerLinks = createRoute({
  getParentRoute: parent,
  path: 'conversations/trigger-links',
  beforeLoad: ({ params }) => {
    // eslint-disable-next-line @typescript-eslint/only-throw-error -- TanStack Router redirects by throwing
    throw redirect({ href: `/s/${params.subAccountId}/marketing?type=trigger-links`, replace: true });
  },
});

const tickets = createRoute({ getParentRoute: parent, path: 'conversations/tickets', component: lazyRouteComponent(() => import('./helpdesk/tickets-page.tsx'), 'TicketsScreen') });
const ticket = createRoute({ getParentRoute: parent, path: 'conversations/tickets/$ticketId', component: lazyRouteComponent(() => import('./helpdesk/tickets-page.tsx'), 'TicketScreen') });
const articles = createRoute({ getParentRoute: parent, path: 'conversations/articles', component: lazyRouteComponent(() => import('./helpdesk/articles-page.tsx'), 'ArticlesScreen') });
const article = createRoute({ getParentRoute: parent, path: 'conversations/articles/$articleId', component: lazyRouteComponent(() => import('./helpdesk/articles-page.tsx'), 'ArticleScreen') });

const validateCentreSearch = (search: Record<string, unknown>): { q?: string } => {
  const q = search['q'];
  const words = typeof q === 'string' ? q : typeof q === 'number' || typeof q === 'boolean' ? String(q) : '';
  return words.trim() === '' ? {} : { q: words };
};
const helpCentre = createRoute({ getParentRoute: () => rootRoute, path: '/help/$slug', validateSearch: validateCentreSearch, component: lazyRouteComponent(() => import('./helpdesk/help-centre-public.tsx'), 'HelpCentreScreen') });
const helpArticle = createRoute({ getParentRoute: () => rootRoute, path: '/help/$slug/$article', component: lazyRouteComponent(() => import('./helpdesk/help-centre-public.tsx'), 'HelpArticleScreen') });

export const routes = [conversations.addChildren([conversation]), calls, manualActions, internalChat, snippets, triggerLinks, analytics, tickets, ticket, articles, article] as const;
export const rootRoutes = [helpCentre, helpArticle] as const;
