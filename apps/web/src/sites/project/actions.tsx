// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Menu, MenuContent, MenuItem, MenuTrigger } from '@mados/ui';
import { ChevronDown, Eye, Rocket } from 'lucide-react';
import { useParams } from '@tanstack/react-router';
import { useCallback, useState } from 'react';
import { useApi } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { errorOf, useAct } from '../../money/common.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { PROJECT_READS } from '../common.tsx';
import { usePublish } from '../publish.tsx';
import type { Project } from '../types.ts';
import { useDownload } from './git.tsx';
import { useTakeDown } from '../projects/take-down.tsx';
import { SaveTemplateDialog, useMaySaveTemplate } from './save-template.tsx';
import { ShareDialog } from './share.tsx';

export function usePreview() {
  const api = useApi();
  const toast = useToast();
  return useCallback(
    async (input: { projectId: string; pageId?: string; version?: number }, before?: () => Promise<void>) => {
      const tab = window.open('', '_blank');
      try {
        await before?.();
        const made = await api.call('sites.previews.create', input);
        if (tab) tab.location.href = made.url;
        else window.open(made.url, '_blank', 'noopener');
      } catch (caught) {
        tab?.close();
        toast({ message: errorOf(caught).message, tone: 'danger' });
      }
    },
    [api, toast],
  );
}

export function ProjectActions({ project, pageId, beforeBuild }: { project: Project; pageId?: string | undefined; beforeBuild?: () => Promise<void> }) {
  const { t } = useApp();
  const act = useAct();
  const { publish: putLive, dialog: blanks } = usePublish();
  const preview = usePreview();
  const download = useDownload(project);
  const takeDown = useTakeDown();
  const [busy, setBusy] = useState(false);
  const [sharing, setSharing] = useState(false);
  const { subAccountId } = useParams({ strict: false });
  const saveTemplate = useMaySaveTemplate();
  const [saving, setSaving] = useState(false);
  const publish = async () => {
    setBusy(true);
    await beforeBuild?.();
    await putLive({ tool: 'sites.projects.publish', input: { id: project.id }, done: () => t('sites.project.publishedVersion', { version: project.version }), refresh: PROJECT_READS });
    setBusy(false);
  };
  const live = project.live;
  return (
    <>
      <Button onClick={() => void preview({ projectId: project.id, ...(pageId ? { pageId } : {}) }, beforeBuild)} data-testid="project-preview">
        <Icon icon={Eye} size="sm" />
        <span className="sr-only sm:not-sr-only">{t('sites.project.preview')}</span>
      </Button>
      <div className="flex items-center">
        <Button variant="primary" className="rounded-e-none" disabled={busy} onClick={() => void publish()} data-testid="project-publish">
          <Icon icon={Rocket} size="sm" />
          {live ? (
            <>
              <span className="sm:hidden">{t('sites.project.publish')}</span>
              <span className="sr-only sm:not-sr-only">{t('sites.project.republish')}</span>
            </>
          ) : (
            t('sites.project.publish')
          )}
        </Button>
        <Menu>
          <MenuTrigger asChild>
            <Button variant="primary" size="icon" className="rounded-s-none border-s border-accent-border" aria-label={t('sites.project.publishOptions')} data-testid="publish-options">
              <Icon icon={ChevronDown} size="sm" />
            </Button>
          </MenuTrigger>
          <MenuContent>
            {live ? (
              <MenuItem onSelect={() => window.open(live.url, '_blank', 'noopener')}>{t('sites.project.openLive')}</MenuItem>
            ) : null}
            <MenuItem disabled={!live} onSelect={() => void takeDown.unpublish(project)} data-testid="project-unpublish">
              {t('sites.list.unpublish')}
            </MenuItem>
            <MenuItem onSelect={() => setSharing(true)} data-testid="project-share">
              {t('sites.project.share')}
            </MenuItem>
            {project.source === 'static' ? (
              <MenuItem onSelect={() => void download('zip')} data-testid="project-download">
                {t('sites.git.exportCode')}
              </MenuItem>
            ) : null}
            {saveTemplate.may && subAccountId ? (
              <MenuItem onSelect={() => setSaving(true)} data-testid="save-template">
                {t('templates.save.title')}
              </MenuItem>
            ) : null}
            <MenuItem onSelect={() => void act({ tool: 'sites.projects.end-previews', input: { projectId: project.id }, done: (out: { ended: number }) => t('sites.project.previewsEnded', { count: out.ended }), refresh: [], undoable: false })}>
              {t('sites.project.endPreviews')}
            </MenuItem>
          </MenuContent>
        </Menu>
      </div>
      <ShareDialog project={project} open={sharing} onClose={() => setSharing(false)} />
      {blanks}
      {saveTemplate.probe}
      {takeDown.dialog}
      {saveTemplate.may && subAccountId ? <SaveTemplateDialog project={project} subAccountId={subAccountId} open={saving} onClose={() => setSaving(false)} /> : null}
    </>
  );
}
