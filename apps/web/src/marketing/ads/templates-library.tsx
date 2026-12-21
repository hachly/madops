// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, Notice } from '@mados/ui';
import type { TemplateCard } from '@mados/shared/templates';
import { useState } from 'react';
import { useApp } from '../../app-context.tsx';
import { useAct } from '../../money/common.tsx';
import { TemplateLibrary as SharedLibrary } from '../../shared/templates/template-library.tsx';
import { AD_READS, type AdAccountRow } from './common.tsx';

export function TemplateLibrary({ account, onBack, onUsed }: { account: AdAccountRow; onBack: () => void; onUsed: (adCampaignId: string) => void }) {
  const { t } = useApp();
  const act = useAct();
  const [using, setUsing] = useState<TemplateCard | null>(null);
  const [refused, setRefused] = useState<string | null>(null);
  const pageName = account.pages.find((p) => p.ref === account.defaultPageRef)?.name ?? account.pages[0]?.name ?? account.name;

  const use = async (template: TemplateCard) => {
    setRefused(null);
    setUsing(template);
    const out = await act({
      tool: 'ad-templates.use',
      input: { id: template.id, adAccountId: account.id },
      done: () => t('ads.templates.started', { name: template.name }),
      refresh: [...AD_READS, 'templates.list'],
      undoable: false,
      onError: (e) => {
        setRefused(e.message);
        return true;
      },
    });
    if (out) onUsed(out.adCampaignId);
  };

  return (
    <>
      <SharedLibrary
        open
        onClose={onBack}
        type="ad"
        title={t('ads.templates.title')}
        context={{ pageName }}
        chooseLabel={t('ads.templates.choose')}
        empty={{ title: t('ads.templates.empty') }}
        onChoose={(card) => void use(card)}
        testPrefix="ads-template"
      />
      <Dialog open={using !== null} onOpenChange={(o) => (o || refused === null ? null : setUsing(null))}>
        <DialogContent title={t('ads.templates.adding')} description={using ? t('ads.templates.addingLine', { name: using.name, account: account.name }) : undefined} closeLabel={t('shell.close')} data-testid="ads-template-progress">
          {refused ? (
            <>
              <Notice tone="danger" title={t('ads.templates.refused')} description={refused} data-testid="ads-template-refused" />
              <div className="flex justify-end">
                <Button
                  onClick={() => {
                    setUsing(null);
                    setRefused(null);
                  }}
                  data-testid="ads-template-back"
                >
                  {t('ads.templates.backToLibrary')}
                </Button>
              </div>
            </>
          ) : (
            <div className="h-2 w-full overflow-hidden rounded-full bg-chip" role="status">
              <div className="h-full w-1/3 animate-pulse rounded-full bg-accent" />
            </div>
          )}
        </DialogContent>
      </Dialog>
    </>
  );
}
