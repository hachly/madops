// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { screens } from '../routes/screens.ts';
import { createRoute, lazyRouteComponent, redirect } from '@tanstack/react-router';
import { subAccountRoute } from '../routes/base.tsx';
import { validateAgentsSearch } from './search.ts';

const parent = () => subAccountRoute;

const list = createRoute({ getParentRoute: parent, path: 'ai-agents', validateSearch: validateAgentsSearch, component: lazyRouteComponent(screens['ai-agents'], 'AgentsScreen') });
const agent = createRoute({ getParentRoute: parent, path: 'ai-agents/agents/$agentId', staticData: { focus: true }, component: lazyRouteComponent(() => import('./agents/builder-page.tsx'), 'AgentScreen') });
const knowledgeBase = createRoute({ getParentRoute: parent, path: 'ai-agents/knowledge/$knowledgeBaseId', component: lazyRouteComponent(() => import('./knowledge/knowledge-page.tsx'), 'KnowledgeBaseScreen') });
const routine = createRoute({ getParentRoute: parent, path: 'ai-agents/routines/$routineId', component: lazyRouteComponent(() => import('./routines/routine-page.tsx'), 'RoutineScreen') });
const assistant = createRoute({
  getParentRoute: parent,
  path: 'ai-agents/assistant',
  beforeLoad: ({ params }) => {
    // eslint-disable-next-line @typescript-eslint/only-throw-error -- TanStack Router signals a redirect by throwing
    throw redirect({ to: '/s/$subAccountId/settings/$section', params: { subAccountId: params.subAccountId, section: 'assistant' }, replace: true });
  },
});

export const routes = [list, agent, knowledgeBase, routine, assistant] as const;
export const rootRoutes = [] as const;
