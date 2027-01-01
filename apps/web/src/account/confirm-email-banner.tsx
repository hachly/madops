// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Notice } from '@mados/ui';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { errorOf } from '../api/tools.ts';

export function ConfirmEmailBanner() {
  const { t } = useApp();
  const api = useApi();
  const read = useToolQuery('auth.email-confirmation.get', {});
  const [sent, setSent] = useState<'no' | 'sending' | 'sent'>('no');
  const [problem, setProblem] = useState<string | null>(null);
  if (read.data?.unconfirmed !== true) return null;
  const again = () => {
    setSent('sending');
    setProblem(null);
    api.change('auth.email-confirmation.send', {}).then(
      () => setSent('sent'),
      (error: unknown) => {
        setSent('no');
        setProblem(errorOf(error).message);
      },
    );
  };
  return (
    <div className="px-4 pt-3 md:px-6">
      <Notice
        tone="warning"
        title={t(read.data.byPassword ? 'emailConfirm.bannerByPassword' : 'emailConfirm.banner', { email: read.data.email })}
        {...(problem === null ? {} : { description: problem })}
        data-testid="confirm-email-banner"
        action={
          sent === 'sent' ? (
            <span className="text-small text-text-secondary">{t('emailConfirm.sent')}</span>
          ) : (
            <Button size="sm" disabled={sent === 'sending'} onClick={again} data-testid="confirm-email-again">
              {t('emailConfirm.again')}
            </Button>
          )
        }
      />
    </div>
  );
}
