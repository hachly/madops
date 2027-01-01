// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Dialog, DialogContent, FileDrop, Icon, Input, Label, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Textarea } from '@mados/ui';
import { Camera, Download, PenLine, Plus, Upload, UserPlus } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { errorOf, fileToBase64, saveBlob, useAct } from '../money/common.tsx';
import { contactKind } from '../records/kinds.ts';
import { RecordPicker } from '../shared/record-picker.tsx';
import { Segmented, StarPicker } from './parts.tsx';
import { REVIEW_READS } from './types.ts';

const MAX_BYTES = 5 * 1024 * 1024;
const NO_PLATFORM = 'none';
const PHOTO_TYPES = ['image/jpeg', 'image/png', 'image/webp'] as const;
type PhotoType = (typeof PHOTO_TYPES)[number];
export type Photo = { name: string; contentType: PhotoType; contentBase64: string; preview: string };

type Mode = 'csv' | 'manual';

export function AddReviewsDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useApp();
  const [mode, setMode] = useState<Mode>('csv');
  useEffect(() => {
    if (open) setMode('csv');
  }, [open]);
  return (
    <Dialog open={open} onOpenChange={(o) => (o ? null : onClose())}>
      <DialogContent title={t('reputation.addTitle')} closeLabel={t('shell.close')} className="sm:max-w-175" data-testid="review-add-dialog">
        <Segmented
          value={mode}
          onChange={setMode}
          label={t('reputation.addTitle')}
          options={[
            { id: 'csv', label: t('reputation.csv.mode'), icon: Upload },
            { id: 'manual', label: t('reputation.manual.mode'), icon: UserPlus },
          ]}
        />
        {mode === 'csv' ? <CsvReviews open={open} onDone={onClose} /> : <ManualReview open={open} onDone={onClose} />}
      </DialogContent>
    </Dialog>
  );
}

export function PlatformSelect({ value, onChange, id }: { value: string | null; onChange: (platform: string | null) => void; id: string }) {
  const { t } = useApp();
  const act = useAct();
  const settings = useToolQuery('reputation.settings.get', {});
  const [adding, setAdding] = useState(false);
  const [name, setName] = useState('');
  const platforms = settings.data?.platforms ?? [];
  const add = async () => {
    const next = name.trim();
    if (!next) return;
    const known = platforms.find((p) => p.toLowerCase() === next.toLowerCase());
    if (!known) {
      const out = await act({ tool: 'reputation.settings.update', input: { platforms: [...platforms, next] }, done: () => t('reputation.platform.added', { name: next }), refresh: ['reputation.settings.get'] });
      if (!out) return;
    }
    onChange(known ?? next);
    setName('');
    setAdding(false);
  };
  return (
    <div className="flex flex-col gap-2">
      <div className="flex gap-2">
        <Select value={value ?? NO_PLATFORM} onValueChange={(v) => onChange(v === NO_PLATFORM ? null : v)}>
          <SelectTrigger id={id} className="min-w-0 flex-1" data-testid={`${id}-select`}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={NO_PLATFORM}>
              <span className="flex items-center gap-2">
                <Icon icon={PenLine} size="sm" />
                {t('reputation.platform.none')}
              </span>
            </SelectItem>
            {platforms.map((p) => (
              <SelectItem key={p} value={p}>
                {p}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Button variant="primary" size="icon" aria-label={t('reputation.platform.add')} onClick={() => setAdding(!adding)} data-testid={`${id}-add`}>
          <Icon icon={Plus} size="sm" />
        </Button>
      </div>
      {adding ? (
        <div className="flex gap-2">
          <Input
            aria-label={t('reputation.platform.name')}
            placeholder={t('reputation.platform.name')}
            value={name}
            maxLength={60}
            onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault();
                void add();
              }
            }}
            data-testid={`${id}-name`}
          />
          <Button disabled={!name.trim()} onClick={() => void add()} data-testid={`${id}-save`}>
            {t('reputation.platform.addShort')}
          </Button>
        </div>
      ) : null}
    </div>
  );
}

