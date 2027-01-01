// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Combobox, EmptyState, PageHeader, Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { TEMPLATE_LISTS, TEMPLATE_TYPES, type TemplateCard, type TemplateType } from '@mados/shared/templates';
import { useNavigate, useSearch } from '@tanstack/react-router';
import { Building2 } from 'lucide-react';
import { useBoot } from '../api/boot.ts';
import { useApp } from '../app-context.tsx';
import { mayShow, useMay } from '../shared/may.tsx';
import { TEMPLATE_GROUPS, TEMPLATE_KINDS, groupWords, typeNoun, typeWords } from '../shared/templates/registry.ts';
import { TemplateBrowser } from '../shared/templates/template-library.tsx';
import { WorkspaceDestination } from '../shell/workspace-destination.tsx';
import { useToast } from '../shell/toasts.tsx';
import type { TemplatesSearch } from './search.ts';

const ACCOUNT_TOOLS = [...new Set(TEMPLATE_TYPES.filter((x) => TEMPLATE_KINDS[x].scope === 'either').map((x) => TEMPLATE_LISTS[x].tool))];

export function TemplatesPage() {
  const { t } = useApp();
  const search: TemplatesSearch = useSearch({ from: '/agency/templates' });
  const navigate = useNavigate();
  const toast = useToast();
  const { may, probe } = useMay(ACCOUNT_TOOLS);
  const boot = useBoot();
  const list = boot.data?.may.includes('clients.list') ? boot.data.session.subAccounts : [];
  const types = TEMPLATE_TYPES.filter((x) => TEMPLATE_KINDS[x].scope !== 'either' || mayShow(may, TEMPLATE_LISTS[x].tool));
  const type = types.find((x) => x === search.type) ?? types[0] ?? 'funnel';
  const kind = TEMPLATE_KINDS[type];
  const client = list.find((c) => c.id === search.client);
  const clientId = client?.id;
  const set = (next: { type: TemplateType; client?: string }) => void navigate({ to: '/agency/templates', search: next, replace: true });
  const groups = TEMPLATE_GROUPS.map((group) => ({ group, items: types.filter((x) => TEMPLATE_KINDS[x].group === group) })).filter((g) => g.items.length > 0);
  const needsClient = kind.scope === 'sub-account';

  const choose = (card: TemplateCard) => {
    const home = kind.home;
    if (home.at === 'agency') {
      void navigate({ href: `/agency/${home.path}` });
      return;
    }
    const target = clientId ?? list[0]?.id;
    if (!target) return;
    const name = list.find((c) => c.id === target)?.name ?? '';
    toast({ message: t('templates.page.opened', { type: t(typeWords(type)), name, template: card.name }) });
    void navigate({ href: `/s/${target}/${home.path}` });
  };

  if (needsClient && client?.otherBrand) return <WorkspaceDestination key={client.id} subAccountId={client.id} />;

  const typePicker = (
    <Select value={type} onValueChange={(v) => set({ type: types.find((x) => x === v) ?? type, ...(clientId ? { client: clientId } : {}) })}>
      <SelectTrigger className="w-full sm:w-56" aria-label={t('templates.page.type')} data-testid="agency-templates-type">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {groups.map(({ group, items }) => (
          <SelectGroup key={group}>
            <div className="px-2 pt-2 pb-1 text-caption-medium text-text-muted">{t(groupWords(group))}</div>
            {items.map((x) => (
              <SelectItem key={x} value={x} data-testid={`agency-templates-type-${x}`}>
                {t(typeWords(x))}
              </SelectItem>
            ))}
          </SelectGroup>
        ))}
      </SelectContent>
    </Select>
  );

  const picker = (
    <Combobox
      testId="agency-templates-client"
      className="w-full sm:w-72"
      options={list.map((c) => ({ id: c.id, label: c.name }))}
      value={clientId ?? null}
      onValueChange={(id) => set(id ? { type, client: id } : { type })}
      text={{ label: t('templates.page.subAccount'), placeholder: t('templates.page.pickSubAccount'), search: t('menuLayouts.find'), empty: t('agency.rebilling.noMatch') }}
    />
  );

  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="agency-templates">
      {probe}
      <PageHeader title={t('templates.page.title')} />
      <div className="flex min-h-0 flex-1 flex-col gap-4 px-4 pt-4 pb-8 md:px-6">
        <div className="flex flex-wrap items-center gap-2" data-testid="agency-templates-toolbar">
          {typePicker}
          {needsClient && list.length > 0 ? picker : null}
        </div>
        {needsClient && boot.data && list.length === 0 ? (
          <EmptyState icon={Building2} title={t('templates.page.noSubAccounts')} data-testid="agency-templates-no-clients" />
        ) : needsClient && !clientId ? (
          <EmptyState icon={kind.icon} title={t('templates.page.needsSubAccount', { type: t(typeNoun(type)) })} data-testid="agency-templates-pick" />
        ) : (
          <TemplateBrowser type={type} subAccountId={needsClient ? clientId : undefined} onChoose={choose} chooseLabel={t('templates.choose')} testPrefix="agency-template" />
        )}
      </div>
    </div>
  );
}
