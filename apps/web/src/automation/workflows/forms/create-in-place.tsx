// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon } from '@mados/ui';
import { Plus } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApi } from '../../../api/api-context.tsx';
import { ToolCallError } from '../../../api/tools.ts';
import { useApp } from '../../../app-context.tsx';
import { mayShow, useMay } from '../../../shared/may.tsx';
import { NewCalendarDialog } from '../../calendars/new-calendar.tsx';
import { NameDialog } from '../list-dialogs.tsx';

const PIPELINE_TOOLS = ['pipelines.create'] as const;
const CALENDAR_TOOLS = ['calendars.create'] as const;

function NewRow({ words, onClick, testId }: { words: string; onClick: () => void; testId: string }) {
  return (
    <div className="border-t border-border p-1">
      <Button size="sm" variant="ghost" className="w-full justify-start" onClick={onClick} data-testid={testId}>
        <Icon icon={Plus} size="sm" />
        {words}
      </Button>
    </div>
  );
}

export function useNewPipeline(onMade: (id: string) => void): { footer: ReactNode; dialog: ReactNode } {
  const { t } = useApp();
  const api = useApi();
  const [open, setOpen] = useState(false);
  const { may, probe } = useMay(PIPELINE_TOOLS);
  return {
    footer: mayShow(may, 'pipelines.create') ? <NewRow words={t('automation.newPipeline')} onClick={() => setOpen(true)} testId="new-pipeline" /> : null,
    dialog: (
      <>
      {probe}
      <NameDialog
        open={open}
        title={t('automation.newPipeline')}
        label={t('automation.newPipelineName')}
        initial=""
        submit={t('automation.newPipelineCreate')}
        onClose={() => setOpen(false)}
        testId="new-pipeline-dialog"
        onDone={async (name) => {
          try {
            const { data } = await api.change('pipelines.create', { name, stages: [{ name: t('settings.pipelines.defaultStage.new') }, { name: t('settings.pipelines.defaultStage.won') }] });
            api.cache.invalidate('pipelines.list');
            onMade(data.id);
            return null;
          } catch (caught) {
            return caught instanceof ToolCallError ? caught : new ToolCallError({ code: 'internal', message: String(caught) });
          }
        }}
      />
      </>
    ),
  };
}

export function useNewCalendar(onMade: (id: string) => void): { footer: ReactNode; dialog: ReactNode } {
  const { t } = useApp();
  const api = useApi();
  const [open, setOpen] = useState(false);
  const { may, probe } = useMay(CALENDAR_TOOLS);
  return {
    footer: mayShow(may, 'calendars.create') ? <NewRow words={t('automation.newCalendar')} onClick={() => setOpen(true)} testId="new-calendar" /> : null,
    dialog: (
      <>
      {probe}
      <NewCalendarDialog
        open={open}
        onClose={() => setOpen(false)}
        onCreated={(id) => {
          api.cache.invalidate('calendars.list');
          onMade(id);
          setOpen(false);
        }}
        onMenu={() => setOpen(false)}
      />
      </>
    ),
  };
}
