// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Badge,
  Button,
  Checkbox,
  cn,
  Dialog,
  DialogContent,
  EmptyState,
  FieldRow,
  Icon,
  Input,
  Menu,
  MenuContent,
  MenuItem,
  MenuTrigger,
  Mono,
  Notice,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
  Tag,
  tagColours,
} from '@mados/ui';
import { useParams, useSearch } from '@tanstack/react-router';
import { ArrowDown, ArrowUp, ChevronRight, GripVertical, MoreHorizontal, Plus, Target, Trash2, X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useApi, useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { AddPanelDialog } from '../opportunities/add-panel.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { DealOwners } from './deal-owners.tsx';
import { SmartTagsSettings } from '../opportunities/smart-tags.tsx';
import { DealRisk } from './deal-risk.tsx';
import { usePeople } from '../shared/people.tsx';
import { useToast } from '../shell/toasts.tsx';
import { ReadError, ReadOnlyNotice, SectionHeader, useSettingsAccess, useSettingsChange } from './access.tsx';
import { SettingsCard, SettingsList, SettingsSearch, SettingsSection, SettingsToggle } from './section.tsx';
import { CreateFooter } from '../shared/create-dialog.tsx';

interface Stage {
  id: string;
  name: string;
  color: string | null;
  probability: number | null;
  inReports: boolean;
  position: number;
}

interface Pipeline {
  id: string;
  version: number;
  name: string;
  position: number;
  stages: Stage[];
  visibleTo: string[] | null;
  ownProbability?: boolean | undefined;
}

interface DraftStage {
  key: string;
  id?: string;
  name: string;
  color: string | null;
  probability: string;
  inReports: boolean;
}

const NO_COLOUR = 'none';

const REFRESH = ['pipelines.list', 'pipelines.get', 'opportunities.list', 'opportunities.lost-reasons.list', 'opportunities.forecast'] as const;

let drafts = 0;
const draftKey = () => `new-${++drafts}`;

export function PipelinesScreen() {
  const api = useOptionalApi();
  if (!api) return <ModulePage module="opportunities" />;
  return (
    <div className="px-4 pt-3 pb-8 md:px-6" data-testid="opportunities-pipelines-tab">
      <PipelinesSection />
    </div>
  );
}

export function PipelinesSection() {
  const { t, format } = useApp();
  const toast = useToast();
  const { subAccountId } = useParams({ strict: false });
  const query = useToolQuery('pipelines.list', {});
  const { refused } = useSettingsAccess();
  const [editing, setEditing] = useState<Pipeline | 'new' | null>(null);
  const [deleting, setDeleting] = useState<Pipeline | null>(null);
  const [visibility, setVisibility] = useState<Pipeline | null>(null);
  const [panel, setPanel] = useState<Pipeline | null>(null);
  const [search, setSearch] = useState('');
  const [tab, setTab] = useState<'pipelines' | 'smart-tags'>('pipelines');
  const readOnly = refused !== null;
  const { change } = useSettingsChange();
  const pipelines = query.data?.pipelines ?? [];
  const { edit } = useSearch({ strict: false });
  const opened = useRef(false);
  useEffect(() => {
    if (opened.current || !edit || readOnly) return;
    const named = query.data?.pipelines.find((p) => p.id === edit);
    if (!named) return;
    opened.current = true;
    setEditing(named);
  }, [edit, query.data, readOnly]);
  const duplicate = (pipeline: Pipeline) =>
    void change({
      tool: 'pipelines.create',
      input: { name: t('settings.pipelines.copyName', { name: pipeline.name }).slice(0, 200), stages: pipeline.stages.map((s) => ({ name: s.name, ...(s.color ? { color: s.color } : {}), probability: s.probability, inReports: s.inReports })) },
      manage: true,
      done: (saved) => t('settings.pipelines.added', { name: saved.name }),
      refresh: REFRESH,
    });
  const move = (pipeline: Pipeline, to: number) =>
    void change({
      tool: 'pipelines.update',
      input: { id: pipeline.id, position: to },
      manage: true,
      done: (saved) => t('settings.pipelines.moved', { name: saved.name, position: format.number(saved.position + 1) }),
      refresh: REFRESH,
    });
  const copyLink = (pipeline: Pipeline) => {
    if (!subAccountId) return;
    const link = `${window.location.origin}/s/${encodeURIComponent(subAccountId)}/opportunities?pipeline=${encodeURIComponent(pipeline.id)}`;
    void navigator.clipboard
      .writeText(link)
      .then(() => toast({ message: t('settings.pipelines.linkCopied', { name: pipeline.name }) }))
      .catch(() => toast({ message: link }));
  };
  const words = search.trim().toLowerCase();
  const shown = pipelines.filter((p) => !words || p.name.toLowerCase().includes(words) || p.stages.some((stage) => stage.name.toLowerCase().includes(words)));

  return (
    <SettingsSection data-testid="settings-pipelines">
      <Tabs value={tab} onValueChange={(next) => setTab(next === 'smart-tags' ? 'smart-tags' : 'pipelines')}>
        <TabsList aria-label={t('settings.pipelines.tabs')}>
          <TabsTrigger value="pipelines" data-testid="pipelines-tab-pipelines">
            {t('settings.section.pipelines')}
          </TabsTrigger>
          <TabsTrigger value="smart-tags" data-testid="pipelines-tab-smart-tags">
            {t('opportunities.smartTags.title')}
          </TabsTrigger>
        </TabsList>
        <TabsContent value="smart-tags" className="flex min-w-0 flex-col gap-6 pt-6">
          <ReadOnlyNotice />
          <SmartTagsSettings readOnly={readOnly} />
        </TabsContent>
        <TabsContent value="pipelines" className="flex min-w-0 flex-col gap-6 pt-6">
      <SectionHeader
        title={t('settings.section.pipelines')}
        actions={
          <Button variant="primary" disabled={readOnly} onClick={() => setEditing('new')} data-testid="new-pipeline">
            <Icon icon={Plus} size="sm" />
            {t('settings.pipelines.add')}
          </Button>
        }
      />
      <ReadOnlyNotice />
      {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
      <SettingsList toolbar={<SettingsSearch label={t('settings.pipelines.search')} value={search} onChange={setSearch} />}>
        {query.loading ? (
          <div className="p-4">
            <Skeleton className="h-24 w-full rounded-md" />
          </div>
        ) : shown.length > 0 ? (
          <Table aria-label={t('settings.section.pipelines')} className="table-fixed">
            <TableHeader>
              <tr>
                <TableHead className="w-12 text-end">{t('settings.pipelines.number')}</TableHead>
                <TableHead className="w-64">{t('settings.pipelines.name')}</TableHead>
                <TableHead className="w-32">{t('settings.pipelines.stageCount')}</TableHead>
                <TableHead>{t('settings.pipelines.stages')}</TableHead>
                <TableHead className="w-36">
                  <span className="sr-only">{t('settings.actions')}</span>
                </TableHead>
              </tr>
            </TableHeader>
            <TableBody>
              {shown.map((pipeline) => (
                <TableRow key={pipeline.id} data-testid="pipeline-card" data-name={pipeline.name}>
                  <TableCell className="w-12 text-end">
                    <Mono className="text-text-muted">{format.number(pipelines.indexOf(pipeline) + 1)}</Mono>
                  </TableCell>
                  <TableCell>
                    <span className="flex min-w-0 items-center gap-2">
                      <span className="truncate text-body-medium text-text">{pipeline.name}</span>
                      {pipeline.visibleTo ? <Badge>{t('settings.pipelines.limited', { count: format.number(pipeline.visibleTo.length) })}</Badge> : null}
                    </span>
                  </TableCell>
                  <TableCell>
                    <Mono className="text-text-secondary">{format.number(pipeline.stages.length)}</Mono>
                  </TableCell>
                  <TableCell>
                    <ol className="flex min-w-0 items-center gap-1 overflow-hidden text-text-secondary" aria-label={t('settings.pipelines.stages')} title={pipeline.stages.map((stage) => stage.name).join(' › ')}>
                      {pipeline.stages.map((stage, index) => (
                        <li key={stage.id} className="flex shrink-0 items-center gap-1" data-testid="pipeline-stage" data-in-reports={stage.inReports ? undefined : 'false'}>
                          {index > 0 ? <Icon icon={ChevronRight} size="xs" className="text-text-muted rtl:-scale-x-100" /> : null}
                          {stage.color ? <Tag colour={stage.color}>{stage.name}</Tag> : <span>{stage.name}</span>}
                          {stage.probability === null ? null : <Mono className="text-text-muted">{`${format.number(stage.probability)}%`}</Mono>}
                        </li>
                      ))}
                    </ol>
                  </TableCell>
                  <TableCell className="w-36">
                    <div className="flex items-center justify-end gap-1">
                      <Button size="sm" variant="ghost" disabled={readOnly} onClick={() => setEditing(pipeline)} data-testid="edit-pipeline">
                        {t('settings.pipelines.edit')}
                      </Button>
                      <Menu>
                        <MenuTrigger asChild>
                          <Button variant="ghost" size="icon-sm" aria-label={t('settings.pipelines.more', { pipeline: pipeline.name })} disabled={readOnly} data-testid="pipeline-menu">
                            <Icon icon={MoreHorizontal} size="sm" />
                          </Button>
                        </MenuTrigger>
                        <MenuContent>
                          <MenuItem disabled={pipelines.indexOf(pipeline) === 0} onSelect={() => move(pipeline, pipelines.indexOf(pipeline) - 1)} data-testid="pipeline-move-up">
                            <Icon icon={ArrowUp} size="sm" />
                            {t('settings.pipelines.moveUp')}
                          </MenuItem>
                          <MenuItem disabled={pipelines.indexOf(pipeline) === pipelines.length - 1} onSelect={() => move(pipeline, pipelines.indexOf(pipeline) + 1)} data-testid="pipeline-move-down">
                            <Icon icon={ArrowDown} size="sm" />
                            {t('settings.pipelines.moveDown')}
                          </MenuItem>
                          <MenuItem disabled={!subAccountId} onSelect={() => copyLink(pipeline)} data-testid="pipeline-copy-link">
                            {t('settings.pipelines.copyLink')}
                          </MenuItem>
                          <MenuItem onSelect={() => duplicate(pipeline)} data-testid="pipeline-duplicate">
                            {t('settings.pipelines.duplicate')}
                          </MenuItem>
                          <MenuItem onSelect={() => setVisibility(pipeline)}>{t('settings.pipelines.visibility')}</MenuItem>
                          <MenuItem onSelect={() => setPanel(pipeline)} data-testid="pipeline-add-panel">
                            {t('settings.pipelines.addPanel')}
                          </MenuItem>
                          <MenuItem className="text-danger" onSelect={() => setDeleting(pipeline)}>
                            <Icon icon={Trash2} size="sm" />
                            {t('settings.pipelines.delete')}
                          </MenuItem>
                        </MenuContent>
                      </Menu>
                    </div>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        ) : !query.error ? (
          <EmptyState icon={Target} title={words ? t('settings.pipelines.noMatches') : t('settings.pipelines.none')} />
        ) : null}
      </SettingsList>
      <LostReasons readOnly={readOnly} />
      <DealRisk readOnly={readOnly} />
      <DealOwners readOnly={readOnly} />
      <PipelineDialog pipeline={editing} onClose={() => setEditing(null)} />
      <DeletePipelineDialog pipeline={deleting} onClose={() => setDeleting(null)} />
      <VisibilityDialog pipeline={visibility} onClose={() => setVisibility(null)} />
      {panel ? <AddPanelDialog pipeline={panel} onClose={() => setPanel(null)} /> : null}
        </TabsContent>
      </Tabs>
    </SettingsSection>
  );
}

export function PipelineDialog({ pipeline, onClose }: { pipeline: Pipeline | 'new' | null; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const current = pipeline === 'new' ? null : pipeline;
  const [name, setName] = useState('');
  const [stages, setStages] = useState<DraftStage[]>([]);
  const [moveTo, setMoveTo] = useState<Record<string, string>>({});
  const [ownProbability, setOwnProbability] = useState(false);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [grabbed, setGrabbed] = useState<string | null>(null);
  const [dragging, setDragging] = useState<number | null>(null);

  useEffect(() => {
    if (pipeline === null) return;
    setName(current?.name ?? '');
    setOwnProbability(current?.ownProbability === true);
    setStages(
      current
        ? current.stages.map((s) => ({ key: s.id, id: s.id, name: s.name, color: s.color, probability: s.probability === null ? '' : String(s.probability), inReports: s.inReports }))
        : [t('settings.pipelines.defaultStage.new'), t('settings.pipelines.defaultStage.won')].map((stageName) => ({ key: draftKey(), name: stageName, color: null, probability: '', inReports: true })),
    );
    setMoveTo({});
    setError(null);
  }, [pipeline === null || pipeline === 'new' ? pipeline : pipeline.id]);

  const removed = current ? current.stages.filter((s) => !stages.some((d) => d.id === s.id)) : [];
  const kept = stages.filter((d) => d.id !== undefined);
  const set = (key: string, patch: Partial<DraftStage>) => setStages((list) => list.map((d) => (d.key === key ? { ...d, ...patch } : d)));
  const shift = (index: number, by: number) =>
    setStages((list) => {
      const next = [...list];
      const [item] = next.splice(index, 1);
      if (item) next.splice(index + by, 0, item);
      return next;
    });
  const endDrag = () => {
    setGrabbed(null);
    setDragging(null);
  };

  const save = async () => {
    setBusy(true);
    setError(null);
    const input = {
      ...(current ? { id: current.id, version: current.version } : {}),
      name: name.trim(),
      stages: stages.map((d) => ({ ...(d.id ? { id: d.id } : {}), name: d.name.trim(), color: d.color, probability: d.probability.trim() === '' ? null : Number(d.probability), inReports: d.inReports })),
      ...(current && Object.keys(moveTo).length ? { moveTo } : {}),
      ...(current ? { ownProbability } : {}),
    };
    const result = await change({
      tool: current ? 'pipelines.update' : 'pipelines.create',
      input,
      manage: true,
      done: (saved) => (current ? t('settings.pipelines.saved', { name: saved.name }) : t('settings.pipelines.added', { name: saved.name })),
      refresh: REFRESH,
      onError: (caught) => {
        setError(caught);
        return true;
      },
    });
    setBusy(false);
    if (result.ok) onClose();
  };

  const valid = name.trim() !== '' && stages.length > 0 && stages.every((d) => d.name.trim() !== '');
  return (
    <Dialog open={pipeline !== null} onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={current ? t('settings.pipelines.editTitle', { name: current.name }) : t('settings.pipelines.addTitle')} closeLabel={t('shell.close')} className="max-w-2xl" data-testid="pipeline-dialog">
        <form
          className="flex flex-col gap-2"
          onSubmit={(e) => {
            e.preventDefault();
            if (valid) void save();
          }}
        >
          {error?.beyond('name') ? <Notice tone="danger" title={t('settings.refusedTitle')} description={error.beyond('name')} /> : null}
          <FieldRow label={t('settings.pipelines.name')} htmlFor="pipeline-name" error={error?.fieldMessage('name') ?? null}>
            <Input id="pipeline-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
          {current ? (
            <SettingsToggle
              htmlFor="pipeline-own-probability"
              control={<Checkbox id="pipeline-own-probability" checked={ownProbability} onCheckedChange={(v) => setOwnProbability(v === true)} data-testid="pipeline-own-probability" />}
              label={t('settings.pipelines.ownProbability')}
            />
          ) : null}
          <div className="flex flex-col gap-1">
            <div className="grid grid-cols-12 gap-2 px-1 text-small text-text-muted">
              <span className="col-span-4">{t('settings.pipelines.stage')}</span>
              <span className="col-span-2">{t('settings.pipelines.colour')}</span>
              <span className="col-span-2">{t('settings.pipelines.probability')}</span>
              <span className="col-span-1">{t('settings.pipelines.inReports')}</span>
            </div>
            <ol className="flex flex-col gap-1" aria-label={t('settings.pipelines.stages')}>
              {stages.map((stage, index) => (
                <li
                  key={stage.key}
                  className={cn('grid grid-cols-12 items-center gap-2 rounded-sm', dragging === index && 'bg-hover')}
                  data-testid="stage-row"
                  draggable={grabbed === stage.key}
                  onDragStart={() => setDragging(index)}
                  onDragEnd={endDrag}
                  onDragOver={(e) => {
                    e.preventDefault();
                    if (dragging !== null && dragging !== index) {
                      shift(dragging, index - dragging);
                      setDragging(index);
                    }
                  }}
                  onDrop={(e) => {
                    e.preventDefault();
                    endDrag();
                  }}
                >
                  <span className="col-span-4 flex min-w-0 items-center gap-1">
                    <span
                      className="flex shrink-0 cursor-grab text-text-muted"
                      title={t('settings.pipelines.drag', { stage: stage.name })}
                      onPointerDown={() => setGrabbed(stage.key)}
                      onPointerUp={() => setGrabbed(null)}
                      data-testid="stage-drag"
                    >
                      <Icon icon={GripVertical} size="sm" />
                    </span>
                    <Input className="min-w-0 flex-1" aria-label={t('settings.pipelines.stageName', { position: String(index + 1) })} value={stage.name} onChange={(e) => set(stage.key, { name: e.target.value })} />
                  </span>
                  <span className="col-span-2 min-w-0">
                    <Select value={stage.color ?? NO_COLOUR} onValueChange={(c) => set(stage.key, { color: c === NO_COLOUR ? null : c })}>
                      <SelectTrigger aria-label={t('settings.pipelines.colourOf', { stage: stage.name })} data-testid="stage-colour">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value={NO_COLOUR}>
                          <Tag>{t('settings.tags.noColour')}</Tag>
                        </SelectItem>
                        {tagColours.map((c) => (
                          <SelectItem key={c} value={c} data-testid={`stage-colour-${c}`}>
                            <Tag colour={c}>{t(`settings.colour.${c}` as MessageKey)}</Tag>
                          </SelectItem>
                        ))}
                        {stage.color && !(tagColours as readonly string[]).includes(stage.color) ? (
                          <SelectItem value={stage.color}>
                            <Tag>{stage.color}</Tag>
                          </SelectItem>
                        ) : null}
                      </SelectContent>
                    </Select>
                  </span>
                  <Input
                    className="col-span-2"
                    inputMode="decimal"
                    aria-label={t('settings.pipelines.probabilityOf', { stage: stage.name })}
                    value={stage.probability}
                    onChange={(e) => set(stage.key, { probability: e.target.value.replace(/[^0-9.]/g, '').replace(/(\..*)\./g, '$1') })}
                  />
                  <span className="col-span-1 flex justify-center">
                    <Checkbox checked={stage.inReports} onCheckedChange={(v) => set(stage.key, { inReports: v === true })} aria-label={t('settings.pipelines.inReportsOf', { stage: stage.name })} data-testid="stage-in-reports" />
                  </span>
                  <span className="col-span-3 flex items-center justify-end gap-0.5">
                    <Button type="button" variant="ghost" size="icon-sm" aria-label={t('settings.pipelines.up', { stage: stage.name })} disabled={index === 0} onClick={() => shift(index, -1)}>
                      <Icon icon={ArrowUp} size="sm" />
                    </Button>
                    <Button type="button" variant="ghost" size="icon-sm" aria-label={t('settings.pipelines.down', { stage: stage.name })} disabled={index === stages.length - 1} onClick={() => shift(index, 1)}>
                      <Icon icon={ArrowDown} size="sm" />
                    </Button>
                    <Button type="button" variant="ghost" size="icon-sm" aria-label={t('settings.pipelines.removeStage', { stage: stage.name })} disabled={stages.length === 1} onClick={() => setStages((list) => list.filter((d) => d.key !== stage.key))}>
                      <Icon icon={X} size="sm" />
                    </Button>
                  </span>
                </li>
              ))}
            </ol>
            <Button type="button" variant="ghost" size="sm" className="w-fit" onClick={() => setStages((list) => [...list, { key: draftKey(), name: '', color: null, probability: '', inReports: true }])} data-testid="add-stage">
              <Icon icon={Plus} size="sm" />
              {t('settings.pipelines.addStage')}
            </Button>
          </div>
          {removed.length && kept.length ? (
            <div className="flex flex-col gap-1 rounded-md border border-border p-2">
              {removed.map((stage) => (
                <FieldRow key={stage.id} label={t('settings.pipelines.moveFrom', { stage: stage.name })}>
                  <Select value={moveTo[stage.id] ?? ''} onValueChange={(to) => setMoveTo((m) => ({ ...m, [stage.id]: to }))}>
                    <SelectTrigger aria-label={t('settings.pipelines.moveFrom', { stage: stage.name })}>
                      <SelectValue placeholder={t('settings.pipelines.moveNone')} />
                    </SelectTrigger>
                    <SelectContent>
                      {kept.map((d) => (
                        <SelectItem key={d.key} value={d.id ?? ''}>
                          {d.name}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </FieldRow>
              ))}
            </div>
          ) : null}
          <CreateFooter onCancel={onClose} action={current ? t('crm.save') : t('settings.pipelines.addSubmit')} disabled={!valid || busy} testId="dialog-submit" />
        </form>
      </DialogContent>
    </Dialog>
  );
}

interface DeletePreview {
  opportunities: number;
  usedBy: { kind: string; id: string; name: string }[];
}

function DeletePipelineDialog({ pipeline, onClose }: { pipeline: Pipeline | null; onClose: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const [preview, setPreview] = useState<DeletePreview | null>(null);
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    setPreview(null);
    setProblem(null);
    if (!pipeline) return;
    api
      .call('pipelines.delete', { id: pipeline.id, preview: true })
      .then(setPreview)
      .catch((error: Error) => setProblem(error.message));
  }, [pipeline?.id]);

  const remove = async () => {
    if (!pipeline) return;
    const result = await change({ tool: 'pipelines.delete', input: { id: pipeline.id, preview: false }, manage: true, done: () => t('settings.pipelines.deleted', { name: pipeline.name }), refresh: REFRESH });
    if (result.ok) onClose();
  };

  return (
    <Dialog open={pipeline !== null} onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t('settings.pipelines.deleteTitle', { name: pipeline?.name ?? '' })} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-3">
          {problem ? <Notice tone="danger" title={t('settings.refusedTitle')} description={problem} /> : null}
          {preview ? (
            <p className="text-body text-text" data-testid="pipeline-delete-preview">
              {t('settings.pipelines.deletePreview', { count: format.number(preview.opportunities) })}
              {preview.usedBy.length ? ` ${t('settings.pipelines.usedBy', { names: preview.usedBy.map((u) => u.name).join(', ') })}` : ''}
            </p>
          ) : (
            <Skeleton className="w-3/4" />
          )}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="danger" disabled={!preview} onClick={() => void remove()} data-testid="pipeline-delete">
              {t('settings.pipelines.delete')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function VisibilityDialog({ pipeline, onClose }: { pipeline: Pipeline | null; onClose: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const { people } = usePeople();
  const [everyone, setEveryone] = useState(true);
  const [chosen, setChosen] = useState<Set<string>>(new Set());

  useEffect(() => {
    if (!pipeline) return;
    setEveryone(pipeline.visibleTo === null);
    setChosen(new Set(pipeline.visibleTo ?? []));
  }, [pipeline?.id]);

  const save = async () => {
    if (!pipeline) return;
    const result = await change({
      tool: 'pipelines.visibility.set',
      input: { id: pipeline.id, userIds: everyone ? null : [...chosen] },
      manage: true,
      done: () => t('settings.pipelines.visibilitySaved', { name: pipeline.name }),
      refresh: REFRESH,
    });
    if (result.ok) onClose();
  };

  return (
    <Dialog open={pipeline !== null} onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent title={t('settings.pipelines.visibilityTitle', { name: pipeline?.name ?? '' })} description={t('settings.pipelines.visibilityDescription')} closeLabel={t('shell.close')}>
        <div className="flex flex-col gap-2">
          <label htmlFor="pipeline-everyone" className="flex items-center gap-2 text-body text-text">
            <Checkbox id="pipeline-everyone" checked={everyone} onCheckedChange={(v) => setEveryone(v === true)} />
            {t('settings.pipelines.everyone')}
          </label>
          {everyone ? null : (
            <ul className="flex max-h-64 flex-col overflow-y-auto rounded-md border border-border p-1">
              {people
                .filter((p) => p.status === 'active')
                .map((person) => (
                  <li key={person.id}>
                    <label htmlFor={`see-${person.id}`} className="flex h-row items-center gap-2 rounded-sm px-2 text-body text-text hover:bg-hover">
                      <Checkbox
                        id={`see-${person.id}`}
                        checked={chosen.has(person.id)}
                        onCheckedChange={(v) =>
                          setChosen((set) => {
                            const next = new Set(set);
                            if (v === true) next.add(person.id);
                            else next.delete(person.id);
                            return next;
                          })
                        }
                      />
                      {person.name}
                    </label>
                  </li>
                ))}
            </ul>
          )}
          <div className="flex justify-end gap-2 pt-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" onClick={() => void save()}>
              {t('crm.save')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

function LostReasons({ readOnly }: { readOnly: boolean }) {
  const { t } = useApp();
  const api = useApi();
  const { change } = useSettingsChange();
  const query = useToolQuery('opportunities.lost-reasons.list', {});
  const [text, setText] = useState('');
  const reasons = query.data?.reasons ?? [];

  const save = (next: string[], done: string) =>
    void change({
      tool: 'opportunities.lost-reasons.update',
      input: { reasons: next },
      manage: true,
      done: () => done,
      refresh: ['opportunities.lost-reasons.list'],
      apply: (saved) => api.cache.set('opportunities.lost-reasons.list {}', saved),
    });

  return (
    <SettingsCard title={t('settings.lostReasons.title')} className="max-w-200" data-testid="lost-reasons">
      <div className="flex flex-col gap-3 p-6">
        {query.error ? <ReadError error={query.error} onRetry={() => void query.refresh()} /> : null}
        <ol className="flex flex-col">
          {reasons.map((reason, index) => (
            <li key={`${reason}-${index}`} className="-mx-2 flex h-row items-center justify-between gap-2 rounded-sm px-2 hover:bg-hover" data-testid="lost-reason">
              <span className="truncate text-body text-text">{reason}</span>
              <span className="flex items-center gap-0.5">
                <Button variant="ghost" size="icon-sm" aria-label={t('settings.pipelines.up', { stage: reason })} disabled={readOnly || index === 0} onClick={() => save(swap(reasons, index, index - 1), t('settings.lostReasons.moved'))}>
                  <Icon icon={ArrowUp} size="sm" />
                </Button>
                <Button variant="ghost" size="icon-sm" aria-label={t('settings.lostReasons.remove', { reason })} disabled={readOnly} onClick={() => save(reasons.filter((_, i) => i !== index), t('settings.lostReasons.removed', { reason }))}>
                  <Icon icon={X} size="sm" />
                </Button>
              </span>
            </li>
          ))}
        </ol>
        <form
          onSubmit={(e) => {
            e.preventDefault();
            const value = text.trim();
            if (!value) return;
            setText('');
            save([...reasons, value], t('settings.lostReasons.added', { reason: value }));
          }}
        >
          <Input aria-label={t('settings.lostReasons.add')} placeholder={t('settings.lostReasons.add')} value={text} disabled={readOnly} onChange={(e) => setText(e.target.value)} data-testid="lost-reason-add" />
        </form>
      </div>
    </SettingsCard>
  );
}

function swap<T>(list: readonly T[], a: number, b: number): T[] {
  const next = [...list];
  const x = next[a];
  const y = next[b];
  if (x === undefined || y === undefined) return next;
  next[a] = y;
  next[b] = x;
  return next;
}
