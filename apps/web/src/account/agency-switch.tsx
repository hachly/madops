// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Icon, Notice } from '@mados/ui';
import { useNavigate } from '@tanstack/react-router';
import { Building2 } from 'lucide-react';
import { useState } from 'react';
import { useApi, useSession } from '../api/api-context.tsx';
import { keepSession } from '../api/boot.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { SectionHeader } from '../settings/access.tsx';
import { FormDialog } from './parts.tsx';

export function AgencySwitchSection() {
  const { t } = useApp();
  const api = useApi();
  const navigate = useNavigate();
  const { session, setSession } = useSession();
  const [open, setOpen] = useState(false);
  const [done, setDone] = useState(false);
  return (
    <div className="flex max-w-180 flex-col gap-4" data-testid="settings-agency-switch">
      <SectionHeader title={t('account.agencySwitch.title')} />
      <Card title={t('account.agencySwitch.what')}>
        <ul className="flex list-disc flex-col gap-1 py-3 ps-8 pe-4 text-body text-text-secondary">
          <li>{t('account.agencySwitch.point.clients')}</li>
          <li>{t('account.agencySwitch.point.tools')}</li>
          <li>{t('account.agencySwitch.point.keep')}</li>
        </ul>
      </Card>
      {done ? (
        <Notice tone="success" title={t('account.agencySwitch.done')} data-testid="agency-switch-done" />
      ) : (
        <Button variant="primary" className="w-fit" onClick={() => setOpen(true)} data-testid="agency-switch-open">
          <Icon icon={Building2} size="sm" />
          {t('account.agencySwitch.button')}
        </Button>
      )}
      <FormDialog
        open={open}
        onClose={() => setOpen(false)}
        title={t('account.agencySwitch.confirmTitle')}
        description={t('account.agencySwitch.confirm')}
        submit={t('account.agencySwitch.button')}
        testId="agency-switch"
        onSubmit={async () => {
          try {
            await api.change('accounts.agency.switch', {});
            const fresh = await api.call('session.get', {});
            keepSession(api.cache, fresh);
            if (session) setSession({ ...session, account: { name: fresh.account.name, kind: fresh.account.kind } });
            setDone(true);
            void navigate({ to: '/agency' });
            return null;
          } catch (error) {
            return error as ToolCallError;
          }
        }}
      >
        {() => null}
      </FormDialog>
    </div>
  );
}
