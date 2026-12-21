// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { LifeBuoy } from 'lucide-react';
import { useState } from 'react';
import { useApi, useSession, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { SectionHeader } from '../settings/access.tsx';
import { SettingsCard, SettingsSection } from '../settings/section.tsx';
import { useToast } from '../shell/toasts.tsx';
import { errorOf, Loaded } from './parts.tsx';

type Status = 'waiting' | 'approved' | 'declined' | 'revoked' | 'expired';

interface OperatorRequest {
  id: string;
  operatorId: string;
  subAccountIds: string[];
  scope: 'read' | 'read-write';
  status: Status;
  expiresAt: string;
  hours: number;
  reason: string;
}

const STATUSES: readonly Status[] = ['waiting', 'approved', 'declined', 'revoked', 'expired'];
const TONE = { waiting: 'warning', approved: 'success', declined: 'neutral', revoked: 'neutral', expired: 'neutral' } as const;
const READS = ['operator-access.list'] as const;

export function OperatorAccessSection() {
  const { t, format } = useApp();
  const { session } = useSession();
  const api = useApi();
  const toast = useToast();
  const [status, setStatus] = useState<Status | 'all'>('all');
  const requests = useToolQuery('operator-access.list', status === 'all' ? {} : { status });
  const name = (id: string) => session?.subAccounts.find((s) => s.id === id)?.name ?? t('operatorAccess.otherSubAccount');
  const act = async (tool: string, input: object, done: string) => {
    try {
      await api.changeNamed(tool, input);
      api.cache.invalidate(...READS);
      toast({ message: done });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };
  const decide = (r: OperatorRequest, decision: 'approve' | 'decline') => void act('operator-access.decide', { id: r.id, decision }, decision === 'approve' ? t('operatorAccess.approved') : t('operatorAccess.declined'));
  return (
    <SettingsSection width="form" data-testid="settings-operator-access">
      <SectionHeader
        title={t('settings.section.operator-access')}
        actions={
          <Select value={status} onValueChange={(v) => setStatus(v as Status | 'all')}>
            <SelectTrigger className="w-44" aria-label={t('operatorAccess.filter')} data-testid="operator-status">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="all">{t('operatorAccess.all')}</SelectItem>
              {STATUSES.map((s) => (
                <SelectItem key={s} value={s}>
                  {t(`operatorAccess.status.${s}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        }
      />
      <Loaded query={requests} rows={2}>
        {(data) =>
          data.requests.length === 0 ? (
            <SettingsCard>
              <EmptyState icon={LifeBuoy} title={t('operatorAccess.empty')} />
            </SettingsCard>
          ) : (
            <ul className="flex flex-col gap-6" data-testid="operator-requests">
              {data.requests.map((r) => (
                <li key={r.id} data-testid="operator-request" data-status={r.status}>
                  <SettingsCard
                    title={r.scope === 'read' ? t('operatorAccess.read') : t('operatorAccess.readWrite')}
                    aside={<Badge tone={TONE[r.status]}>{t(`operatorAccess.status.${r.status}` as MessageKey)}</Badge>}
                    footer={
                      r.status === 'waiting' ? (
                        <>
                          <Button variant="ghost" onClick={() => decide(r, 'decline')} data-testid="operator-decline">
                            {t('operatorAccess.decline')}
                          </Button>
                          <Button variant="primary" onClick={() => decide(r, 'approve')} data-testid="operator-approve">
                            {t('operatorAccess.approve')}
                          </Button>
                        </>
                      ) : r.status === 'approved' ? (
                        <Button variant="danger" onClick={() => void act('operator-access.revoke', { id: r.id }, t('operatorAccess.ended'))} data-testid="operator-revoke">
                          {t('operatorAccess.end')}
                        </Button>
                      ) : undefined
                    }
                  >
                    <div className="flex flex-col gap-2 px-6 py-4">
                      <p className="text-body text-text" data-testid="operator-reason">
                        {r.reason}
                      </p>
                      <p className="text-small text-text-secondary">{t('operatorAccess.where', { subAccounts: format.list(r.subAccountIds.map(name)) })}</p>
                      <p className="text-small text-text-muted">
                        {r.status === 'approved'
                          ? t('operatorAccess.until', { time: format.dateTime(new Date(r.expiresAt)) })
                          : r.status === 'waiting'
                            ? t('operatorAccess.forHours', { hours: format.number(r.hours) })
                            : t('operatorAccess.asked', { hours: format.number(r.hours) })}
                      </p>
                    </div>
                  </SettingsCard>
                </li>
              ))}
            </ul>
          )
        }
      </Loaded>
    </SettingsSection>
  );
}
