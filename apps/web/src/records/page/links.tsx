// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, FieldRow, Icon, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton } from '@mados/ui';
import { Plus, Star, X } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { mayShow, useMay } from '../../shared/may.tsx';
import { RecordPicker } from '../../shared/record-picker.tsx';
import { companyKind, contactKind, customObjectKind, kindWord, opportunityKind, projectKind, taskKind } from '../kinds.ts';
import type { RecordKindConfig } from '../types.ts';
import { RecordLinkText, useChange } from './side-cards.tsx';

export interface LinkLabel {
  id: string;
  name: string;
  otherName: string;
  fromKind: string;
  toKind: string;
  fromMany: boolean;
  toMany: boolean;
  automatic: boolean;
}

export function useKindConfigs(): (kind: string) => RecordKindConfig | null {
  const objects = useToolQuery('custom-objects.list', {});
  return useMemo(() => {
    const custom = new Map((objects.data?.objects ?? []).map((o) => [o.kind, customObjectKind(o)]));
    return (kind: string) => {
      switch (kind) {
        case 'contact':
          return contactKind;
        case 'company':
          return companyKind;
        case 'opportunity':
          return opportunityKind([]);
        case 'task':
          return taskKind([], []);
        case 'project':
          return projectKind;
        default:
          return custom.get(kind) ?? null;
      }
    };
  }, [objects.data]);
}

interface Linkable {
  id: string;
  name: string;
  other: RecordKindConfig;
}

function useAboutKinds(ask: boolean): Linkable[] {
  const { t } = useApp();
  const objects = useToolQuery('custom-objects.list', ask ? {} : null);
  if (!ask) return [];
  return [contactKind, companyKind, opportunityKind([]), ...(objects.data?.objects ?? []).map((o) => customObjectKind(o))].map((other) => ({ id: other.kind, name: kindWord(t, other, 'one'), other }));
}

export function otherSide(label: LinkLabel, kind: string): { kind: string; name: string } | null {
  if (label.fromKind === kind) return { kind: label.toKind, name: label.otherName };
  if (label.toKind === kind) return { kind: label.fromKind, name: label.name };
  return null;
}

const STANDARD_COMPANY = { id: 'standard-contact-company', name: 'employee', otherName: 'company', fromKind: 'contact', toKind: 'company', fromMany: true, toMany: true, automatic: true };

