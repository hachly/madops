// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { BarChart3, Building2, CalendarDays, ChartColumn, Handshake, LayoutList, LayoutTemplate, Link2, ListOrdered, Mail, MapPin, Megaphone, Rss, Send, Settings2, Share2, Star, Store, UserCheck, Users, Video } from 'lucide-react';
import { lazyPart } from '../areas/lazy.ts';
import type { Area } from '../areas/types.ts';

export const area: Area = {
  settings: [
    { id: 'social-accounts', group: 'integrations', icon: Share2, needsApi: true, tool: 'social-accounts.list', component: lazyPart(async () => (await import('./social-accounts-section.tsx')).SocialAccountsSection) },
    { id: 'review-sites', group: 'integrations', icon: Star, needsApi: true, tool: 'review-sources.list', component: lazyPart(async () => (await import('../reputation/review-sites-section.tsx')).ReviewSitesSection) },
    { id: 'ad-accounts', group: 'integrations', icon: Megaphone, needsApi: true, tool: 'ad-accounts.list', component: lazyPart(async () => (await import('./ad-accounts-section.tsx')).AdAccountsSection) },
  ],
  commands: [
    { id: 'marketing-all', path: 'marketing', label: 'marketing.type.all', keywords: 'marketing.command.all.keywords', icon: CalendarDays },
    { id: 'marketing-social', path: 'marketing?type=social', label: 'marketing.command.social', keywords: 'marketing.command.social.keywords', icon: Share2, covers: ['marketing/posts'] },
    { id: 'marketing-queues', path: 'marketing?type=queues', label: 'marketing.type.queues', keywords: 'marketing.command.queues.keywords', icon: ListOrdered, under: 'marketing-social' },
    { id: 'marketing-feeds', path: 'marketing?type=feeds', label: 'marketing.type.feeds', keywords: 'marketing.command.feeds.keywords', icon: Rss, under: 'marketing-social' },
    { id: 'marketing-templates', path: 'marketing?type=templates', label: 'marketing.type.templates', keywords: 'marketing.command.templates.keywords', icon: LayoutTemplate, under: 'marketing-social' },
    { id: 'marketing-statistics', path: 'marketing?type=statistics', label: 'marketing.command.statistics', keywords: 'marketing.command.statistics.keywords', icon: BarChart3, under: 'marketing-social' },
    { id: 'marketing-emails', path: 'marketing?type=email', label: 'marketing.command.emails', keywords: 'marketing.command.emails.keywords', icon: Mail, covers: ['marketing/emails'] },
    { id: 'marketing-email-rss', path: 'marketing?type=email-rss', label: 'marketing.type.email-rss', keywords: 'marketing.command.email-rss.keywords', icon: Rss, under: 'marketing-emails', covers: ['marketing/emails/rss'] },
    { id: 'marketing-email-stats', path: 'marketing?type=email-stats', label: 'marketing.type.email-stats', keywords: 'marketing.command.email-stats.keywords', icon: BarChart3, under: 'marketing-emails' },
    { id: 'marketing-ads', path: 'marketing/ads', label: 'ads.command', keywords: 'ads.command.keywords', icon: Megaphone },
    { id: 'marketing-ad-calendar', path: 'marketing?type=ad', label: 'marketing.command.adCalendar', keywords: 'marketing.command.adCalendar.keywords', icon: CalendarDays, under: 'marketing-ads' },
    { id: 'marketing-audiences', path: 'marketing?type=audiences', label: 'marketing.type.audiences', keywords: 'marketing.command.audiences.keywords', icon: Users, under: 'marketing-ads' },
    { id: 'marketing-trigger-links', path: 'marketing?type=trigger-links', label: 'marketing.type.trigger-links', keywords: 'marketing.command.trigger-links.keywords', icon: Link2 },
    { id: 'marketing-affiliates', tool: 'affiliates.list', path: 'marketing?type=affiliates', label: 'marketing.command.affiliates', keywords: 'marketing.command.affiliates.keywords', icon: Handshake },
    { id: 'marketing-prospecting', path: 'marketing?type=prospecting', label: 'marketing.command.prospecting', keywords: 'marketing.command.prospecting.keywords', icon: Building2, covers: ['marketing/prospects'] },
    { id: 'marketing-approvals', path: 'marketing?mine=true&view=list', label: 'marketing.command.approvals', keywords: 'marketing.command.approvals.keywords', icon: UserCheck, searchOnly: true },
    { id: 'reputation-overview', path: 'reputation', label: 'reputation.tab.overview', keywords: 'reputation.command.overview.keywords', icon: ChartColumn },
    { id: 'reputation-requests', path: 'reputation/requests', label: 'reputation.tab.requests', keywords: 'reputation.command.requests.keywords', icon: Send },
    { id: 'reputation-reviews', path: 'reputation/reviews', label: 'reputation.tab.reviews', keywords: 'reputation.command.reviews.keywords', icon: Star },
    { id: 'reputation-video-testimonials', path: 'reputation/video-testimonials', label: 'reputation.tab.video-testimonials', keywords: 'reputation.command.video-testimonials.keywords', icon: Video },
    { id: 'reputation-widgets', path: 'reputation/widgets', label: 'reputation.tab.widgets', keywords: 'reputation.command.widgets.keywords', icon: LayoutList },
    { id: 'reputation-listings', path: 'reputation/listings', label: 'reputation.tab.listings', keywords: 'reputation.command.listings.keywords', icon: Store },
    { id: 'reputation-google-profile', path: 'reputation/google-profile', label: 'reputation.tab.google-profile', keywords: 'reputation.command.google-profile.keywords', icon: MapPin },
    { id: 'reputation-settings', path: 'reputation/settings', label: 'reputation.tab.settings', keywords: 'reputation.command.settings.keywords', icon: Settings2 },
  ],
  recordSide: [{ kinds: ['contact'], component: lazyPart(async () => (await import('./contact-affiliate.tsx')).ContactAffiliateCard) }],
};