export function PhotoPicker({ value, onChange, current }: { value: Photo | null; onChange: (photo: Photo | null) => void; current?: string | null }) {
  const { t } = useApp();
  const [error, setError] = useState<string | null>(null);
  const take = async (file: File | undefined) => {
    setError(null);
    if (!file) return;
    if (!(PHOTO_TYPES as readonly string[]).includes(file.type)) return setError(t('reputation.photo.type'));
    if (file.size > MAX_BYTES) return setError(t('reputation.photo.size'));
    onChange({ name: file.name, contentType: file.type as PhotoType, contentBase64: await fileToBase64(file), preview: URL.createObjectURL(file) });
  };
  const shown = value?.preview ?? current ?? null;
  return (
    <div className="flex flex-col gap-1.5">
      <Label htmlFor="review-photo">{t('reputation.photo.label')}</Label>
      <div className="flex items-center gap-3">
        <label className="relative inline-flex size-19 cursor-pointer items-center justify-center overflow-hidden rounded-full border border-border bg-surface-subtle text-text-muted hover:bg-hover">
          {shown ? <img src={shown} alt="" className="absolute inset-0 size-full object-cover" /> : null}
          <span className="relative inline-flex size-7 items-center justify-center rounded-full bg-surface">
            <Icon icon={Camera} size="sm" />
          </span>
          <input id="review-photo" type="file" accept={PHOTO_TYPES.join(',')} className="sr-only" onChange={(e) => void take(e.target.files?.[0])} data-testid="review-photo" />
        </label>
        {value ? (
          <Button size="sm" variant="ghost" onClick={() => onChange(null)}>
            {t('reputation.photo.remove')}
          </Button>
        ) : null}
      </div>
      {error ? <p className="text-small text-danger">{error}</p> : null}
    </div>
  );
}

function CsvReviews({ open, onDone }: { open: boolean; onDone: () => void }) {
  const { t, format } = useApp();
  const api = useApi();
  const act = useAct();
  const [platform, setPlatform] = useState<string | null>(null);
  const [file, setFile] = useState<File | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<{ imported: number; rejected: { row: number; reason: string }[] } | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!open) return;
    setPlatform(null);
    setFile(null);
    setError(null);
    setResult(null);
  }, [open]);
  const template = async () => {
    try {
      const out = await api.call('reviews.import.template', {});
      saveBlob(new Blob([out.csv], { type: out.contentType }), out.filename);
    } catch (caught) {
      setError(errorOf(caught).message);
    }
  };
  const upload = async () => {
    if (!file) return;
    setBusy(true);
    setError(null);
    const out = await act({
      tool: 'reviews.import',
      input: { csvBase64: await fileToBase64(file), ...(platform ? { platform } : {}) },
      done: (r) => t('reputation.csv.imported', { count: r.imported }),
      refresh: [...REVIEW_READS],
      onError: (e: ToolCallError) => {
        setError(e.message);
        return true;
      },
    });
    setBusy(false);
    if (!out) return;
    if (out.rejected.length === 0) onDone();
    else setResult({ imported: out.imported, rejected: out.rejected });
  };
  return (
    <div className="flex flex-col gap-4" data-testid="review-csv">
      <button type="button" className="inline-flex items-center gap-1.5 self-start text-body-medium text-text-accent hover:underline" onClick={() => void template()} data-testid="review-csv-template">
        <Icon icon={Download} size="sm" />
        {t('reputation.csv.template')}
      </button>
      <div className="flex flex-col gap-1.5">
        <Label htmlFor="csv-platform">{t('reputation.platform.label')}</Label>
        <PlatformSelect id="csv-platform" value={platform} onChange={setPlatform} />
      </div>
      <div className="flex flex-col gap-1.5">
        <Label>{t('reputation.csv.file')}</Label>
        <FileDrop
          accept=".csv,text/csv"
          onFiles={(files) => {
            const chosen = files[0];
            setResult(null);
            if (chosen && chosen.size > MAX_BYTES) {
              setError(t('reputation.csv.tooBig'));
              setFile(null);
            } else {
              setError(null);
              setFile(chosen ?? null);
            }
          }}
          text={{ choose: t('reputation.csv.choose') }}
        >
          {file ? (
            <p className="text-small text-text-secondary" data-testid="review-csv-file">
              {t('reputation.csv.fileSize', { name: file.name, size: format.number(Math.ceil(file.size / 1024)) })}
            </p>
          ) : null}
        </FileDrop>
      </div>
      {result ? (
        <Notice
          tone="warning"
          title={t('reputation.csv.partly', { imported: result.imported, rejected: result.rejected.length })}
          description={result.rejected
            .slice(0, 5)
            .map((r) => t('reputation.csv.rejectedRow', { row: r.row, reason: r.reason }))
            .join(' ')}
          data-testid="review-csv-result"
        />
      ) : null}
      {error ? <Notice tone="danger" title={error} data-testid="review-csv-error" /> : null}
      <div className="flex justify-end gap-2 border-t border-border pt-4">
        <Button variant="ghost" onClick={onDone}>
          {result ? t('shell.close') : t('records.cancel')}
        </Button>
        <Button variant="primary" disabled={!file || busy || result !== null} onClick={() => void upload()} data-testid="review-csv-upload">
          {t('reputation.csv.upload')}
        </Button>
      </div>
    </div>
  );
}