export function AddLinkDialog({ open, recordId, kind, onClose, onAdded, canAdd, canLinkCompany }: { open: boolean; canAdd: boolean; canLinkCompany: boolean; recordId: string; kind: string; onClose: () => void; onAdded: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const kindOf = useKindConfigs();
  const labels = useToolQuery('records.link-labels.list', open ? {} : null);
  const abouts = useAboutKinds(open && kind === 'task' && canAdd);
  const joinsCompany = (l: { fromKind: string; toKind: string }) => [l.fromKind, l.toKind].sort().join() === 'company,contact';
  const joined: LinkLabel[] = canAdd ? [...(labels.data?.labels ?? [])] : [];
  if (canLinkCompany && labels.data && !joined.some(joinsCompany)) joined.push(STANDARD_COMPANY);
  const usable: Linkable[] = [
    ...abouts,
    ...joined.flatMap((l) => {
      const side = otherSide(l, kind);
      const other = side && kindOf(side.kind);
      return side && other ? [{ id: l.id, name: side.name, other }] : [];
    }),
  ];
  const [labelId, setLabelId] = useState<string | null>(null);
  const [otherId, setOtherId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const label = usable.find((l) => l.id === labelId) ?? null;

  const close = () => {
    setLabelId(null);
    setOtherId(null);
    setError(null);
    onClose();
  };
  const add = async () => {
    if (!label || !otherId) return;
    setError(null);
    if (label.id === STANDARD_COMPANY.id) {
      const contactId = kind === 'contact' ? recordId : otherId;
      const companyId = kind === 'contact' ? otherId : recordId;
      const linked = await change({
        tool: 'companies.contacts.link',
        input: { contactIds: [contactId], companyId },
        done: t('records.related.added'),
        after: onAdded,
        onError: (refused) => {
          setError(refused.fieldMessage('companyId') ?? refused.message);
          return true;
        },
      });
      if (linked) close();
      return;
    }
    if (abouts.includes(label)) {
      const task = await api.call('tasks.get', { id: recordId });
      const linked = await change({
        tool: 'tasks.update',
        input: { id: recordId, version: task.version, recordIds: [...(task.recordIds ?? []), otherId] },
        done: t('records.related.added'),
        after: () => api.cache.invalidate('tasks.get', 'tasks.list'),
        onError: (refused) => {
          setError(refused.fieldMessage('recordIds') ?? refused.message);
          return true;
        },
      });
      if (linked) close();
      return;
    }
    const made = await change({
      tool: 'records.links.add',
      input: { fromId: recordId, toId: otherId, labelId: label.id },
      done: t('records.related.added'),
      after: onAdded,
      onError: (refused) => {
        setError(refused.fieldMessage('labelId') ?? refused.fieldMessage('toId') ?? refused.message);
        return true;
      },
    });
    if (made) close();
  };

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : close())}>
      <DialogContent title={t('records.related.add')} closeLabel={t('shell.close')} data-testid="link-dialog">
        <div className="flex flex-col gap-3">
          {error ? <Notice tone="danger" title={error} /> : null}
          {labels.data && usable.length === 0 ? <Notice tone="info" title={t('records.related.noLabels')} description={t('records.related.noLabelsDescription')} /> : null}
          <FieldRow label={t('records.related.label')} htmlFor="link-label">
            <Select
              value={labelId ?? ''}
              onValueChange={(next) => {
                setLabelId(next);
                setOtherId(null);
              }}
            >
              <SelectTrigger id="link-label" data-testid="link-label">
                <SelectValue placeholder={t('records.related.chooseLabel')} />
              </SelectTrigger>
              <SelectContent>
                {usable.map((l) => (
                  <SelectItem key={l.id} value={l.id}>
                    {l.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </FieldRow>
          {label ? (
            <FieldRow label={label.name} htmlFor="link-other">
              <RecordPicker key={label.id} id="link-other" kind={label.other} value={otherId} onChange={(next) => setOtherId(next)} label={label.name} />
            </FieldRow>
          ) : null}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={close}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" disabled={!label || !otherId} onClick={() => void add()} data-testid="link-add">
              {t('records.related.addButton')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function RelatedCard({ recordId, kind, subAccountId, leaveOut = [] }: { recordId: string; kind: string; subAccountId: string; leaveOut?: readonly string[] }) {
  const { t } = useApp();
  const api = useApi();
  const change = useChange();
  const [adding, setAdding] = useState(false);
  const { may, probe } = useMay(['records.links.add', 'records.links.remove', 'records.links.primary.set', 'companies.contacts.link'], { failedIsNone: true });
  const canAdd = mayShow(may, 'records.links.add');
  const canLinkCompany = (kind === 'contact' || kind === 'company') && mayShow(may, 'companies.contacts.link');
  const links = useToolQuery('records.links.list', { recordId });
  const list = (links.data?.links ?? []).filter((link) => !leaveOut.includes(link.other.kind));
  const task = useToolQuery('tasks.get', kind === 'task' ? { id: recordId } : null).data;
  const about = task?.about ?? [];
  const refresh = () => api.cache.invalidate('records.links.list');
  return (
    <Card
      title={t('records.related.title')}
      data-testid="related-card"
      actions={canAdd || canLinkCompany ? (
        <Button variant="ghost" size="icon-sm" aria-label={t('records.related.add')} onClick={() => setAdding(true)} data-testid="link-open">
          <Icon icon={Plus} size="sm" />
        </Button>
      ) : null}
    >
      {probe}
      {links.loading ? (
        <div className="p-3">
          <Skeleton className="w-1/2" />
        </div>
      ) : list.length + about.length === 0 ? null : (
        <ul className="flex flex-col p-1">
          {about.map((record) => (
            <li key={record.id} className="flex h-row items-center gap-2 rounded-sm px-2 hover:bg-hover" data-testid="related-about">
              <span className="flex min-w-0 flex-1">
                <RecordLinkText kind={record.kind} id={record.id} name={record.name || t('records.unnamed')} subAccountId={subAccountId} />
              </span>
              {task && canAdd ? (
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={t('records.related.remove', { name: record.name })}
                  onClick={() =>
                    void change({
                      tool: 'tasks.update',
                      input: { id: task.id, version: task.version, recordIds: (task.recordIds ?? []).filter((id) => id !== record.id) },
                      done: t('records.related.removed', { name: record.name }),
                      after: () => api.cache.invalidate('tasks.get', 'tasks.list'),
                    })
                  }
                  data-testid="about-remove"
                >
                  <Icon icon={X} size="sm" />
                </Button>
              ) : null}
            </li>
          ))}
          {list.map((link) => (
            <li key={link.id} className="flex h-row items-center gap-2 rounded-sm px-2 hover:bg-hover" data-testid="related-link">
              <span className="flex min-w-0 flex-1">
                <RecordLinkText kind={link.other.kind} id={link.other.id} name={link.other.name} subAccountId={subAccountId} />
              </span>
              {link.primary ? (
                <Badge tone="accent" data-testid="related-primary">
                  {t('records.related.primary')}
                </Badge>
              ) : null}
              <span className="shrink-0 text-small text-text-muted">{link.label}</span>
              {!link.primary && link.other.kind === 'company' && kind !== 'company' && mayShow(may, 'records.links.primary.set') ? (
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={t('records.related.makePrimary')}
                  title={t('records.related.makePrimary')}
                  onClick={() =>
                    void change({
                      tool: 'records.links.primary.set',
                      input: { recordId, otherId: link.other.id },
                      done: t('records.related.madePrimary', { name: link.other.name }),
                      after: refresh,
                    })
                  }
                  data-testid="link-make-primary"
                >
                  <Icon icon={Star} size="sm" />
                </Button>
              ) : null}
              {mayShow(may, 'records.links.remove') ? (
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={t('records.related.remove', { name: link.other.name })}
                  onClick={() => void change({ tool: 'records.links.remove', input: { id: link.id }, done: t('records.related.removed', { name: link.other.name }), after: refresh })}
                  data-testid="link-remove"
                >
                  <Icon icon={X} size="sm" />
                </Button>
              ) : null}
            </li>
          ))}
        </ul>
      )}
      <AddLinkDialog canAdd={canAdd} canLinkCompany={canLinkCompany} open={adding && (canAdd || canLinkCompany)} recordId={recordId} kind={kind} onClose={() => setAdding(false)} onAdded={refresh} />
    </Card>
  );
}
