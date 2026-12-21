// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, FieldRow, Mono, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Textarea } from '@mados/ui';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import type { Project } from '../types.ts';
import { ReadNotice } from '../../settings/access.tsx';

const REGIONS = ['eu', 'uk', 'us', 'other'] as const;
const MODES = ['ask', 'notice', 'off'] as const;
type Mode = (typeof MODES)[number];
type Purpose = 'necessary' | 'preferences' | 'analytics' | 'marketing';

interface ConsentBanner {
  projectId: string;
  wording: string;
  regions: Record<string, Mode>;
  floor: Record<string, Mode>;
  scripts: { name: string; purpose: Purpose | null; tracking: boolean }[];
}

export function ConsentPart({ project, onCode }: { project: Project; onCode: (() => void) | null }) {
  const { t } = useApp();
  const read = useToolQuery('sites.consent-banner.get', { projectId: project.id });
  return (
    <section className="flex flex-col gap-4" data-testid="part-consent-view">
      <h2 className="text-title-sm text-text">{t('sites.consent.title')}</h2>
      {read.error && !read.data ? <ReadNotice title={t('sites.list.readError')} error={read.error} /> : null}
      {read.data ? <ConsentForm key={JSON.stringify([read.data.wording, read.data.regions])} banner={read.data} onCode={onCode} /> : read.error ? null : <Skeleton className="h-40 w-full" />}
    </section>
  );
}

function ConsentForm({ banner, onCode }: { banner: ConsentBanner; onCode: (() => void) | null }) {
  const { t } = useApp();
  const act = useAct();
  const [wording, setWording] = useState(banner.wording);
  const [regions, setRegions] = useState<Record<string, Mode>>(banner.regions);
  const [error, setError] = useState<ToolCallError | null>(null);
  const dirty = wording !== banner.wording || REGIONS.some((r) => regions[r] !== banner.regions[r]);
  const save = async () => {
    const done = await act({
      tool: 'sites.consent-banner.update',
      input: { projectId: banner.projectId, wording: wording.trim(), regions },
      done: () => t('sites.consent.saved'),
      refresh: ['sites.consent-banner.get'],
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (done) setError(null);
  };
  const unnamed = banner.scripts.filter((s) => s.purpose === null);
  return (
    <form
      className="flex flex-col gap-4"
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
      data-testid="consent-form"
    >
      {error && !error.fieldMessage('regions') && !error.fieldMessage('wording') ? <Notice tone="danger" title={t('sites.page.notSaved')} description={error.message} /> : null}
      <Card title={t('sites.consent.banner')}>
        <div className="flex flex-col gap-1 p-3">
          <FieldRow label={t('sites.consent.wording')} htmlFor="consent-wording" error={error?.fieldMessage('wording') ?? null}>
            <Textarea id="consent-wording" rows={4} value={wording} onChange={(e) => setWording(e.target.value)} data-testid="consent-wording" />
          </FieldRow>
          {REGIONS.map((region) => {
            const floor = banner.floor[region];
            return (
              <FieldRow key={region} label={t(`sites.consent.region.${region}` as MessageKey)} htmlFor={`consent-${region}`} error={error?.fieldMessage(`regions.${region}`) ?? null}>
                <div className="flex flex-col gap-1">
                  <Select value={regions[region] ?? 'ask'} disabled={floor === 'ask'} onValueChange={(value) => setRegions({ ...regions, [region]: value as Mode })}>
                    <SelectTrigger id={`consent-${region}`} data-testid={`consent-region-${region}`}>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {MODES.map((mode) => (
                        <SelectItem key={mode} value={mode}>
                          {t(`sites.consent.mode.${mode}` as MessageKey)}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </div>
              </FieldRow>
            );
          })}
          <div className="flex justify-end pt-2">
            <Button type="submit" variant="primary" disabled={!dirty || !wording.trim()} data-testid="consent-save">
              {t('records.save')}
            </Button>
          </div>
        </div>
      </Card>
      <Card title={t('sites.consent.scripts')} actions={onCode ? <Button size="sm" variant="ghost" onClick={onCode}>{t('sites.consent.editScripts')}</Button> : null}>
        <div className="flex flex-col gap-2 p-3">
          {unnamed.length > 0 ? <Notice tone="warning" title={t('sites.consent.unnamed')} description={unnamed.map((s) => s.name).join(', ')} data-testid="consent-unnamed" /> : null}
          {banner.scripts.length > 0 ? (
            <ul className="flex flex-col divide-y divide-border" data-testid="consent-scripts">
              {banner.scripts.map((s, i) => (
                <li key={`${s.name}-${i}`} className="flex flex-wrap items-center gap-2 py-2">
                  <Mono className="min-w-0 flex-1 basis-40 truncate text-mono-meta text-text">{s.name}</Mono>
                  <Badge tone={s.purpose === null ? 'warning' : s.purpose === 'necessary' ? 'success' : 'accent'}>{s.purpose === null ? t('sites.code.purposeUnset') : t(`sites.code.purpose.${s.purpose}` as MessageKey)}</Badge>
                </li>
              ))}
            </ul>
          ) : null}
        </div>
      </Card>
    </form>
  );
}
