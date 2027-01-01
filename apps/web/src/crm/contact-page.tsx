// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import { Button, Icon, MenuItem } from '@mados/ui';
import { useParams } from '@tanstack/react-router';
import { GitMerge } from 'lucide-react';
import { useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { mayShow, useMay } from '../shared/may.tsx';
import { contactKind } from '../records/kinds.ts';
import { valuesOf } from '../records/page/contact-general.tsx';
import { RecordPage } from '../records/page/record-page.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import type { RecordRow } from '../records/types.ts';
import { ModulePage } from '../pages/module-page.tsx';
import { EraseDialog, ExportDialog, PrivacyMenuItems } from './contact-privacy.tsx';
import { EmailStatus } from './email-status.tsx';
import { EngagementScore } from './engagement-score.tsx';
import { MaybeSame } from './maybe-same.tsx';
import { MessageButton, upcomingOf } from './record-cards.tsx';
import { SamePersonDialog } from './same-person.tsx';
import { UnconfirmedAddresses } from './unconfirmed-addresses.tsx';

export function ContactScreen() {
  const { subAccountId, recordId } = useParams({ from: '/s/$subAccountId/contacts/$recordId' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="contacts" />;
  return <ContactPage key={recordId} subAccountId={subAccountId} recordId={recordId} />;
}

function ContactPage({ subAccountId, recordId }: { subAccountId: string; recordId: string }) {
  const { t } = useApp();
  const api = useApi();
  const { may, probe } = useMay(['contacts.export-data', 'contacts.erase', 'contacts.emails.verify', 'contacts.engagement-score.modify', 'contacts.merge.preview', 'contacts.merge.apply', 'calendars.bookings.list', 'contacts.update', 'contacts.addresses.confirm'], { failedIsNone: true });
  const canExport = mayShow(may, 'contacts.export-data');
  const canErase = mayShow(may, 'contacts.erase');
  const [merging, setMerging] = useState(false);
  const canMerge = mayShow(may, 'contacts.merge.preview') && mayShow(may, 'contacts.merge.apply');
  const [erasing, setErasing] = useState<{ id: string; name: string } | null>(null);
  const [exporting, setExporting] = useState<{ id: string; name: string } | null>(null);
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
            {mayShow(may, 'calendars.bookings.list') ? <OtherPhone row={row} canAdd={mayShow(may, 'contacts.update')} onChanged={() => api.cache.invalidate('contacts.get', 'contacts.list')} /> : null}
            <MaybeSame contactId={row.id} className="w-full" />
            <UnconfirmedAddresses row={row} canConfirm={mayShow(may, 'contacts.addresses.confirm')} onChanged={() => api.cache.invalidate('contacts.get')} />
          </>
        )}
        headerActions={(row) => <MessageButton contactId={row.id} subAccountId={subAccountId} />}
        menuItems={(row) => canMerge || canExport || canErase ? (
          <>
            {canMerge ? (
              <MenuItem onSelect={() => setMerging(true)} data-testid="record-same-person">
                <Icon icon={GitMerge} size="sm" />
                {t('crm.samePerson.open')}
              </MenuItem>
            ) : null}
            <PrivacyMenuItems onExport={canExport ? () => setExporting({ id: row.id, name: nameOf(row) }) : null} onErase={canErase ? () => setErasing({ id: row.id, name: nameOf(row) }) : null} />
          </>
        ) : null}
      />
      {merging ? <SamePersonDialog contactId={recordId} subAccountId={subAccountId} onClose={() => setMerging(false)} /> : null}
      {exporting ? <ExportDialog contact={exporting} onClose={() => setExporting(null)} /> : null}
      {canErase ? <EraseDialog contact={erasing} subAccountId={subAccountId} onClose={() => setErasing(null)} /> : null}
    </>
  );
}

function OtherPhone({ row, canAdd, onChanged }: { row: RecordRow; canAdd: boolean; onChanged: () => void }) {
  const { t } = useApp();
  const change = useChange();
  const [busy, setBusy] = useState(false);
  const list = useToolQuery('calendars.bookings.list', upcomingOf(row.id));
  const phones = valuesOf(row, 'phones');
  const other = list.data?.bookings.filter((b) => b.contactId === row.id).map((b) => b.bookedAs?.phone).find((phone) => phone !== undefined && !phones.some((p) => p.value === phone));
  if (other === undefined) return null;
  const add = () => {
    setBusy(true);
    void change({ tool: 'contacts.update', input: { id: row.id, version: row.version, phones: [...phones.map(({ value, label, primary }) => ({ value, label, primary })), { value: other }] }, done: t('crm.otherPhone.added'), after: onChanged }).finally(() => setBusy(false));
  };
  return (
    <span className="flex w-full flex-wrap items-center gap-x-1" data-testid="other-phone">
      {t('crm.otherPhone.typed')}
      <bdi className="text-text">{displayPhone(other)}</bdi>
      {canAdd ? (
        <Button size="sm" variant="ghost" disabled={busy} onClick={add} data-testid="other-phone-add">
          {t('crm.otherPhone.add')}
        </Button>
      ) : null}
    </span>
  );
}
