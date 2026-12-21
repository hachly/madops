// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Label, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Plus, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { PersonName, PersonPicker } from '../../shared/people.tsx';
import { AccessSelect, Frame, useDialogChange } from './dashboard-menu.tsx';
import { REPORTS_READS, type Report } from './types.ts';

type ShareRow = Report['shares'][number];
type Access = ShareRow['access'];

export function ReportShareDialog({ report, onClose }: { report: Report; onClose: () => void }) {
  const { t } = useApp();
  const [shares, setShares] = useState<ShareRow[]>(report.shares);
  const [person, setPerson] = useState<string | null>(null);
  const [role, setRole] = useState('');
  const { run, error } = useDialogChange(onClose, REPORTS_READS);
  const roles = useToolQuery('roles.list', {});
  const roleName = (id: string) => roles.data?.roles.find((r) => r.id === id)?.name ?? t('money.reports.shareRoleUnknown');
  const setAccess = (row: ShareRow, access: Access) => setShares((now) => now.map((s) => (s === row ? { ...s, access } : s)));
  const drop = (row: ShareRow) => setShares((now) => now.filter((s) => s !== row));
  const unshared = (roles.data?.roles ?? []).filter((r) => !shares.some((s) => s.roleId === r.id));
  return (
    <Frame
      title={t('money.report.share')}
      testId="report-share-dialog"
      error={error}
      onClose={onClose}
      onSave={() => void run({ tool: 'reports.update', input: { id: report.id, version: report.version, shares }, done: (r) => t('money.report.shared', { name: r.name }) })}
    >
      <ul className="flex flex-col gap-2" aria-label={t('money.report.sharedWith')}>
        {shares.map((s) => (
          <li key={s.userId ?? `role:${s.roleId ?? ''}`} className="flex flex-wrap items-center justify-between gap-2" data-testid="report-share-row" data-kind={s.userId ? 'user' : 'role'}>
            <span className="min-w-0 flex-1 basis-40 text-body text-text">
              {s.userId ? <PersonName userId={s.userId} /> : s.roleId ? t('money.reports.shareRole', { name: roleName(s.roleId) }) : null}
            </span>
            <span className="flex items-center gap-1">
              <AccessSelect value={s.access} onChange={(v) => setAccess(s, v as Access)} label={t('money.report.accessFor')} testId="report-share-access" />
              <Button size="icon-sm" variant="ghost" aria-label={t('money.report.unshare')} onClick={() => drop(s)} data-testid="report-share-remove">
                <Icon icon={Trash2} size="sm" />
              </Button>
            </span>
          </li>
        ))}
      </ul>
      <div className="flex flex-wrap items-end gap-2">
        <div className="min-w-0 flex-1 basis-48">
          <PersonPicker id="report-share-person" value={person} onChange={setPerson} label={t('money.report.shareWithPerson')} />
        </div>
        <Button
          size="sm"
          disabled={person === null || shares.some((s) => s.userId === person)}
          onClick={() => {
            if (person === null) return;
            setShares((now) => [...now, { userId: person, access: 'view' }]);
            setPerson(null);
          }}
          data-testid="report-share-add-person"
        >
          <Icon icon={Plus} size="sm" />
          {t('money.report.addPerson')}
        </Button>
      </div>
      {unshared.length ? (
        <div className="flex flex-wrap items-end gap-2">
          <div className="flex min-w-0 flex-1 basis-48 flex-col gap-1">
            <Label htmlFor="report-share-role">{t('money.reports.shareWithRole')}</Label>
            <Select value={role} onValueChange={setRole}>
              <SelectTrigger id="report-share-role" data-testid="report-share-role">
                <SelectValue placeholder={t('money.reports.chooseRole')} />
              </SelectTrigger>
              <SelectContent>
                {unshared.map((r) => (
                  <SelectItem key={r.id} value={r.id}>
                    {r.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <Button
            size="sm"
            disabled={role === ''}
            onClick={() => {
              setShares((now) => [...now, { roleId: role, access: 'view' }]);
              setRole('');
            }}
            data-testid="report-share-add-role"
          >
            <Icon icon={Plus} size="sm" />
            {t('money.reports.addRole')}
          </Button>
        </div>
      ) : null}
    </Frame>
  );
}
