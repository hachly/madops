// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, Card, Dialog, DialogContent, FieldRow, FileDrop, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Notice, Stat, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Film, MoreHorizontal } from 'lucide-react';
import { useState } from 'react';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { errorOf, fileToBase64, ReadState, useAct } from '../../money/common.tsx';
import type { Video } from '../types.ts';
import { VideoPreview } from '../video-player.tsx';

const READS = ['memberships.videos.list', 'memberships.videos.get'] as const;
const TONE: Record<Video['status'], 'neutral' | 'warning' | 'success' | 'danger'> = { uploading: 'warning', processing: 'warning', ready: 'success', failed: 'danger' };

export function VideosPart() {
  const { t } = useApp();
  const api = useApi();
  const act = useAct();
  const list = useToolQuery('memberships.videos.list', {});
  const [uploading, setUploading] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [captioning, setCaptioning] = useState<Video | null>(null);
  const [watching, setWatching] = useState<Video | null>(null);
  const [figures, setFigures] = useState<Video | null>(null);
  const upload = async (files: File[]) => {
    setUploading(true);
    setProblem(null);
    for (const file of files) {
      try {
        await api.change('memberships.videos.upload', { name: file.name, contentType: file.type || 'video/mp4', contentBase64: await fileToBase64(file) });
      } catch (caught) {
        setProblem(errorOf(caught).message);
      }
    }
    api.cache.invalidate(...READS);
    setUploading(false);
  };
  return (
    <div className="flex flex-col gap-3" data-testid="videos-part">
      <div className="flex min-w-0 flex-col">
        <h2 className="sr-only">{t('portal.part.videos')}</h2>
      </div>
      <FileDrop accept="video/mp4,video/quicktime,video/webm" multiple disabled={uploading} onFiles={(files) => void upload(files)} text={{ choose: uploading ? t('portal.video.uploading') : t('portal.video.upload'), hint: t('portal.video.uploadHint') }} />
      {problem ? <Notice tone="danger" title={t('portal.refused')} description={problem} /> : null}
      <ReadState query={list} empty={() => false} icon={Film} emptyTitle="" testId="videos">
        {(d) => d.videos.length === 0 ? null : (
          <Table data-testid="videos-table">
            <TableHeader>
              <TableRow>
                <TableHead>{t('portal.video.name')}</TableHead>
                <TableHead>{t('portal.status')}</TableHead>
                <TableHead className="text-end">{t('portal.video.length')}</TableHead>
                <TableHead>{t('portal.video.captions')}</TableHead>
                <TableHead className="w-12">
                  <span className="sr-only">{t('portal.actions')}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {d.videos.map((v) => (
                <TableRow key={v.id} data-testid="video-row">
                  <TableCell>
                    <span className="text-body-medium text-text">{v.name}</span>
                    {v.failure ? <p className="text-small text-danger">{v.failure}</p> : null}
                  </TableCell>
                  <TableCell>
                    <Badge tone={TONE[v.status]}>{t(`portal.video.status.${v.status}` as MessageKey)}</Badge>
                  </TableCell>
                  <TableCell className="text-end">
                    <Mono>{v.durationSeconds === null ? '—' : `${Math.floor(v.durationSeconds / 60)}:${String(Math.round(v.durationSeconds % 60)).padStart(2, '0')}`}</Mono>
                  </TableCell>
                  <TableCell className="text-body text-text-secondary">
                    {v.captions.length ? v.captions.map((c) => `${c.label}${c.status === 'draft' ? ` (${t('portal.status.draft')})` : ''}`).join(', ') : '—'}
                  </TableCell>
                  <TableCell className="text-end">
                    <Menu>
                      <MenuTrigger asChild>
                        <Button size="icon-sm" variant="ghost" aria-label={t('portal.video.actions', { name: v.name })}>
                          <Icon icon={MoreHorizontal} size="sm" />
                        </Button>
                      </MenuTrigger>
                      <MenuContent>
                        <MenuItem disabled={v.status !== 'ready'} onSelect={() => setWatching(v)} data-testid="video-preview-open">
                          {t('portal.video.preview')}
                        </MenuItem>
                        <MenuItem disabled={v.status !== 'ready'} onSelect={() => setCaptioning(v)}>
                          {t('portal.video.addCaptions')}
                        </MenuItem>
                        {v.captions.some((c) => c.status === 'draft') ? (
                          <MenuItem onSelect={() => void act({ tool: 'memberships.videos.captions.publish', input: { videoId: v.id }, done: () => t('portal.video.captionsPublished'), refresh: READS })}>{t('portal.video.publishCaptions')}</MenuItem>
                        ) : null}
                        <MenuItem onSelect={() => setFigures(v)}>{t('portal.video.figures')}</MenuItem>
                        <MenuItem onSelect={() => void act({ tool: 'memberships.videos.delete', input: { id: v.id }, done: () => t('portal.video.deleted', { name: v.name }), refresh: READS })}>{t('portal.delete')}</MenuItem>
                      </MenuContent>
                    </Menu>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </ReadState>
      <CaptionsDialog video={captioning} onClose={() => setCaptioning(null)} />
      <Dialog open={watching !== null} onOpenChange={(o) => (o ? null : setWatching(null))}>
        <DialogContent title={watching?.name ?? ''} closeLabel={t('shell.close')} className="sm:max-w-180" data-testid="video-preview-dialog">
          {watching ? <VideoPreview videoId={watching.id} /> : null}
        </DialogContent>
      </Dialog>
      <Dialog open={figures !== null} onOpenChange={(next) => (next ? null : setFigures(null))}>
        <DialogContent title={figures?.name ?? ''} closeLabel={t('shell.close')}>
          {figures ? <Figures videoId={figures.id} /> : null}
        </DialogContent>
      </Dialog>
    </div>
  );
}

function Figures({ videoId }: { videoId: string }) {
  const { t, format } = useApp();
  const d = useToolQuery('memberships.videos.analytics.get', { videoId }).data;
  return (
    <div className="grid grid-cols-2 gap-3">
      <Stat label={t('portal.video.starts')} value={d ? format.number(d.starts) : ''} loading={!d} />
      <Stat label={t('portal.video.completions')} value={d ? format.number(d.completions) : ''} loading={!d} />
      <Stat label={t('portal.video.average')} value={d ? `${format.number(Math.round(d.averageWatchedPercent))}%` : ''} loading={!d} />
      <Stat label={t('portal.video.rewatches')} value={d ? format.number(d.rewatches) : ''} loading={!d} />
    </div>
  );
}

function CaptionsDialog({ video, onClose }: { video: Video | null; onClose: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [language, setLanguage] = useState('en');
  const [label, setLabel] = useState('English');
  const [file, setFile] = useState<File | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [seen, setSeen] = useState<string | null>(null);
  if ((video?.id ?? null) !== seen) {
    setSeen(video?.id ?? null);
    setFile(null);
    setError(null);
  }
  const onError = (e: ToolCallError) => {
    setError(e);
    return true;
  };
  const uploadVtt = async () => {
    if (!video || !file) return;
    const done = await act({ tool: 'memberships.videos.captions.upload', input: { videoId: video.id, language, label, text: await file.text() }, done: () => t('portal.video.captionsAdded'), refresh: READS, onError });
    if (done) onClose();
  };
  const generate = async () => {
    if (!video) return;
    const done = await act({ tool: 'memberships.videos.captions.generate', input: { videoId: video.id, language, label }, done: () => t('portal.video.captionsGenerated'), refresh: READS, onError });
    if (done) onClose();
  };
  return (
    <Dialog open={video !== null} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('portal.video.addCaptions')} closeLabel={t('shell.close')} data-testid="captions-dialog">
        {error ? <Notice tone="danger" title={t('portal.refused')} description={error.message} /> : null}
        <FieldRow label={t('portal.video.language')} htmlFor="captions-language">
          <Input id="captions-language" className="w-24" value={language} onChange={(e) => setLanguage(e.target.value)} />
        </FieldRow>
        <FieldRow label={t('portal.video.label')} htmlFor="captions-label">
          <Input id="captions-label" value={label} onChange={(e) => setLabel(e.target.value)} />
        </FieldRow>
        <Card title={t('portal.video.fromFile')}>
          <div className="flex flex-col gap-2 p-3">
            <FileDrop accept=".vtt,text/vtt" onFiles={(files) => setFile(files[0] ?? null)} text={{ choose: file ? file.name : t('portal.video.chooseVtt'), hint: t('portal.video.vttHint') }} />
            <Button disabled={!file} onClick={() => void uploadVtt()} data-testid="captions-upload">
              {t('portal.video.addFromFile')}
            </Button>
          </div>
        </Card>
        <Card title={t('portal.video.withAi')}>
          <div className="flex flex-col gap-2 p-3">
            <p className="text-body text-text-muted">{t('portal.video.aiCost', { minutes: Math.max(1, Math.round((video?.durationSeconds ?? 60) / 60)) })}</p>
            <Button onClick={() => void generate()} data-testid="captions-generate">
              {t('portal.video.generate')}
            </Button>
          </div>
        </Card>
      </DialogContent>
    </Dialog>
  );
}
