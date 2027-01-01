// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Card } from '@mados/ui';
import { HandCoins } from 'lucide-react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { CopyLine } from '../../marketing/common.tsx';
import { useMoney } from '../../money/common.tsx';
import { MemberRead, MemberTitle } from './parts.tsx';

const TONE = { pending: 'neutral', payable: 'accent', paid: 'success', reversed: 'warning', void: 'warning' } as const;

export function MemberAffiliateScreen() {
  const { t, format } = useApp();
  const money = useMoney();
  const mine = useToolQuery('affiliates.portal.get', {});
  return (
    <div data-testid="member-affiliate">
      <MemberTitle title={t('portal.m.aff.title')} />
      <MemberRead query={mine} empty={(d) => d.affiliates.length === 0} icon={HandCoins} emptyTitle={t('portal.m.aff.none')}>
        {(d) => (
          <div className="flex flex-col gap-4">
            {d.affiliates.map((a) => (
              <Card key={a.id} title={a.programName} data-testid="member-affiliate-program">
                <div className="flex flex-col gap-4 p-4">
                  {a.status === 'active' ? <CopyLine value={a.referralUrl} testId="member-affiliate-link" /> : <p className="text-body text-text-muted">{t('portal.m.aff.off')}</p>}
                  <dl className="grid grid-cols-2 gap-3 sm:grid-cols-4">
                    {[
                      ['clicks', format.number(a.clicks)],
                      ['sales', format.number(a.sales)],
                      ['owed', money(a.owed)],
                      ['paid', money(a.paid)],
                    ].map(([id, value]) => (
                      <div key={id} className="flex flex-col gap-0.5 rounded-md border border-border p-3" data-testid={`member-affiliate-${id}`}>
                        <dt className="text-small text-text-muted">{t(`portal.m.aff.${id}` as MessageKey)}</dt>
                        <dd className="text-title-sm tabular-nums text-text">{value}</dd>
                      </div>
                    ))}
                  </dl>
                  {a.commissions.length ? (
                    <ul className="flex flex-col divide-y divide-border">
                      {a.commissions.map((c) => (
                        <li key={c.id} className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2" data-testid="member-affiliate-sale">
                          <span className="min-w-0 flex-1 truncate text-body text-text">{t('portal.m.aff.sale', { name: c.customerFirstName ?? t('portal.m.aff.customer'), total: money(c.amount) })}</span>
                          <span className="text-small text-text-muted">{format.date(new Date(c.earnedAt))}</span>
                          <Badge tone={TONE[c.status]}>{t(`portal.m.aff.status.${c.status}` as MessageKey)}</Badge>
                          <span className="tabular-nums text-body-medium text-text">{money(c.commission)}</span>
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <p className="text-body text-text-muted">{t('portal.m.aff.noSales')}</p>
                  )}
                </div>
              </Card>
            ))}
          </div>
        )}
      </MemberRead>
    </div>
  );
}
