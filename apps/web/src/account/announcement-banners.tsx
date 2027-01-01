// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Menu, MenuContent, MenuLabel, MenuTrigger, Notice } from '@mados/ui';
import { useNavigate } from '@tanstack/react-router';
import { ChevronDown, X } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolOutput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { SubAccountChoices } from '../shell/switcher.tsx';
import { useToast } from '../shell/toasts.tsx';
import { AppLink } from './parts.tsx';
import { errorOf } from '../api/tools.ts';

type Banner = ToolOutput<'announcements.feed'>['announcements'][number];

const TONES = { critical: 'danger', warning: 'warning', general: 'info' } as const;

const staysAsIs = (link: string) => link.startsWith('/s/') || link === '/agency' || link.startsWith('/agency/');

function ChooseClient({ button }: { button: NonNullable<Banner['button']> }) {
  const { t } = useApp();
  const navigate = useNavigate();
  return (
    <Menu>
      <MenuTrigger asChild>
        <Button size="sm" data-testid="announcement-button">
          {button.text}
          <Icon icon={ChevronDown} size="sm" />
        </Button>
      </MenuTrigger>
      <MenuContent align="end" collisionPadding={8} className="w-80 max-w-(--radix-dropdown-menu-content-available-width) p-2">
        <MenuLabel>{t('shell.subAccount.choose')}</MenuLabel>
        <SubAccountChoices currentId={null} onPick={(id) => void navigate({ href: `/s/${id}${button.link}` })} />
      </MenuContent>
    </Menu>
  );
}

export function AnnouncementButton({ button, subAccountId }: { button: NonNullable<Banner['button']>; subAccountId: string | null }) {
  if (button.opens === 'inside' && subAccountId === null && !staysAsIs(button.link)) return <ChooseClient button={button} />;
  return button.opens === 'outside' ? (
    <Button asChild size="sm">
      <a href={button.link} target="_blank" rel="noopener noreferrer" data-testid="announcement-button">
        {button.text}
      </a>
    </Button>
  ) : (
    <Button asChild size="sm">
      <AppLink href={staysAsIs(button.link) ? button.link : `/s/${subAccountId}${button.link}`} data-testid="announcement-button">
        {button.text}
      </AppLink>
    </Button>
  );
}

export function AnnouncementBanners({ subAccountId }: { subAccountId: string | null }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const feed = useToolQuery('announcements.feed', {});
  const [dismissed, setDismissed] = useState<ReadonlySet<string>>(new Set());
  const shown = (feed.data?.announcements ?? []).filter((a) => !dismissed.has(a.id));
  if (shown.length === 0) return null;

  const dismiss = (banner: Banner) => {
    setDismissed((was) => new Set(was).add(banner.id));
    if (banner.frequency === 'always') return;
    void api.change('announcements.dismiss', { id: banner.id }).catch((error: unknown) => {
      setDismissed((was) => {
        const next = new Set(was);
        next.delete(banner.id);
        return next;
      });
      toast({ message: errorOf(error).message, tone: 'danger' });
    });
  };

  return (
    <div className="flex flex-col gap-2 px-4 pt-3 md:px-6" data-testid="announcement-banners">
      {shown.map((banner) => (
        <Notice
          key={banner.id}
          tone={TONES[banner.priority]}
          title={banner.body}
          data-testid="announcement-banner"
          data-announcement={banner.id}
          data-priority={banner.priority}
          action={
            <div className="flex items-center gap-1">
              {banner.button ? <AnnouncementButton button={banner.button} subAccountId={subAccountId} /> : null}
              <Button variant="ghost" size="icon-sm" aria-label={t('announcements.banner.dismiss')} onClick={() => dismiss(banner)} data-testid="announcement-dismiss">
                <Icon icon={X} size="sm" />
              </Button>
            </div>
          }
        />
      ))}
    </div>
  );
}
