// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { screens } from '../routes/screens.ts';
import { createRoute, lazyRouteComponent } from '@tanstack/react-router';
import { rootRoute, subAccountRoute } from '../routes/base.tsx';
import { validateReputationSearch } from '../reputation/search.ts';
import { validateMarketingSearch, validatePostSearch, validateReviewPageSearch } from './search.ts';
import { validateAdEditorSearch, validateAdsSearch } from './ads/search.ts';

const parent = () => subAccountRoute;

const marketing = createRoute({ getParentRoute: parent, path: 'marketing', validateSearch: validateMarketingSearch, component: lazyRouteComponent(screens.marketing, 'MarketingScreen') });
const post = createRoute({ getParentRoute: parent, path: 'marketing/posts/$postId', validateSearch: validatePostSearch, component: lazyRouteComponent(() => import('./post-page.tsx'), 'PostScreen') });
const email = createRoute({ getParentRoute: parent, path: 'marketing/emails/$campaignId', component: lazyRouteComponent(() => import('./email-page.tsx'), 'EmailCampaignScreen') });

const reputation = createRoute({ getParentRoute: parent, path: 'reputation', component: lazyRouteComponent(screens.reputation, 'ReputationScreen') });
const reputationOverview = createRoute({ getParentRoute: () => reputation, path: '/', component: lazyRouteComponent(screens.reputation, 'ReputationTabScreen') });
const reputationTab = createRoute({ getParentRoute: () => reputation, path: '$tab', validateSearch: validateReputationSearch, component: lazyRouteComponent(screens.reputation, 'ReputationTabScreen') });
const videoCollector = createRoute({ getParentRoute: parent, path: 'reputation/video-testimonials/collectors/$collectorId', staticData: { focus: true }, component: lazyRouteComponent(() => import('../reputation/video/collector-builder.tsx'), 'VideoCollectorScreen') });

const adManager = createRoute({ getParentRoute: parent, path: 'marketing/ads', validateSearch: validateAdsSearch, component: lazyRouteComponent(() => import('./ads/ad-manager.tsx'), 'AdManagerScreen') });
const adEditor = createRoute({ getParentRoute: parent, path: 'marketing/ad-campaigns/$adCampaignId', validateSearch: validateAdEditorSearch, staticData: { focus: true }, component: lazyRouteComponent(() => import('./ads/editor/editor-page.tsx'), 'AdEditorScreen') });

const ad = createRoute({ getParentRoute: parent, path: 'marketing/ads/$adId', component: lazyRouteComponent(() => import('./ad-page.tsx'), 'AdScreen') });

const affiliateProgram = createRoute({ getParentRoute: parent, path: 'marketing/affiliates/programs/$programId', component: lazyRouteComponent(() => import('./affiliate-program.tsx'), 'AffiliateProgramScreen') });

const prospect = createRoute({ getParentRoute: parent, path: 'marketing/prospects/$prospectId', component: lazyRouteComponent(() => import('./prospect-page.tsx'), 'ProspectScreen') });

const rssEmail = createRoute({ getParentRoute: parent, path: 'marketing/emails/rss/$rssId', component: lazyRouteComponent(() => import('./email-rss.tsx'), 'RssEmailScreen') });

export const routes = [marketing, post, email, rssEmail, adManager, adEditor, ad, affiliateProgram, prospect, reputation.addChildren([reputationOverview, reputationTab]), videoCollector] as const;
const campaignReview = createRoute({ getParentRoute: () => rootRoute, path: '/campaign-review/$token', component: lazyRouteComponent(() => import('./public-pages.tsx'), 'CampaignReviewScreen') });
const reviewPage = createRoute({ getParentRoute: () => rootRoute, path: '/reviews/$slug', validateSearch: validateReviewPageSearch, component: lazyRouteComponent(() => import('./public-pages.tsx'), 'ReviewPageScreen') });
const reviewWidget = createRoute({ getParentRoute: () => rootRoute, path: '/review-widget/$slug', component: lazyRouteComponent(() => import('./public-pages.tsx'), 'ReviewWidgetScreen') });
const testimonial = createRoute({ getParentRoute: () => rootRoute, path: '/testimonial/$token', component: lazyRouteComponent(() => import('./public-pages.tsx'), 'TestimonialScreen') });
const collector = createRoute({ getParentRoute: () => rootRoute, path: '/video/$slug', component: lazyRouteComponent(() => import('../reputation/video/collector-page.tsx'), 'CollectorPageScreen') });
const socialInvite = createRoute({ getParentRoute: () => rootRoute, path: '/social-invite/$token', component: lazyRouteComponent(() => import('./social-invite.tsx'), 'SocialInviteScreen') });

export const rootRoutes = [campaignReview, reviewPage, reviewWidget, testimonial, collector, socialInvite] as const;
