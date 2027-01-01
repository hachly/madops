// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Checkbox, Label, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { useWholeList } from '../../shared/pages.tsx';

export function OpportunityLink({ contactId, value, onChange, saved, subAccountId }: { contactId: string | null; value: string | null; onChange: (id: string | null) => void; saved: boolean; subAccountId: string }) {
  const { t } = useApp();
  const [on, setOn] = useState(value !== null);
  const theirs = useWholeList('opportunities.list', 'opportunities', !saved && on && contactId ? { filter: { field: 'linked.contact', op: 'is', value: contactId }, sort: [{ field: 'createdAt', direction: 'desc' }] } : null);
  const linked = useToolQuery('opportunities.get', saved && value ? { id: value } : null);
  if (saved) {
    if (!value) return null;
    return (
      <div className="flex flex-col gap-1.5" data-testid="invoice-opportunity">
        <span className="text-body-medium text-text">{t('money.invoice.opportunity')}</span>
        {linked.data ? (
          <Link className="text-body text-text-accent hover:underline" to="/s/$subAccountId/opportunities/$recordId" params={{ subAccountId, recordId: value }}>
            {linked.data.name}
          </Link>
        ) : (
          <span className="text-body text-text-muted">{linked.error ? t('money.invoice.opportunityHidden') : '…'}</span>
        )}
      </div>
    );
  }
  const options = theirs.data?.opportunities ?? [];
  return (
    <div className="flex flex-col gap-3" data-testid="invoice-opportunity">
      <div className="flex items-center gap-2">
        <Checkbox
          id="invoice-link-opportunity"
          checked={on}
          disabled={!contactId}
          onCheckedChange={(v) => {
            setOn(v === true);
            if (v !== true) onChange(null);
          }}
        />
        <Label htmlFor="invoice-link-opportunity">{t('money.invoice.linkOpportunity')}</Label>
        {!contactId ? <span className="text-small text-text-muted">{t('money.invoice.linkOpportunityFirst')}</span> : null}
      </div>
      {on && contactId ? (
        theirs.data && options.length === 0 ? (
          <p className="text-small text-text-muted">{t('money.invoice.noOpportunities')}</p>
        ) : (
          <Select value={value ?? ''} onValueChange={(v) => onChange(v || null)}>
            <SelectTrigger className="sm:max-w-96" aria-label={t('money.invoice.opportunity')} data-testid="invoice-opportunity-pick">
              <SelectValue placeholder={t('money.invoice.pickOpportunity')} />
            </SelectTrigger>
            <SelectContent>
              {options.map((o) => (
                <SelectItem key={o.id} value={o.id}>
                  {o.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        )
      ) : null}
    </div>
  );
}
