// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Icon, Notice, PageHeader, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { Link, useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { Boxes, Plus } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { customObjectKind } from '../records/kinds.ts';
import { RecordList } from '../records/list/record-list.tsx';
import { RecordPage } from '../records/page/record-page.tsx';
import { ListActions } from './list-actions.tsx';
import { AddObjectDialog } from '../settings/objects.tsx';
import { WorkCards } from './opportunity-page.tsx';

function ObjectsPlaceholder() {
  const { t } = useApp();
  return (
    <div data-testid="module-objects">
      <PageHeader title={t('crm.objects.title')} />
      <EmptyState icon={Boxes} title={t('page.emptyTitle')} />
    </div>
  );
}

function useObjects() {
  return useToolQuery('custom-objects.list', {});
}

export function ObjectsScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/objects' });
  const api = useOptionalApi();
  if (!api) return <ObjectsPlaceholder />;
  return <Objects key={subAccountId} subAccountId={subAccountId} />;
}

function Objects({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const search = useSearch({ from: '/s/$subAccountId/objects' });
  const objects = useObjects();
  const [defining, setDefining] = useState(false);
  const list = objects.data?.objects ?? [];
  const object = list.find((o) => o.key === search.object) ?? list[0];
  const kind = useMemo(() => (object ? customObjectKind(object) : null), [object]);

  if (objects.error && !objects.data) {
    return (
      <div className="p-6">
        <Notice
          tone="danger"
          title={t('crm.objects.error')}
          description={objects.error.message}
          action={
            <Button size="sm" onClick={() => void objects.refresh()}>
              {t('records.retry')}
            </Button>
          }
        />
      </div>
    );
  }
  if (!objects.data) {
    return (
      <div className="flex flex-col gap-3 p-6">
        <Skeleton className="w-48" />
        <Skeleton className="h-40 w-full rounded-md" />
      </div>
    );
  }
  if (!object || !kind) {
    return (
      <div data-testid="module-objects">
        <PageHeader title={t('crm.objects.title')} />
        <EmptyState
          icon={Boxes}
          title={t('crm.objects.none')}
          action={
            <Button onClick={() => setDefining(true)} data-testid="define-object">
              <Icon icon={Plus} size="sm" />
              {t('crm.objects.define')}
            </Button>
          }
        />
        <AddObjectDialog open={defining} onClose={() => setDefining(false)} />
      </div>
    );
  }

  const fieldTargets = object.fields.map((f) => ({ key: f.key, label: f.name }));
  return (
    <RecordList
      key={object.id}
      kind={kind}
      subAccountId={subAccountId}
      title={object.plural}
      toolbar={
        list.length > 1 ? (
          <Select value={object.key} onValueChange={(key) => void navigate({ to: '/s/$subAccountId/objects', params: { subAccountId }, search: { object: key } })}>
            <SelectTrigger className="w-48" aria-label={t('crm.objects.choose')} data-testid="object-select">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {list.map((o) => (
                <SelectItem key={o.id} value={o.key}>
                  {o.plural}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : null
      }
      actions={
        <ListActions
          kind={kind}
          subAccountId={subAccountId}
          allCustom
          object={object.key}
          importConfig={{
            kind: object.kind,
            tools: { start: 'custom-objects.import.start', get: 'custom-objects.import.get' },
            standard: fieldTargets,
            scope: { objectId: object.id },
            options: 'update-existing',
            refresh: ['custom-objects.records.list', 'custom-objects.records.get'],
            title: t('crm.import.title', { records: object.plural }),
          }}
        />
      }
    />
  );
}

export function ObjectRecordScreen() {
  const { subAccountId, recordId } = useParams({ from: '/s/$subAccountId/objects/$recordId' });
  const api = useOptionalApi();
  if (!api) return <ObjectsPlaceholder />;
  return <ObjectRecord key={recordId} subAccountId={subAccountId} recordId={recordId} />;
}

function ObjectRecord({ subAccountId, recordId }: { subAccountId: string; recordId: string }) {
  const { t } = useApp();
  const record = useToolQuery('custom-objects.records.get', { id: recordId });
  const objects = useObjects();
  const object = objects.data?.objects.find((o) => o.id === record.data?.objectId);
  const kind = useMemo(() => (object ? customObjectKind(object) : null), [object]);
  const links = useToolQuery('records.links.list', { recordId });
  if (kind) {
    const contactId = links.data?.links.find((link) => link.other.kind === 'contact')?.other.id ?? null;
    return <RecordPage kind={kind} subAccountId={subAccountId} recordId={recordId} side={() => <WorkCards recordId={recordId} contactId={contactId} subAccountId={subAccountId} />} />;
  }
  if (record.error?.code === 'not_found' || (record.data && objects.data && !object)) {
    return (
      <EmptyState
        data-testid="record-not-found"
        icon={Boxes}
        title={t('records.page.notFound', { record: t('records.object.one') })}
        action={
          <Button asChild>
            <Link to="/s/$subAccountId/objects" params={{ subAccountId }}>
              {t('records.page.backTo', { records: t('crm.objects.title') })}
            </Link>
          </Button>
        }
      />
    );
  }
  if (record.error || objects.error) {
    const error = record.error ?? objects.error;
    return (
      <div className="p-6">
        <Notice tone="danger" title={t('records.page.error', { record: t('records.object.one') })} description={error?.message} />
      </div>
    );
  }
  return (
    <div className="flex flex-col gap-3 p-6">
      <Skeleton className="h-5 w-48" />
      <Skeleton className="h-40 w-full rounded-md" />
    </div>
  );
}
