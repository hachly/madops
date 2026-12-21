// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useParams } from '@tanstack/react-router';
import { useState } from 'react';
import { useApi, useOptionalApi } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { mayShow, useMay } from '../shared/may.tsx';
import { contactKind } from '../records/kinds.ts';
import { RecordPage } from '../records/page/record-page.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { EraseDialog, PrivacyMenuItems } from './contact-privacy.tsx';
import { EmailStatus } from './email-status.tsx';
import { EngagementScore } from './engagement-score.tsx';
import { MessageButton } from './record-cards.tsx';

export function ContactScreen() {
  const { subAccountId, recordId } = useParams({ from: '/s/$subAccountId/contacts/$recordId' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="contacts" />;
  return <ContactPage key={recordId} subAccountId={subAccountId} recordId={recordId} />;
}

function ContactPage({ subAccountId, recordId }: { subAccountId: string; recordId: string }) {
  const { t } = useApp();
  const api = useApi();
  const { may, probe } = useMay(['contacts.export-data', 'contacts.erase', 'contacts.emails.verify', 'contacts.engagement-score.modify'], { failedIsNone: true });
  const canExport = mayShow(may, 'contacts.export-data');
  const canErase = mayShow(may, 'contacts.erase');
  const [erasing, setErasing] = useState<{ id: string; name: string } | null>(null);
  const nameOf = (row: Parameters<typeof contactKind.name>[0]) => contactKind.name(row) || t('records.unnamed');
  return (
    <>
      {probe}
      <RecordPage
        kind={contactKind}
        subAccountId={subAccountId}
        recordId={recordId}
        headerExtra={(row) => (
          <>
            <EmailStatus row={row} canVerify={mayShow(may, 'contacts.emails.verify')} onChanged={() => api.cache.invalidate('contacts.get', 'contacts.list')} />
            <EngagementScore row={row} canModify={mayShow(may, 'contacts.engagement-score.modify')} onChanged={() => api.cache.invalidate('contacts.get', 'contacts.list')} />
          </>
        )}
        headerActions={(row) => <MessageButton contactId={row.id} subAccountId={subAccountId} />}
        menuItems={(row) => canExport || canErase ? (
          <PrivacyMenuItems row={row} canExport={canExport} onErase={canErase ? () => setErasing({ id: row.id, name: nameOf(row) }) : null} />
        ) : null}
      />
      {canErase ? <EraseDialog contact={erasing} subAccountId={subAccountId} onClose={() => setErasing(null)} /> : null}
    </>
  );
}
