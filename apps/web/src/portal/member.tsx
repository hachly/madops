// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createRoute, lazyRouteComponent } from '@tanstack/react-router';
import { Award, BookOpen, CalendarClock, CalendarDays, FolderOpen, HandCoins, House, LifeBuoy, Receipt, ShoppingBag, UserRound, UsersRound, type LucideIcon } from 'lucide-react';
import type { MessageKey } from '../i18n/translator.ts';
import { memberRoute } from '../routes/base.tsx';

export interface MemberNavItem {
  id: string;
  path: string;
  label: MessageKey;
  icon: LucideIcon;
  part: string | null;
}

const memberNav: readonly MemberNavItem[] = [
  { id: 'home', path: '', label: 'member.home', icon: House, part: null },
  { id: 'courses', path: 'courses', label: 'portal.portalPart.courses', icon: BookOpen, part: 'courses' },
  { id: 'communities', path: 'communities', label: 'portal.portalPart.communities', icon: UsersRound, part: 'communities' },
  { id: 'events', path: 'events', label: 'portal.portalPart.events', icon: CalendarDays, part: 'events' },
  { id: 'bookings', path: 'bookings', label: 'portal.m.book.title', icon: CalendarClock, part: 'bookings' },
  { id: 'catalogue', path: 'catalogue', label: 'portal.m.shop.title', icon: ShoppingBag, part: 'catalogue' },
  { id: 'billing', path: 'billing', label: 'portal.m.billing', icon: Receipt, part: 'invoices' },
  { id: 'tickets', path: 'tickets', label: 'portal.m.help.title', icon: LifeBuoy, part: 'tickets' },
  { id: 'files', path: 'files', label: 'portal.portalPart.files', icon: FolderOpen, part: 'files' },
  { id: 'certificates', path: 'certificates', label: 'portal.part.certificates', icon: Award, part: 'courses' },
  { id: 'affiliate', path: 'affiliate', label: 'portal.m.aff.title', icon: HandCoins, part: 'affiliate' },
  { id: 'profile', path: 'profile', label: 'portal.m.profile', icon: UserRound, part: null },
];

export function memberNavOf(home: { parts: readonly string[]; booking: boolean } | undefined, affiliate: boolean): MemberNavItem[] {
  const shown = memberNav.filter((item) => item.part === null || (item.part === 'affiliate' ? affiliate : home?.parts.includes(item.part)));
  return home?.booking ? [...shown].sort((a, b) => rank(a) - rank(b)) : shown;
}

const rank = (item: MemberNavItem) => (item.id === 'home' ? 0 : item.id === 'bookings' ? 1 : 2);

const parent = () => memberRoute;
const home = createRoute({ getParentRoute: parent, path: '/', component: lazyRouteComponent(() => import('./member/home.tsx'), 'MemberHomeScreen') });
const courses = createRoute({ getParentRoute: parent, path: 'courses', component: lazyRouteComponent(() => import('./member/learn.tsx'), 'MemberCoursesScreen') });
const course = createRoute({ getParentRoute: parent, path: 'courses/$courseId', component: lazyRouteComponent(() => import('./member/learn.tsx'), 'MemberCourseScreen') });
const lesson = createRoute({ getParentRoute: parent, path: 'courses/$courseId/lessons/$lessonId', component: lazyRouteComponent(() => import('./member/learn.tsx'), 'MemberLessonScreen') });
const certificates = createRoute({ getParentRoute: parent, path: 'certificates', component: lazyRouteComponent(() => import('./member/learn.tsx'), 'MemberCertificatesScreen') });
const events = createRoute({ getParentRoute: parent, path: 'events', component: lazyRouteComponent(() => import('./member/account.tsx'), 'MemberEventsScreen') });
const billing = createRoute({ getParentRoute: parent, path: 'billing', component: lazyRouteComponent(() => import('./member/account.tsx'), 'MemberBillingScreen') });
const files = createRoute({ getParentRoute: parent, path: 'files', component: lazyRouteComponent(() => import('./member/account.tsx'), 'MemberFilesScreen') });
const profile = createRoute({ getParentRoute: parent, path: 'profile', component: lazyRouteComponent(() => import('./member/account.tsx'), 'MemberProfileScreen') });
const affiliate = createRoute({ getParentRoute: parent, path: 'affiliate', component: lazyRouteComponent(() => import('./member/affiliate.tsx'), 'MemberAffiliateScreen') });
const communities = createRoute({ getParentRoute: parent, path: 'communities', component: lazyRouteComponent(() => import('./member/community.tsx'), 'MemberCommunitiesScreen') });
const group = createRoute({ getParentRoute: parent, path: 'communities/$groupId', component: lazyRouteComponent(() => import('./member/community.tsx'), 'MemberGroupScreen') });
const leaderboard = createRoute({ getParentRoute: parent, path: 'communities/$groupId/leaderboard', component: lazyRouteComponent(() => import('./member/community.tsx'), 'MemberLeaderboardScreen') });
const bookings = createRoute({ getParentRoute: parent, path: 'bookings', component: lazyRouteComponent(() => import('./member/shop.tsx'), 'MemberBookingsScreen') });
const catalogue = createRoute({ getParentRoute: parent, path: 'catalogue', component: lazyRouteComponent(() => import('./member/shop.tsx'), 'MemberCatalogueScreen') });
const memberPage = createRoute({ getParentRoute: parent, path: 'pages/$pageId', component: lazyRouteComponent(() => import('./member/page.tsx'), 'MemberPageScreen') });
const live = createRoute({ getParentRoute: parent, path: 'live/$sessionId', component: lazyRouteComponent(() => import('./member/community.tsx'), 'MemberLiveScreen') });
const messages = createRoute({ getParentRoute: parent, path: 'messages', component: lazyRouteComponent(() => import('./member/messages.tsx'), 'MemberMessagesScreen') });
const thread = createRoute({ getParentRoute: parent, path: 'messages/$contactId', component: lazyRouteComponent(() => import('./member/messages.tsx'), 'MemberThreadScreen') });
const tickets = createRoute({ getParentRoute: parent, path: 'tickets', component: lazyRouteComponent(() => import('./member/tickets.tsx'), 'MemberTicketsScreen') });
const ticket = createRoute({ getParentRoute: parent, path: 'tickets/$ticketId', component: lazyRouteComponent(() => import('./member/tickets.tsx'), 'MemberTicketScreen') });
const join = createRoute({ getParentRoute: parent, path: 'join', component: () => null });
const reset = createRoute({ getParentRoute: parent, path: 'reset', component: () => null });

export const memberRoutes = [home, courses, course, lesson, certificates, communities, group, leaderboard, live, memberPage, messages, thread, events, bookings, catalogue, billing, tickets, ticket, files, affiliate, profile, join, reset] as const;
