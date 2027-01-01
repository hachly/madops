// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { useOptionalApi } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { companyKind } from '../records/kinds.ts';
import { RecordPage } from '../records/page/record-page.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { OpportunitiesCard, RecordTasksCard } from './record-cards.tsx';

export function CompanyScreen() {
  const { subAccountId, recordId } = useParams({ from: '/s/$subAccountId/companies/$recordId' });
  const api = useOptionalApi();
  const { t, format } = useApp();
  if (!api) return <ModulePage module="companies" />;
  return (
    <RecordPage
      key={recordId}
      kind={companyKind}
      subAccountId={subAccountId}
      recordId={recordId}
      headerExtra={(row) =>
        typeof row['contactCount'] === 'number' ? <Badge data-testid="company-contacts">{t('crm.company.contacts', { count: format.number(row['contactCount']) })}</Badge> : null
      }
      main={(row) => <RecordTasksCard recordId={row.id} subAccountId={subAccountId} />}
      side={(row) => <OpportunitiesCard filter={{ field: 'companyId', op: 'is', value: row.id }} subAccountId={subAccountId} companyId={row.id} />}
    />
  );
}
