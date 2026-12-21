// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { screens } from '../routes/screens.ts';
import { createRoute, lazyRouteComponent } from '@tanstack/react-router';
import { rootRoute, subAccountRoute } from '../routes/base.tsx';
import { validateEditorSearch, validateProjectSearch, validateSitesSearch, validateStudioSearch } from './search.ts';

const parent = () => subAccountRoute;

const sites = createRoute({ getParentRoute: parent, path: 'sites', validateSearch: validateSitesSearch, component: lazyRouteComponent(screens.sites, 'SitesScreen') });
const studio = createRoute({ getParentRoute: parent, path: 'sites/studio', validateSearch: validateStudioSearch, component: lazyRouteComponent(() => import('./studio/studio-page.tsx'), 'StudioScreen') });
const project = createRoute({ getParentRoute: parent, path: 'sites/$projectId', validateSearch: validateProjectSearch, component: lazyRouteComponent(() => import('./project/project-page.tsx'), 'ProjectScreen') });
const chatWidgets = createRoute({
  getParentRoute: parent,
  path: 'sites/chat-widgets',
  validateSearch: (search: Record<string, unknown>) => ({ ...(search['trash'] === true || search['trash'] === 'true' ? { trash: true } : {}), ...(search['new'] === true || search['new'] === 'true' ? { new: true } : {}) }),
  component: lazyRouteComponent(() => import('./widgets/widgets.tsx'), 'ChatWidgetsScreen'),
});
const chatWidget = createRoute({ getParentRoute: parent, path: 'sites/chat-widgets/$widgetId', staticData: { focus: true }, component: lazyRouteComponent(() => import('./widgets/widget-page.tsx'), 'ChatWidgetScreen') });
const editor = createRoute({ getParentRoute: parent, path: 'sites/$projectId/editor', validateSearch: validateEditorSearch, staticData: { focus: true }, component: lazyRouteComponent(() => import('./editor/editor-page.tsx'), 'EditorScreen') });

export const routes = [sites, studio, project, editor, chatWidgets, chatWidget] as const;
const webinarWatch = createRoute({ getParentRoute: () => rootRoute, path: '/webinar/watch/$token', component: lazyRouteComponent(() => import('./webinar-watch.tsx'), 'WebinarWatchScreen') });

const review = createRoute({ getParentRoute: () => rootRoute, path: '/site-review/$token', component: lazyRouteComponent(() => import('./review.tsx'), 'PageReview') });
export const rootRoutes = [webinarWatch, review] as const;
