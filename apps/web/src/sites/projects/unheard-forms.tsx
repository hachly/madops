// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Notice } from '@mados/ui';
import { useApp } from '../../app-context.tsx';
import { useOpenAssistant } from '../../shell/assistant-panel.tsx';
import type { Project } from '../types.ts';

export function UnheardForms({ project, onAsk }: { project: Project; onAsk?: () => void }) {
  const { t } = useApp();
  const openAssistant = useOpenAssistant();
  if (project.unheardForms.length === 0) return null;
  const forms = project.unheardForms.map(({ page, form }) => (form ? `${page} (${form})` : page)).join(', ');
  const ask = () => {
    onAsk?.();
    openAssistant?.({ prompt: t('sites.unheard.ask', { forms }), about: [{ kind: 'site', id: project.id, label: project.name }] });
  };
  return (
    <Notice
      tone="warning"
      title={t('sites.unheard.title')}
      description={forms}
      action={openAssistant ? <Button size="sm" onClick={ask} data-testid="connect-unheard-forms">{t('sites.unheard.connect')}</Button> : undefined}
      data-testid="unheard-forms"
    />
  );
}
