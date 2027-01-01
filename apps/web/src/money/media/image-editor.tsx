// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import 'react-image-crop/dist/ReactCrop.css';
import { Button, Dialog, DialogContent, FieldRow, Icon, Input, Label, Notice } from '@mados/ui';
import { Crop, FlipHorizontal2, FlipVertical2, RotateCcw, RotateCw } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import ReactCrop, { type PercentCrop } from 'react-image-crop';
import { useApi } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { errorOf } from '../common.tsx';
import { MEDIA_READS, type ImageOperation, type MediaFileDetail } from './types.ts';

interface Edits {
  crop: PercentCrop | null;
  rotate: 0 | 90 | 180 | 270;
  flipH: boolean;
  flipV: boolean;
  brightness: number;
  contrast: number;
  saturation: number;
  width: number | null;
  height: number | null;
  text: string;
  textX: number;
  textY: number;
  textSize: number;
  textColor: string;
}

// eslint-disable-next-line design/no-raw-styles
const START: Edits = { crop: null, rotate: 0, flipH: false, flipV: false, brightness: 0, contrast: 0, saturation: 0, width: null, height: null, text: '', textX: 20, textY: 20, textSize: 32, textColor: '#ffffff' };

function pixelCrop(crop: PercentCrop | null, w: number, h: number) {
  if (!crop || crop.width <= 0 || crop.height <= 0) return null;
  const x = Math.round((crop.x / 100) * w);
  const y = Math.round((crop.y / 100) * h);
  const width = Math.max(1, Math.min(w - x, Math.round((crop.width / 100) * w)));
  const height = Math.max(1, Math.min(h - y, Math.round((crop.height / 100) * h)));
  return width === w && height === h ? null : { x, y, width, height };
}

function operationsOf(e: Edits, w: number, h: number): ImageOperation[] {
  const ops: ImageOperation[] = [];
  const crop = pixelCrop(e.crop, w, h);
  if (crop) ops.push({ op: 'crop', ...crop });
  if (e.rotate) ops.push({ op: 'rotate', degrees: e.rotate });
  if (e.flipH) ops.push({ op: 'flip', axis: 'horizontal' });
  if (e.flipV) ops.push({ op: 'flip', axis: 'vertical' });
  if (e.brightness || e.contrast || e.saturation) ops.push({ op: 'adjust', ...(e.brightness ? { brightness: e.brightness } : {}), ...(e.contrast ? { contrast: e.contrast } : {}), ...(e.saturation ? { saturation: e.saturation } : {}) });
  if (e.width && e.height) ops.push({ op: 'resize', width: e.width, height: e.height });
  if (e.text.trim()) ops.push({ op: 'text', text: e.text.trim(), x: e.textX, y: e.textY, size: e.textSize, color: e.textColor });
  return ops;
}

function shapedSize(e: Edits, w: number, h: number) {
  const crop = pixelCrop(e.crop, w, h);
  const cw = crop?.width ?? w;
  const ch = crop?.height ?? h;
  return e.rotate === 90 || e.rotate === 270 ? { w: ch, h: cw } : { w: cw, h: ch };
}

function draw(canvas: HTMLCanvasElement, img: HTMLImageElement, e: Edits) {
  const w = img.naturalWidth;
  const h = img.naturalHeight;
  const crop = pixelCrop(e.crop, w, h) ?? { x: 0, y: 0, width: w, height: h };
  const shaped = shapedSize(e, w, h);
  const stage = document.createElement('canvas');
  stage.width = shaped.w;
  stage.height = shaped.h;
  const s = stage.getContext('2d');
  if (!s) return;
  s.filter = `brightness(${1 + e.brightness / 100}) contrast(${1 + e.contrast / 100}) saturate(${1 + e.saturation / 100})`;
  s.translate(shaped.w / 2, shaped.h / 2);
  s.scale(e.flipH ? -1 : 1, e.flipV ? -1 : 1);
  s.rotate((e.rotate * Math.PI) / 180);
  s.drawImage(img, crop.x, crop.y, crop.width, crop.height, -crop.width / 2, -crop.height / 2, crop.width, crop.height);
  const outW = e.width && e.height ? e.width : shaped.w;
  const outH = e.width && e.height ? e.height : shaped.h;
  canvas.width = outW;
  canvas.height = outH;
  const c = canvas.getContext('2d');
  if (!c) return;
  c.drawImage(stage, 0, 0, outW, outH);
  if (e.text.trim()) {
    c.font = `${e.textSize}px sans-serif`;
    c.textBaseline = 'top';
    c.fillStyle = e.textColor;
    c.fillText(e.text.trim(), e.textX, e.textY);
  }
}

