// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { appointmentPage, screens, workflowEditor } from '../routes/screens.ts';
import { createRoute, lazyRouteComponent } from '@tanstack/react-router';
import { rootRoute, subAccountRoute } from '../routes/base.tsx';
import { validateCalendarEditorSearch, validateCalendarSettingsSearch } from './calendars/settings-search.ts';
import { validateAppointmentListSearch, validateAppointmentSearch, validateCalendarsSearch, validateWorkflowSearch, validateWorkflowsSearch } from './search.ts';

const parent = () => subAccountRoute;

const workflows = createRoute({ getParentRoute: parent, path: 'automation', validateSearch: validateWorkflowsSearch, component: lazyRouteComponent(screens.automation, 'WorkflowsScreen') });
const workflowsOverview = createRoute({ getParentRoute: parent, path: 'automation/overview', component: lazyRouteComponent(() => import('./workflows/overview-page.tsx'), 'WorkflowsOverviewScreen') });
const workflowsSettings = createRoute({ getParentRoute: parent, path: 'automation/settings', component: lazyRouteComponent(() => import('./workflows/global-settings-page.tsx'), 'WorkflowsSettingsScreen') });
const workflow = createRoute({ getParentRoute: parent, path: 'automation/workflows/$workflowId', validateSearch: validateWorkflowSearch, component: lazyRouteComponent(workflowEditor, 'WorkflowScreen') });

const calendars = createRoute({ getParentRoute: parent, path: 'calendars', validateSearch: validateCalendarsSearch, component: lazyRouteComponent(screens.calendars, 'CalendarsScreen') });
const calendarsList = createRoute({ getParentRoute: parent, path: 'calendars/list', validateSearch: validateAppointmentListSearch, component: lazyRouteComponent(screens.calendars, 'AppointmentListScreen') });
const appointment = createRoute({ getParentRoute: parent, path: 'calendars/appointments/$bookingId', validateSearch: validateAppointmentSearch, component: lazyRouteComponent(appointmentPage, 'AppointmentScreen') });
const calendarsSettings = createRoute({ getParentRoute: parent, path: 'calendars/settings', validateSearch: validateCalendarSettingsSearch, component: lazyRouteComponent(screens['calendars/settings'], 'CalendarSettingsScreen') });
const calendarEditor = createRoute({ getParentRoute: parent, path: 'calendars/settings/$calendarId', validateSearch: validateCalendarEditorSearch, component: lazyRouteComponent(() => import('./calendars/calendar-editor.tsx'), 'CalendarEditorScreen') });

const bookingPage = createRoute({ getParentRoute: () => rootRoute, path: '/book/$slug', component: lazyRouteComponent(() => import('./calendars/booking-page.tsx'), 'BookingPageScreen') });

const bookingDetails = createRoute({ getParentRoute: () => rootRoute, path: '/book/details/$id/$token', component: lazyRouteComponent(() => import('./calendars/booking-details-page.tsx'), 'BookingDetailsScreen') });

const bookingManage = createRoute({ getParentRoute: () => rootRoute, path: '/book/manage/$id/$token', component: lazyRouteComponent(() => import('./calendars/booking-manage-page.tsx'), 'BookingManageScreen') });

export const routes = [workflows, workflowsOverview, workflowsSettings, workflow, calendars, calendarsList, appointment, calendarsSettings, calendarEditor] as const;
export const rootRoutes = [bookingDetails, bookingManage, bookingPage] as const;
