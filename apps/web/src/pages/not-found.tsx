// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { BrandMark, Button, EmptyState } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { CircleHelp } from 'lucide-react';
import { useEffect } from 'react';
import { useSession } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { pageTitle } from '../index.ts';
import { homeOf } from '../routes/home.ts';
import { SubAccountSwitcher } from '../shell/switcher.tsx';

export function NotFound() {
  const { t, brand } = useApp();
  const { session } = useSession();
  useEffect(() => {
    document.title = pageTitle(t('notFound.title'), brand.name);
  }, [t, brand.name]);
  const home = homeOf(session);
  return (
    <div className="flex min-h-dvh flex-col items-center justify-center gap-4 bg-bg">
      {session ? (
        <div data-menu className="w-sidebar pt-2">
          <SubAccountSwitcher currentId={null} label={t('shell.subAccount.switch')} />
        </div>
      ) : (
        <div className="flex items-center gap-2" data-testid="not-found-brand">
          <BrandMark name={brand.name} logoUrl={brand.logoUrl} darkLogoUrl={brand.darkLogoUrl} />
          <span className="text-product-name text-text">{brand.name}</span>
        </div>
      )}
      <EmptyState
        icon={CircleHelp}
        title={t('notFound.title')}
        action={
          <Button asChild variant="primary">
            <Link {...home} data-testid="not-found-home">
              {session ? t('notFound.home') : t('notFound.signIn')}
            </Link>
          </Button>
        }
      />
    </div>
  );
}
