// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useParams } from '@tanstack/react-router';
import { useOptionalApi } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { companyKind } from '../records/kinds.ts';
import { RecordList } from '../records/list/record-list.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { HEADER_ALIASES } from './contacts-pages.tsx';
import { ListActions, ListBulkActions } from './list-actions.tsx';

const COMPANY_COLUMNS = ['name', 'domain', 'phone', 'email', 'city', 'taxNumber'] as const;
const COMPANY_ALIASES: Readonly<Record<string, readonly string[]>> = {
  name: HEADER_ALIASES['companyName'] ?? [],
  domain: ['Company Domain Name', 'Company Domain', 'Domain Name'],
  phone: [...(HEADER_ALIASES['phone'] ?? []), 'Company Phone'],
  email: [...(HEADER_ALIASES['email'] ?? []), 'Company Email'],
  city: HEADER_ALIASES['city'] ?? [],
  taxNumber: ['Tax ID', 'VAT Number', 'VAT ID', 'EIN'],
};
const EXPORTABLE = new Set<string>([...COMPANY_COLUMNS, 'ownerId', 'followerIds', 'createdAt', 'contactCount']);

export function CompaniesScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/companies' });
  const api = useOptionalApi();
  const { t } = useApp();
  if (!api) return <ModulePage module="companies" />;
  const standard = COMPANY_COLUMNS.map((key) => {
    const field = companyKind.standardFields.find((f) => f.key === key);
    return { key, label: field ? t(field.label) : key, aliases: COMPANY_ALIASES[key] ?? [] };
  });
  return (
    <RecordList
      key={subAccountId}
      kind={companyKind}
      subAccountId={subAccountId}
      actions={
        <ListActions
          kind={companyKind}
          subAccountId={subAccountId}
          duplicatesPath="companies/duplicates"
          importConfig={{
            kind: 'company',
            tools: { start: 'companies.import.start', get: 'companies.import.get' },
            rowResults: true,
            newFields: true,
            standard,
            options: 'update-existing',
            refresh: ['companies.list', 'companies.get'],
            title: t('crm.import.title', { records: t('records.company.many') }),
          }}
        />
      }
      bulkActions={(bulk) => <ListBulkActions kind={companyKind} subAccountId={subAccountId} bulk={bulk} lead={['name']} allowed={(key) => EXPORTABLE.has(key) || !companyKind.standardFields.some((f) => f.key === key)} />}
    />
  );
}
