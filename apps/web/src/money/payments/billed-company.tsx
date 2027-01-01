// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { addressLines } from '@mados/shared';
import { useMemo } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { companyKind } from '../../records/kinds.ts';
import { addressOf } from '../../records/page/contact-general.tsx';
import type { RecordRow } from '../../records/types.ts';
import { useCountryName } from '../../shared/country-picker.tsx';
import { RecordPicker } from '../../shared/record-picker.tsx';

export function useBilledCompany(companyId: string | null, sent: readonly string[] | null | undefined, home: string | null): readonly string[] {
  const { t } = useApp();
  const countryName = useCountryName();
  const row = useToolQuery('companies.get', companyId && !sent ? { id: companyId } : null).data as RecordRow | undefined;
  if (sent) return sent;
  if (!companyId || !row) return [];
  const text = (key: string) => (typeof row[key] === 'string' ? row[key] : '');
  const at = addressOf(row);
  return [text('name'), ...(at ? addressLines({ ...at, city: text('city') }, (country) => (country === home ? '' : countryName(country))) : [text('city')]), text('taxNumber') && `${t('money.invoiceSettings.taxNumber')}: ${text('taxNumber')}`].filter(Boolean);
}

export function BilledCompany({ id, contactId, value, onChange }: { id: string; contactId: string | null; value: string | null; onChange: (id: string | null) => void }) {
  const { t } = useApp();
  const links = useToolQuery('records.links.list', contactId ? { recordId: contactId } : null).data?.links;
  const only = useMemo(() => {
    const theirs = new Map(links?.flatMap(({ other }) => (other.kind === 'company' ? [[other.id, other.name]] : [])));
    return theirs.size === 1 ? [...theirs].map(([company, label]) => ({ id: company, label }))[0] : null;
  }, [links]);
  return <RecordPicker id={id} kind={companyKind} label={t(companyKind.words.one)} value={value} onChange={onChange} first={only ?? null} clearable />;
}
