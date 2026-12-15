// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { Plug, X } from 'lucide-react';
import { useState } from 'react';
import { useApp } from '../app-context.tsx';

const hiddenKey = (subAccountId: string, id: string) => `madops.setup-hidden.${subAccountId}.${id}`;

function wasHidden(key: string): boolean {
  try {
    return localStorage.getItem(key) === '1';
  } catch {
    return false;
  }
}

export interface SetupCardProps {
  id: string;
  subAccountId: string;
  missing: boolean | undefined;
  title: string;
  description: string;
  action: string;
  section: string;
}

export function SetupCard({ id, subAccountId, missing, title, description, action, section }: SetupCardProps) {
  const { t } = useApp();
  const key = hiddenKey(subAccountId, id);
  const [hidden, setHidden] = useState(() => wasHidden(key));
  if (!missing || hidden) return null;
  const hide = () => {
    try {
      localStorage.setItem(key, '1');
    } catch {
    }
    setHidden(true);
  };
  return (
    <div className="flex flex-wrap items-center gap-3 rounded-md border border-border bg-surface p-3" data-testid={`setup-card-${id}`}>
      <Icon icon={Plug} size="sm" className="shrink-0 text-text-accent" />
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="text-body font-medium text-text">{title}</span>
        <span className="text-small text-text-muted">{description}</span>
      </div>
      <Button asChild variant="primary" size="sm">
        <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section }} data-testid={`setup-card-${id}-go`}>
          {action}
        </Link>
      </Button>
      <Button variant="ghost" size="icon" aria-label={t('setup.hide')} onClick={hide} data-testid={`setup-card-${id}-hide`}>
        <Icon icon={X} size="sm" />
      </Button>
    </div>
  );
}
