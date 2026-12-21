// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Award, BookOpen, CalendarDays, ClipboardCheck, Film, Flag, MonitorSmartphone, PanelsTopLeft, Tag, Trophy, Users, UsersRound } from 'lucide-react';
import { lazyPart } from '../areas/lazy.ts';
import type { Area } from '../areas/types.ts';

export const area: Area = {
  settings: [
    { id: 'client-portal', group: 'business', icon: MonitorSmartphone, needsApi: true, tool: 'memberships.portal.get', component: lazyPart(async () => (await import('./settings/portal-settings.tsx')).PortalSettingsSection) },
  ],
  commands: [
    { id: 'portal-courses', path: 'memberships', label: 'portal.part.courses', keywords: 'portal.command.courses.keywords', icon: BookOpen },
    { id: 'portal-reviews', path: 'memberships/reviews', label: 'portal.part.reviews', keywords: 'portal.command.reviews.keywords', icon: ClipboardCheck, under: 'portal-courses' },
    { id: 'portal-offers', path: 'memberships/offers', label: 'portal.part.offers', keywords: 'portal.command.offers.keywords', icon: Tag },
    { id: 'portal-members', path: 'memberships/members', label: 'portal.part.members', keywords: 'portal.command.members.keywords', icon: Users },
    { id: 'portal-communities', path: 'memberships/communities', label: 'portal.part.communities', keywords: 'portal.command.communities.keywords', icon: UsersRound },
    { id: 'portal-reports', path: 'memberships/reports', label: 'portal.part.reports', keywords: 'portal.command.reports.keywords', icon: Flag, under: 'portal-communities' },
    { id: 'portal-points', path: 'memberships/points', label: 'portal.part.points', keywords: 'portal.command.points.keywords', icon: Trophy, under: 'portal-communities' },
    { id: 'portal-events', path: 'memberships/events', label: 'portal.part.events', keywords: 'portal.command.events.keywords', icon: CalendarDays },
    { id: 'portal-certificates', path: 'memberships/certificates', label: 'portal.part.certificates', keywords: 'portal.command.certificates.keywords', icon: Award },
    { id: 'portal-pages', path: 'memberships/pages', label: 'portal.part.pages', keywords: 'portal.command.pages.keywords', icon: PanelsTopLeft },
    { id: 'portal-videos', path: 'memberships/videos', label: 'portal.part.videos', keywords: 'portal.command.videos.keywords', icon: Film },
  ],
};
