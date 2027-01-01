// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Boxes, Braces, FolderKanban, Columns3, Copy, CopyCheck, Gauge, Kanban, LayoutPanelLeft, Layers, Link2, ListChecks, Tags, TextCursorInput, Trash2, TrendingUp } from 'lucide-react';
import { lazyPart } from '../areas/lazy.ts';
import type { Area } from '../areas/types.ts';
import type { ComponentType } from 'react';

function forEachKind(load: () => Promise<ComponentType<{ kind: string }>>) {
  return lazyPart(async () => {
    const [{ ForEachKind }, section] = await Promise.all([import('../settings/record-kinds.tsx'), load()]);
    return function Section() {
      return <ForEachKind section={section} />;
    };
  });
}

export const area: Area = {
  settings: [
    {
      id: 'record-page',
      group: 'you',
      icon: LayoutPanelLeft,
      needsApi: true,
      tool: 'custom-fields.list',
      component: lazyPart(async () => {
        const [{ RecordPageLayoutSection }, { contactKind }] = await Promise.all([import('../settings/record-page-layout.tsx'), import('../records/kinds.ts')]);
        return function RecordPageSection() {
          return <RecordPageLayoutSection kind={contactKind.kind} module="contacts" />;
        };
      }),
    },
    { id: 'custom-fields', group: 'records', icon: TextCursorInput, needsApi: true, tool: 'custom-fields.list', component: forEachKind(async () => (await import('../settings/custom-fields.tsx')).CustomFieldsSection) },
    { id: 'custom-values', group: 'records', icon: Braces, needsApi: true, tool: 'custom-values.list', component: lazyPart(async () => (await import('../settings/custom-values.tsx')).CustomValuesSection) },
    { id: 'tags', group: 'records', icon: Tags, needsApi: true, tool: 'tags.list', component: lazyPart(async () => (await import('../settings/tags.tsx')).TagsSection) },
    { id: 'smart-lists', group: 'records', icon: ListChecks, needsApi: true, tool: 'records.smart-lists.list', component: forEachKind(async () => (await import('../settings/smart-lists.tsx')).SmartListsSection) },
    { id: 'pipelines', group: 'records', icon: Kanban, needsApi: true, tool: 'pipelines.list', component: lazyPart(async () => (await import('../settings/pipelines.tsx')).PipelinesSection) },
    { id: 'objects', group: 'records', icon: Boxes, needsApi: true, tool: 'custom-objects.list', component: lazyPart(async () => (await import('../settings/objects.tsx')).ObjectsSection) },
    { id: 'link-labels', group: 'records', icon: Link2, needsApi: true, tool: 'records.link-labels.list', component: lazyPart(async () => (await import('../settings/link-labels.tsx')).LinkLabelsSection) },
    { id: 'contacts', group: 'records', icon: Copy, needsApi: true, tool: 'contacts.settings.get', component: lazyPart(async () => (await import('../settings/contacts.tsx')).ContactsSettingsSection) },
    { id: 'engagement-score', group: 'records', icon: Gauge, needsApi: true, tool: 'contacts.engagement-score.rules.get', component: lazyPart(async () => (await import('../settings/engagement-score.tsx')).EngagementScoreSection) },
  ],
  commands: [
    { id: 'tasks-projects', tool: 'projects.list', path: 'tasks?view=projects', label: 'tasks.view.projects', keywords: 'tasks.command.projects.keywords', icon: FolderKanban },
    { id: 'objects', path: 'objects', label: 'crm.objects.title', keywords: 'crm.objects.keywords', icon: Boxes },
    { id: 'contacts-bulk-actions', path: 'contacts/bulk-actions', label: 'crm.bulkHistory.title', keywords: 'crm.bulkHistory.keywords', icon: Layers },
    { id: 'contact-duplicates', path: 'contacts/duplicates', label: 'crm.command.contactDuplicates', keywords: 'crm.command.contactDuplicates.keywords', icon: CopyCheck },
    { id: 'company-duplicates', path: 'companies/duplicates', label: 'crm.command.companyDuplicates', keywords: 'crm.command.companyDuplicates.keywords', icon: CopyCheck },
    { id: 'opportunities-forecast', path: 'opportunities?view=forecast', label: 'opportunities.view.forecast', keywords: 'crm.command.forecast.keywords', icon: TrendingUp },
    { id: 'opportunities-pipelines', path: 'opportunities/pipelines', label: 'crm.command.pipelines', keywords: 'crm.command.pipelines.keywords', icon: Columns3 },
    { id: 'opportunities-bulk-actions', path: 'opportunities/bulk-actions', label: 'crm.bulkHistory.title', keywords: 'crm.bulkHistory.opportunities.keywords', icon: Layers },
    { id: 'contacts-trash', tool: 'contacts.restore', path: 'contacts/trash', label: 'crm.trash.title', keywords: 'crm.command.contactsTrash.keywords', icon: Trash2 },
    { id: 'companies-trash', tool: 'companies.restore', path: 'companies/trash', label: 'crm.trash.companies', keywords: 'crm.command.companiesTrash.keywords', icon: Trash2 },
    { id: 'opportunities-trash', path: 'opportunities/trash', label: 'crm.trash.opportunities', keywords: 'crm.command.opportunitiesTrash.keywords', icon: Trash2, under: 'opportunities' },
    { id: 'contacts-custom-fields', path: 'settings/custom-fields', label: 'crm.command.customFields', keywords: 'crm.command.customFields.keywords', icon: TextCursorInput, tabOf: 'contacts' },
  ],
};
