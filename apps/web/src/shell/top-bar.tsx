// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Button, Icon, Menu, MenuContent, MenuItem, MenuLabel, MenuSeparator, MenuTrigger, Tooltip, cn, shortcutLabel } from '@mados/ui';
import { Download, FileCode2, LogOut, Menu as MenuIcon, Search, Settings, Sparkles } from 'lucide-react';
import { createContext, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react';
import { useApp } from '../app-context.tsx';
import { NeedsAttentionButton, NotificationsButton } from './attention.tsx';
import { useInstall } from './install.ts';
import { SHORTCUTS } from './shortcuts.ts';
import { TopBarSlot } from './slots.tsx';

export const TopBarRow = createContext<{ row: RefObject<HTMLDivElement | null>; stack: (on: boolean) => void } | null>(null);

export interface TopBarProps {
  account?: {
    userName: string;
    onSignOut: () => void;
    onSettings?: () => void;
  };
  live: boolean;
  wholeAccount?: boolean;
  apple: boolean;
  assistantOpen: boolean;
  onSearch: () => void;
  onAssistant?: () => void;
  onToggleMenu: () => void;
  extra?: ReactNode;
  below?: ReactNode;
  hideModuleRowOnPhone?: boolean;
  title?: string | undefined;
}

export function TopBar({ account, live, wholeAccount = false, apple, assistantOpen, onSearch, onAssistant, onToggleMenu, extra, below, hideModuleRowOnPhone = false, title }: TopBarProps) {
  const { t } = useApp();
  const install = useInstall();
  const assistantKey = shortcutLabel(SHORTCUTS.assistant, apple);
  const rowRef = useRef<HTMLDivElement>(null);
  const [stacked, setStacked] = useState(false);
  const rowContext = useMemo(() => ({ row: rowRef, stack: setStacked }), []);
  const under = stacked && below !== undefined && below !== null;

  return (
    <header className="relative z-10 flex shrink-0 flex-col border-b border-border bg-surface">
      <div ref={rowRef} className={cn('flex flex-wrap items-center gap-x-1 ps-2 pe-3 md:flex-nowrap md:ps-0', under ? 'md:min-h-top-bar' : 'md:h-top-bar')}>
        <Button variant="ghost" size="icon" className="-ms-1.5 shrink-0 md:hidden" aria-label={t('shell.menu.expand')} onClick={onToggleMenu} data-testid="menu-toggle">
          <Icon icon={MenuIcon} />
        </Button>
        <Button variant="ghost" size="icon" className="shrink-0 md:hidden" aria-label={t('shell.search.button')} onClick={onSearch} data-testid="search-button">
          <Icon icon={Search} />
        </Button>

        {below ? (
          <TopBarRow.Provider value={rowContext}>
            <div className={cn('order-last w-full min-w-0 self-stretch md:order-none md:w-auto md:flex-1', hideModuleRowOnPhone && 'max-md:pointer-coarse:hidden')}>{below}</div>
          </TopBarRow.Provider>
        ) : null}
        {!below && title ? <h1 className="min-w-0 truncate px-2 text-heading text-text max-md:order-last max-md:w-full max-md:pb-3 md:px-4">{title}</h1> : null}
        <div className={cn('ms-auto flex h-top-bar shrink-0 items-center gap-1', under && 'md:absolute md:end-3 md:top-0')}>
          {extra}
          <TopBarSlot />
          {onAssistant ? (
            <Tooltip label={t('shell.assistant.label')} shortcut={assistantKey}>
              <Button
                variant={assistantOpen ? 'secondary' : 'ghost'}
                size="icon"
                aria-label={t('shell.assistant.label')}
                aria-pressed={assistantOpen}
                aria-keyshortcuts={apple ? 'Meta+J' : 'Control+J'}
                onClick={onAssistant}
                data-testid="assistant-toggle"
              >
                <Icon icon={Sparkles} />
              </Button>
            </Tooltip>
          ) : null}
          <NeedsAttentionButton live={live} wholeAccount={wholeAccount} />
          <NotificationsButton live={live} />

          {account ? (
            <Menu>
              <MenuTrigger asChild>
                <button type="button" className="tap-area inline-flex shrink-0 rounded-full pointer-coarse:relative pointer-coarse:ms-1" aria-label={t('shell.account.label', { name: account.userName })} data-testid="account-menu">
                  <Avatar name={account.userName} size={28} />
                </button>
              </MenuTrigger>
              <MenuContent>
                <MenuLabel>{account.userName}</MenuLabel>
                <MenuSeparator />
                {account.onSettings ? (
                  <MenuItem onSelect={account.onSettings}>
                    <Icon icon={Settings} size="sm" />
                    {t('shell.account.preferences')}
                  </MenuItem>
                ) : null}
                {install.installed ? null : install.install ? (
                  <MenuItem onSelect={install.install}>
                    <Icon icon={Download} size="sm" />
                    {t('shell.account.install')}
                  </MenuItem>
                ) : (
                  <MenuItem disabled>
                    <Icon icon={Download} size="sm" />
                    {t('shell.account.installHow')}
                  </MenuItem>
                )}
                <MenuItem asChild>
                  <a href="/source" target="_blank" rel="noreferrer" data-testid="account-source">
                    <Icon icon={FileCode2} size="sm" />
                    {t('shell.account.source')}
                  </a>
                </MenuItem>
                <MenuItem onSelect={account.onSignOut}>
                  <Icon icon={LogOut} size="sm" />
                  {t('shell.account.signOut')}
                </MenuItem>
              </MenuContent>
            </Menu>
          ) : null}
        </div>
      </div>
    </header>
  );
}
