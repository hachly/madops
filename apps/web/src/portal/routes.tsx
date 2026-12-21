// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { screens } from '../routes/screens.ts';
import { createRoute, lazyRouteComponent } from '@tanstack/react-router';
import { subAccountRoute } from '../routes/base.tsx';
import { validateCommunitySearch } from './search.ts';

const parent = () => subAccountRoute;

const memberships = createRoute({ getParentRoute: parent, path: 'memberships', component: lazyRouteComponent(screens.memberships, 'MembershipsScreen') });
const part = createRoute({ getParentRoute: parent, path: 'memberships/$part', component: lazyRouteComponent(screens.memberships, 'MembershipsScreen') });
const course = createRoute({ getParentRoute: parent, path: 'memberships/courses/$courseId', component: lazyRouteComponent(() => import('./courses/course-page.tsx'), 'CourseScreen') });
const lesson = createRoute({ getParentRoute: parent, path: 'memberships/courses/$courseId/lessons/$lessonId', component: lazyRouteComponent(() => import('./courses/lesson-page.tsx'), 'LessonScreen') });

const offer = createRoute({ getParentRoute: parent, path: 'memberships/offers/$offerId', component: lazyRouteComponent(() => import('./offers/offer-page.tsx'), 'OfferScreen') });
const member = createRoute({ getParentRoute: parent, path: 'memberships/members/$contactId', component: lazyRouteComponent(() => import('./members/member-page.tsx'), 'MemberScreen') });
const viewAs = createRoute({ getParentRoute: parent, path: 'memberships/members/$contactId/view', component: lazyRouteComponent(() => import('./members/view-as.tsx'), 'ViewAsScreen') });

const community = createRoute({ getParentRoute: parent, path: 'memberships/communities/$communityId', validateSearch: validateCommunitySearch, component: lazyRouteComponent(() => import('./communities/community-page.tsx'), 'CommunityScreen') });

const live = createRoute({ getParentRoute: parent, path: 'memberships/live/$sessionId', component: lazyRouteComponent(() => import('./communities/community-page.tsx'), 'LiveHostScreen') });

export const routes = [memberships, part, course, lesson, offer, member, viewAs, community, live] as const;
export const rootRoutes = [] as const;
