// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Icon, Mono, Switch } from '@mados/ui';
import { Copy } from 'lucide-react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { useToast } from '../../shell/toasts.tsx';
import type { Project } from '../types.ts';

export function ShareDialog({ project, open, onClose }: { project: Project; open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const toast = useToast();
  const current = useToolQuery('sites.projects.share.get', open ? { id: project.id } : null);
  const on = current.data?.on ?? false;
  const link = current.data?.url ?? null;
  const turn = async (next: boolean) => {
    await act({ tool: 'sites.projects.share', input: { id: project.id, on: next }, done: (r) => (r.on ? t('sites.share.on') : t('sites.share.off')), refresh: ['sites.projects.share.get'] });
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('sites.share.title')} description={t('sites.share.description')} closeLabel={t('shell.close')} data-testid="share-dialog">
        <label className="flex items-center gap-2 text-body text-text">
          <Switch checked={on} disabled={!current.data} onCheckedChange={(next) => void turn(next)} data-testid="share-switch" />
          {t('sites.share.switch')}
        </label>
        {on && link ? (
          <div className="flex items-center gap-2 rounded-md border border-border p-2">
            <Mono className="min-w-0 flex-1 break-all text-mono-meta" data-testid="share-link">
              {link}
            </Mono>
            <Button
              size="icon-sm"
              variant="ghost"
              aria-label={t('sites.form.copy')}
              onClick={() =>
                void navigator.clipboard.writeText(link).then(
                  () => toast({ message: t('sites.form.copied') }),
                  () => toast({ message: t('sites.form.copyFailed'), tone: 'danger' }),
                )
              }
            >
              <Icon icon={Copy} size="sm" />
            </Button>
          </div>
        ) : null}
      </DialogContent>
    </Dialog>
  );
}
