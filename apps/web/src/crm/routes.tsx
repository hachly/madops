// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { details, screens } from '../routes/screens.ts';
import { projectTemplate } from '../routes/tabs.ts';
import { createRoute, lazyRouteComponent } from '@tanstack/react-router';
import { subAccountRoute } from '../routes/base.tsx';
import { validateObjectsSearch, validateOpportunitiesSearch, validatePipelinesSearch, validateTasksSearch } from './search.ts';

const parent = () => subAccountRoute;

const contacts = createRoute({ getParentRoute: parent, path: 'contacts', component: lazyRouteComponent(screens.contacts, 'ContactsScreen') });
const contact = createRoute({ getParentRoute: parent, path: 'contacts/$recordId', component: lazyRouteComponent(details.contact, 'ContactScreen') });
const contactDuplicates = createRoute({ getParentRoute: parent, path: 'contacts/duplicates', component: lazyRouteComponent(screens['contacts/duplicates'], 'ContactDuplicatesScreen') });
const contactsBulk = createRoute({ getParentRoute: parent, path: 'contacts/bulk-actions', component: lazyRouteComponent(() => import('./bulk-history.tsx'), 'BulkHistoryScreen') });
const contactsTrash = createRoute({ getParentRoute: parent, path: 'contacts/trash', component: lazyRouteComponent(() => import('./record-trash.tsx'), 'ContactsTrashScreen') });

const companies = createRoute({ getParentRoute: parent, path: 'companies', component: lazyRouteComponent(screens.companies, 'CompaniesScreen') });
const company = createRoute({ getParentRoute: parent, path: 'companies/$recordId', component: lazyRouteComponent(details.company, 'CompanyScreen') });
const companyDuplicates = createRoute({ getParentRoute: parent, path: 'companies/duplicates', component: lazyRouteComponent(screens['companies/duplicates'], 'CompanyDuplicatesScreen') });
const companiesTrash = createRoute({ getParentRoute: parent, path: 'companies/trash', component: lazyRouteComponent(() => import('./record-trash.tsx'), 'CompaniesTrashScreen') });

const opportunities = createRoute({ getParentRoute: parent, path: 'opportunities', validateSearch: validateOpportunitiesSearch, component: lazyRouteComponent(screens.opportunities, 'OpportunitiesScreen') });
const opportunitiesBulk = createRoute({ getParentRoute: parent, path: 'opportunities/bulk-actions', component: lazyRouteComponent(() => import('./bulk-history.tsx'), 'OpportunitiesBulkHistoryScreen') });
const opportunitiesTrash = createRoute({ getParentRoute: parent, path: 'opportunities/trash', component: lazyRouteComponent(() => import('./record-trash.tsx'), 'OpportunitiesTrashScreen') });
const opportunityPipelines = createRoute({ getParentRoute: parent, path: 'opportunities/pipelines', validateSearch: validatePipelinesSearch, component: lazyRouteComponent(screens['opportunities/pipelines'], 'PipelinesScreen') });
const opportunity = createRoute({ getParentRoute: parent, path: 'opportunities/$recordId', component: lazyRouteComponent(details.opportunity, 'OpportunityScreen') });

const tasks = createRoute({
  getParentRoute: parent,
  path: 'tasks',
  validateSearch: validateTasksSearch,
  beforeLoad: ({ search }) => search.view === 'projects' && !projectTemplate.current()
    ? Promise.all([screens.tasks(), projectTemplate.read()]).then(() => undefined)
    : undefined,
  component: lazyRouteComponent(screens.tasks, 'TasksScreen'),
});
const task = createRoute({ getParentRoute: parent, path: 'tasks/$recordId', component: lazyRouteComponent(details.task, 'TaskScreen') });
const project = createRoute({ getParentRoute: parent, path: 'tasks/projects/$recordId', component: lazyRouteComponent(details.task, 'ProjectScreen') });

const objects = createRoute({ getParentRoute: parent, path: 'objects', validateSearch: validateObjectsSearch, component: lazyRouteComponent(() => import('./objects-pages.tsx'), 'ObjectsScreen') });
const objectRecord = createRoute({ getParentRoute: parent, path: 'objects/$recordId', component: lazyRouteComponent(() => import('./objects-pages.tsx'), 'ObjectRecordScreen') });
const objectsTrash = createRoute({ getParentRoute: parent, path: 'objects/trash', validateSearch: validateObjectsSearch, component: lazyRouteComponent(() => import('./record-trash.tsx'), 'ObjectsTrashScreen') });

export const routes = [contacts, contact, contactDuplicates, contactsBulk, contactsTrash, companies, company, companyDuplicates, companiesTrash, opportunities, opportunitiesBulk, opportunitiesTrash, opportunityPipelines, opportunity, tasks, task, project, objects, objectRecord, objectsTrash] as const;
export const rootRoutes = [] as const;
