// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, FieldRow, Icon, Input, Notice, Skeleton, Textarea } from '@mados/ui';
import { ImageIcon } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { MediaPicker } from '../../money/media-picker.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsChange } from '../../settings/access.tsx';

type Platform = 'ios' | 'android';
const PLATFORMS: readonly Platform[] = ['ios', 'android'];

interface BrandedApp {
  name: string | null;
  iconFileId: string | null;
  storeText: string | null;
  developerAccounts: { platform: Platform; owner: string; invited: boolean }[];
  builds: { id: string; platform: Platform; status: 'queued' | 'building' | 'uploaded' | 'failed'; developerAccount: string; reviewNotes: string; createdAt: string }[];
}

const READS = ['memberships.app.branded.get'] as const;

export function MemberAppSection() {
  const { t } = useApp();
  const app = useToolQuery('memberships.app.branded.get', {});
  return (
    <div className="flex flex-col gap-4" data-testid="member-app-settings">
      <SectionHeader title={t('settings.section.member-app')} />
      <ReadOnlyNotice />
      {app.error ? <ReadError error={app.error} onRetry={() => void app.refresh()} /> : null}
      {app.data ? <AppForms key={JSON.stringify(app.data)} app={app.data} /> : app.error ? null : <Skeleton className="h-40 w-full" />}
    </div>
  );
}

function AppForms({ app }: { app: BrandedApp }) {
  const { t, format } = useApp();
  const { change } = useSettingsChange();
  const [name, setName] = useState(app.name ?? '');
  const [storeText, setStoreText] = useState(app.storeText ?? '');
  const [iconFileId, setIconFileId] = useState(app.iconFileId);
  const [picking, setPicking] = useState(false);
  const [owners, setOwners] = useState<Record<Platform, string>>({ ios: app.developerAccounts.find((a) => a.platform === 'ios')?.owner ?? '', android: app.developerAccounts.find((a) => a.platform === 'android')?.owner ?? '' });
  const [error, setError] = useState<ToolCallError | null>(null);
  const icon = useToolQuery('media.files.get', iconFileId ? { id: iconFileId } : null);
  const onError = (e: ToolCallError) => {
    setError(e);
    return true;
  };
  const input = {
    ...(name.trim() && name.trim() !== app.name ? { name: name.trim() } : {}),
    ...(storeText.trim() !== (app.storeText ?? '') ? { storeText: storeText.trim() } : {}),
    ...(iconFileId && iconFileId !== app.iconFileId ? { iconFileId } : {}),
  };
  const save = () => void change({ tool: 'memberships.app.branded.configure', input, done: () => t('portal.app.saved'), refresh: READS, onError });
  const addAccount = (platform: Platform) =>
    void change({ tool: 'memberships.app.branded.configure', input: { developerAccount: { platform, owner: owners[platform].trim() } }, done: () => t('portal.app.accountSaved'), refresh: READS, onError });
  const build = (platform: Platform) => void change({ tool: 'memberships.app.branded.build', input: { platform }, done: () => t('portal.app.buildQueued'), refresh: READS, onError });
  return (
    <>
      {error?.beyond('name', 'iconFileId') ? <Notice tone="danger" title={t('portal.refused')} description={error.beyond('name', 'iconFileId')} /> : null}
      <Card title={t('portal.app.listing')} data-testid="member-app-listing">
        <div className="flex flex-col gap-3 p-3">
          <FieldRow label={t('portal.app.name')} htmlFor="app-name" error={error?.fieldMessage('name') ?? null}>
            <Input id="app-name" maxLength={30} value={name} onChange={(e) => setName(e.target.value)} data-testid="app-name" />
          </FieldRow>
          <FieldRow label={t('portal.app.icon')} error={error?.fieldMessage('iconFileId') ?? null}>
            <div className="flex items-center gap-2">
              {icon.data ? <img src={icon.data.link.url} alt="" className="size-10 rounded-md border border-border object-cover" /> : <Icon icon={ImageIcon} className="text-text-muted" />}
              <Button size="sm" onClick={() => setPicking(true)} data-testid="app-icon">
                {t('portal.app.pickIcon')}
              </Button>
            </div>
          </FieldRow>
          <FieldRow label={t('portal.app.storeText')} htmlFor="app-store-text">
            <Textarea id="app-store-text" value={storeText} onChange={(e) => setStoreText(e.target.value)} data-testid="app-store-text" />
          </FieldRow>
          <Button variant="primary" className="self-end" disabled={Object.keys(input).length === 0} onClick={save} data-testid="app-save">
            {t('portal.save')}
          </Button>
        </div>
        <MediaPicker open={picking} onOpenChange={setPicking} accept="image/*" onPick={(files) => setIconFileId(files[0]?.id ?? iconFileId)} />
      </Card>
      <Card title={t('portal.app.stores')} data-testid="member-app-stores">
        <p className="px-3 pt-3 text-body text-text-muted">{t('portal.app.storesHint')}</p>
        <ul className="flex flex-col">
          {PLATFORMS.map((platform) => {
            const account = app.developerAccounts.find((a) => a.platform === platform);
            return (
              <li key={platform} className="flex flex-col gap-2 border-b border-border p-3 last:border-b-0" data-testid={`member-app-${platform}`}>
                <span className="text-body-medium text-text">{t(`portal.app.store.${platform}` as MessageKey)}</span>
                <div className="flex flex-wrap items-center gap-2">
                  <Input
                    className="min-w-0 flex-1"
                    aria-label={t('portal.app.owner', { store: t(`portal.app.store.${platform}` as MessageKey) })}
                    placeholder={t('portal.app.ownerPlaceholder')}
                    value={owners[platform]}
                    onChange={(e) => setOwners({ ...owners, [platform]: e.target.value })}
                    data-testid={`app-owner-${platform}`}
                  />
                  <Button size="sm" disabled={!owners[platform].trim() || owners[platform].trim() === account?.owner} onClick={() => addAccount(platform)} data-testid={`app-account-${platform}`}>
                    {t('portal.app.saveAccount')}
                  </Button>
                  <Button size="sm" variant="primary" disabled={!account} onClick={() => build(platform)} data-testid={`app-build-${platform}`}>
                    {t('portal.app.build')}
                  </Button>
                </div>
              </li>
            );
          })}
        </ul>
      </Card>
      {app.builds.length === 0 ? null : (
      <Card title={t('portal.app.builds')} data-testid="member-app-builds">
        <ul className="flex flex-col">
          {app.builds.map((b) => (
            <li key={b.id} className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2 last:border-b-0">
              <span className="text-body text-text">{t(`portal.app.store.${b.platform}` as MessageKey)}</span>
              <span className="min-w-0 flex-1 truncate text-small text-text-muted">{b.developerAccount}</span>
              <span className="text-small text-text-muted">{format.dateTime(new Date(b.createdAt))}</span>
              <Badge tone={b.status === 'uploaded' ? 'success' : b.status === 'failed' ? 'danger' : 'warning'}>{t(`portal.app.buildStatus.${b.status}` as MessageKey)}</Badge>
            </li>
          ))}
        </ul>
      </Card>
      )}
    </>
  );
}