export function ImageEditor({ file, onClose }: { file: MediaFileDetail; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [edits, setEdits] = useState<Edits>(START);
  const [img, setImg] = useState<HTMLImageElement | null>(null);
  const [name, setName] = useState(() => file.name.replace(/(\.[^.]+)?$/, `-edited$1`));
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const [cropping, setCropping] = useState(false);
  const preview = useRef<HTMLCanvasElement>(null);
  const set = (change: Partial<Edits>) => setEdits((e) => ({ ...e, ...change }));
  const w = img?.naturalWidth ?? file.width ?? 1;
  const h = img?.naturalHeight ?? file.height ?? 1;
  const ops = useMemo(() => operationsOf(edits, w, h), [edits, w, h]);
  const shaped = shapedSize(edits, w, h);

  useEffect(() => {
    if (img && preview.current) draw(preview.current, img, edits);
  }, [img, edits, cropping]);

  const save = async (saveAs: 'version' | 'new-file') => {
    setBusy(true);
    setError(null);
    try {
      const { data } = await api.change('media.images.edit', { id: file.id, operations: ops, saveAs, ...(saveAs === 'new-file' ? { name: name.trim() } : {}) });
      api.cache.invalidate(...MEDIA_READS);
      toast({ message: saveAs === 'version' ? t('money.editor.savedVersion', { n: data.version }) : t('money.editor.savedFile', { name: data.name }) });
      onClose();
    } catch (caught) {
      setError(errorOf(caught));
    } finally {
      setBusy(false);
    }
  };

  const rotate = (by: 90 | 270) => set({ rotate: ((edits.rotate + by) % 360) as Edits['rotate'] });
  const slider = (key: 'brightness' | 'contrast' | 'saturation') => (
    <FieldRow label={t(`money.editor.${key}`)} htmlFor={`editor-${key}`}>
      <div className="flex items-center gap-2">
        <input id={`editor-${key}`} type="range" min={-100} max={100} step={1} value={edits[key]} onChange={(e) => set({ [key]: Number(e.target.value) })} className="flex-1 accent-accent" data-testid={`editor-${key}`} />
        <span className="w-10 text-end font-mono text-mono-small">{edits[key]}</span>
      </div>
    </FieldRow>
  );

  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.editor.title', { name: file.name })} closeLabel={t('shell.close')} className="sm:max-w-5xl" data-testid="image-editor">
        <div className="grid gap-4 md:grid-cols-5">
          <div className="flex flex-col gap-2 md:col-span-3">
            <div className="flex items-center gap-2">
              <Button size="sm" variant={cropping ? 'primary' : 'secondary'} aria-pressed={cropping} onClick={() => setCropping(!cropping)} data-testid="editor-crop-toggle">
                <Icon icon={Crop} size="sm" />
                {cropping ? t('money.editor.doneCropping') : t('money.editor.crop')}
              </Button>
              <Button size="sm" variant="ghost" disabled={!edits.crop} onClick={() => set({ crop: null })}>
                {t('money.editor.clearCrop')}
              </Button>
            </div>
            {cropping ? (
              <div className="flex justify-center rounded-md border border-border bg-surface-subtle p-2" data-testid="editor-crop">
                <ReactCrop
                  {...(edits.crop ? { crop: edits.crop } : {})}
                  onChange={(_px, pct) => set({ crop: pct })}
                  ariaLabels={{ cropArea: t('money.editor.cropArea'), nwDragHandle: t('money.editor.handle'), nDragHandle: t('money.editor.handle'), neDragHandle: t('money.editor.handle'), eDragHandle: t('money.editor.handle'), seDragHandle: t('money.editor.handle'), sDragHandle: t('money.editor.handle'), swDragHandle: t('money.editor.handle'), wDragHandle: t('money.editor.handle') }}
                >
                  <img src={file.link.url} alt={file.name} className="max-h-96" />
                </ReactCrop>
              </div>
            ) : (
              <div className="flex min-h-64 items-center justify-center rounded-md border border-border bg-surface-subtle p-2">
                <canvas ref={preview} role="img" aria-label={t('money.editor.previewLabel')} className="max-h-96 max-w-full" data-testid="editor-preview" />
              </div>
            )}
            <img src={file.link.url} alt="" hidden onLoad={(e) => setImg(e.currentTarget)} />
            <p className="text-small text-text-muted" data-testid="editor-size">
              {t('money.editor.size', { w: edits.width && edits.height ? edits.width : shaped.w, h: edits.width && edits.height ? edits.height : shaped.h })}
            </p>
          </div>
          <div className="flex flex-col gap-3 md:col-span-2">
            <div className="flex flex-wrap gap-2" role="group" aria-label={t('money.editor.turn')}>
              <Button size="sm" onClick={() => rotate(270)} aria-label={t('money.editor.rotateLeft')}>
                <Icon icon={RotateCcw} size="sm" />
              </Button>
              <Button size="sm" onClick={() => rotate(90)} aria-label={t('money.editor.rotateRight')} data-testid="editor-rotate-right">
                <Icon icon={RotateCw} size="sm" />
              </Button>
              <Button size="sm" variant={edits.flipH ? 'primary' : 'secondary'} aria-pressed={edits.flipH} onClick={() => set({ flipH: !edits.flipH })} aria-label={t('money.editor.flipH')}>
                <Icon icon={FlipHorizontal2} size="sm" />
              </Button>
              <Button size="sm" variant={edits.flipV ? 'primary' : 'secondary'} aria-pressed={edits.flipV} onClick={() => set({ flipV: !edits.flipV })} aria-label={t('money.editor.flipV')}>
                <Icon icon={FlipVertical2} size="sm" />
              </Button>
            </div>
            {slider('brightness')}
            {slider('contrast')}
            {slider('saturation')}
            <div className="grid grid-cols-2 gap-2">
              <FieldRow label={t('money.editor.width')} htmlFor="editor-width">
                <Input id="editor-width" type="number" min={1} value={edits.width ?? ''} placeholder={String(shaped.w)} onChange={(e) => { const v = Number(e.target.value) || null; set({ width: v, height: v ? Math.max(1, Math.round((v * shaped.h) / shaped.w)) : null }); }} />
              </FieldRow>
              <FieldRow label={t('money.editor.height')} htmlFor="editor-height">
                <Input id="editor-height" type="number" min={1} value={edits.height ?? ''} placeholder={String(shaped.h)} onChange={(e) => { const v = Number(e.target.value) || null; set({ height: v, width: v ? Math.max(1, Math.round((v * shaped.w) / shaped.h)) : null }); }} />
              </FieldRow>
            </div>
            <FieldRow label={t('money.editor.text')} htmlFor="editor-text">
              <Input id="editor-text" value={edits.text} onChange={(e) => set({ text: e.target.value })} data-testid="editor-text" />
            </FieldRow>
            {edits.text.trim() ? (
              <div className="grid grid-cols-2 gap-x-3">
                <FieldRow label={t('money.editor.x')} htmlFor="editor-x">
                  <Input id="editor-x" type="number" min={0} value={edits.textX} onChange={(e) => set({ textX: Math.max(0, Math.trunc(Number(e.target.value) || 0)) })} />
                </FieldRow>
                <FieldRow label={t('money.editor.y')} htmlFor="editor-y">
                  <Input id="editor-y" type="number" min={0} value={edits.textY} onChange={(e) => set({ textY: Math.max(0, Math.trunc(Number(e.target.value) || 0)) })} />
                </FieldRow>
                <FieldRow label={t('money.editor.textSize')} htmlFor="editor-text-size">
                  <Input id="editor-text-size" type="number" min={1} max={512} value={edits.textSize} onChange={(e) => set({ textSize: Math.min(512, Math.max(1, Math.trunc(Number(e.target.value) || 1))) })} />
                </FieldRow>
                <div className="flex flex-col gap-1.5">
                  <Label htmlFor="editor-text-colour">{t('money.editor.textColour')}</Label>
                  <input id="editor-text-colour" type="color" value={edits.textColor} onChange={(e) => set({ textColor: e.target.value })} className="h-control w-full rounded-md border border-border-strong bg-surface" />
                </div>
              </div>
            ) : null}
            <FieldRow label={t('money.editor.newName')} htmlFor="editor-name">
              <Input id="editor-name" value={name} onChange={(e) => setName(e.target.value)} />
            </FieldRow>
            {error ? <Notice tone="danger" title={t('money.editor.refused')} description={error.message} /> : null}
            <div className="flex flex-wrap justify-end gap-2 pt-1">
              <Button variant="ghost" onClick={() => setEdits(START)} disabled={ops.length === 0}>
                {t('money.editor.reset')}
              </Button>
              <Button disabled={busy || ops.length === 0 || !name.trim()} onClick={() => void save('new-file')} data-testid="editor-save-file">
                {t('money.editor.saveFile')}
              </Button>
              <Button variant="primary" disabled={busy || ops.length === 0} onClick={() => void save('version')} data-testid="editor-save-version">
                {t('money.editor.saveVersion')}
              </Button>
            </div>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}