function ManualReview({ open, onDone }: { open: boolean; onDone: () => void }) {
  const { t } = useApp();
  const act = useAct();
  const [rating, setRating] = useState(0);
  const [author, setAuthor] = useState('');
  const [body, setBody] = useState('');
  const [day, setDay] = useState('');
  const [photo, setPhoto] = useState<Photo | null>(null);
  const [platform, setPlatform] = useState<string | null>(null);
  const [contactId, setContactId] = useState<string | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  useEffect(() => {
    if (!open) return;
    setRating(0);
    setAuthor('');
    setBody('');
    setDay('');
    setPhoto(null);
    setPlatform(null);
    setContactId(null);
    setError(null);
  }, [open]);
  const ready = rating > 0 && body.trim() !== '' && author.trim() !== '';
  const save = async () => {
    const out = await act({
      tool: 'reviews.create',
      input: {
        rating,
        author: author.trim(),
        body: body.trim(),
        ...(day ? { leftAt: `${day}T12:00:00.000Z` } : {}),
        ...(contactId ? { contactId } : {}),
        ...(platform ? { platform } : {}),
        ...(photo ? { photo: { name: photo.name, contentType: photo.contentType, contentBase64: photo.contentBase64 } } : {}),
      },
      done: () => t('reputation.added'),
      refresh: [...REVIEW_READS],
      onError: (e) => {
        setError(e);
        return true;
      },
    });
    if (out) onDone();
  };
  return (
    <form
      className="flex flex-col gap-4"
      onSubmit={(e) => {
        e.preventDefault();
        if (ready) void save();
      }}
      data-testid="review-manual"
    >
      <div className="flex flex-col gap-1.5">
        <Label>{t('reputation.manual.rating')}</Label>
        <StarPicker value={rating} onChange={setRating} label={t('reputation.rating')} />
      </div>
      <div className="flex flex-col gap-1.5">
        <Label htmlFor="review-body">{t('reputation.manual.testimonial')}</Label>
        <Textarea id="review-body" rows={4} value={body} onChange={(e) => setBody(e.target.value)} data-testid="review-body" />
      </div>
      <PhotoPicker value={photo} onChange={setPhoto} />
      <div className="grid gap-3 sm:grid-cols-2">
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="review-author">{t('reputation.manual.name')}</Label>
          <Input id="review-author" value={author} onChange={(e) => setAuthor(e.target.value)} data-testid="review-author" />
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="review-day">{t('reputation.manual.date')}</Label>
          <Input id="review-day" type="date" value={day} onChange={(e) => setDay(e.target.value)} data-testid="review-day" />
        </div>
      </div>
      <div className="flex flex-col gap-1.5">
        <Label htmlFor="review-platform">{t('reputation.platform.label')}</Label>
        <PlatformSelect id="review-platform" value={platform} onChange={setPlatform} />
      </div>
      <RecordPicker kind={contactKind} value={contactId} onChange={(id) => setContactId(id)} label={t('reputation.contact')} clearable />
      {error ? <Notice tone="danger" title={error.message} /> : null}
      <div className="flex justify-end gap-2 border-t border-border pt-4">
        <Button variant="ghost" onClick={onDone}>
          {t('records.cancel')}
        </Button>
        <Button variant="primary" type="submit" disabled={!ready} data-testid="review-add-save">
          {t('reputation.manual.submit')}
        </Button>
      </div>
    </form>
  );
}
