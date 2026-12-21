// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Input, Switch, Textarea, cn } from '@mados/ui';
import { ChevronDown, ImagePlus } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { Field } from '../../ai/common.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { MediaPicker } from '../../money/media-picker.tsx';

export type Widget = ToolOutput<'sites.chat-widgets.get'>;
export type Design = Widget['design'];
export type ChatType = Widget['type'];
export type Ask = Widget['preChat'][number];
export type OfficeHours = NonNullable<Widget['officeHours']>;

export const CHAT_READS = ['sites.chat-widgets.list', 'sites.chat-widgets.get'];

export const typeKey = (type: ChatType | 'voice') => `sites.chat.type.${type}` as MessageKey;

export interface Draft {
  name: string;
  greeting: string;
  color: string;
  awayMessage: string;
  allowedHosts: string;
  preChat: Ask[];
  projectIds: string[];
  officeHours: OfficeHours | null;
  agentId: string | null;
  agentMode: Widget['agentMode'];
  aiNotice: string;
  channels: Widget['channels'];
  spam: boolean;
  spamAction: Widget['spamAction'];
  design: Design;
}

export const draftOf = (w: Widget): Draft => ({
  name: w.name,
  greeting: w.greeting ?? '',
  color: w.color ?? '',
  awayMessage: w.awayMessage ?? '',
  allowedHosts: w.allowedHosts.join(', '),
  preChat: w.preChat,
  projectIds: w.projectIds,
  officeHours: w.officeHours,
  agentId: w.agentId,
  agentMode: w.agentMode,
  aiNotice: w.aiNotice ?? '',
  channels: w.channels,
  spam: w.spam,
  spamAction: w.spamAction,
  design: w.design,
});

export const modeOf = (d: Draft): Widget['agentMode'] => (d.agentId ? (d.agentMode === 'off' ? 'always' : d.agentMode) : 'off');

export interface Ui {
  draft: Draft;
  set: (patch: Partial<Draft>) => void;
  setDesign: (patch: Partial<Design>) => void;
  problem: (key: string) => string | null;
}

export const lines = (text: string) =>
  text
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean);

export function Section({ title, children, open: initially = false, testId }: { title: string; children: ReactNode; open?: boolean; testId?: string }) {
  const [open, setOpen] = useState(initially);
  return (
    <section className="border-b border-border" data-testid={testId}>
      <button type="button" className="flex h-13 w-full items-center gap-2 text-start text-body-medium text-text" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        <Icon icon={ChevronDown} size="sm" className={cn('shrink-0 text-text-muted transition-transform', open ? '' : '-rotate-90')} />
        {title}
      </button>
      {open ? <div className="flex flex-col gap-4 pb-5">{children}</div> : null}
    </section>
  );
}

export function SwitchRow({ checked, onChange, label, hint, testId }: { checked: boolean; onChange: (on: boolean) => void; label: string; hint?: string; testId?: string }) {
  return (
    <label className="flex items-start gap-2 text-body text-text">
      <Switch checked={checked} onCheckedChange={onChange} data-testid={testId} className="mt-0.5 shrink-0" />
      <span className="flex min-w-0 flex-col gap-0.5">
        {label}
        {hint ? <span className="text-small text-text-muted">{hint}</span> : null}
      </span>
    </label>
  );
}

export function Tiles<T extends string>({ value, options, onChange, label, size = 'sm', testId }: { value: T; options: readonly { value: T; label: string; picture: ReactNode }[]; onChange: (next: T) => void; label: string; size?: 'sm' | 'lg'; testId?: string }) {
  return (
    <div role="radiogroup" aria-label={label} className="flex flex-wrap gap-3" data-testid={testId}>
      {options.map((option) => (
        <button
          key={option.value}
          type="button"
          role="radio"
          aria-checked={value === option.value}
          aria-label={option.label}
          title={option.label}
          onClick={() => onChange(option.value)}
          className={cn(
            'flex items-center justify-center rounded-md border bg-surface text-text-secondary transition-colors hover:border-border-strong',
            size === 'sm' ? 'size-control-lg' : 'h-18 w-21',
            value === option.value ? 'border-accent text-accent ring-1 ring-accent' : 'border-border',
          )}
          data-testid={testId ? `${testId}-${option.value}` : undefined}
        >
          {option.picture}
        </button>
      ))}
    </div>
  );
}

export function RadioCards<T extends string>({ value, options, onChange, label, testId }: { value: T; options: readonly { value: T; title: string }[]; onChange: (next: T) => void; label: string; testId?: string }) {
  return (
    <div role="radiogroup" aria-label={label} className="flex flex-col gap-2" data-testid={testId}>
      {options.map((option) => {
        const chosen = value === option.value;
        return (
          <button
            key={option.value}
            type="button"
            role="radio"
            aria-checked={chosen}
            onClick={() => onChange(option.value)}
            className={cn('flex items-center justify-between gap-2 rounded-lg border px-2.5 py-2 text-start', chosen ? 'border-accent' : 'border-border hover:border-border-strong')}
            data-testid={testId ? `${testId}-${option.value}` : undefined}
          >
            <span className={cn('text-body', chosen ? 'text-accent' : 'text-text')}>{option.title}</span>
            <span className={cn('flex size-4 shrink-0 items-center justify-center rounded-full border', chosen ? 'border-accent' : 'border-border-strong')} aria-hidden="true">
              {chosen ? <span className="size-2 rounded-full bg-accent" /> : null}
            </span>
          </button>
        );
      })}
    </div>
  );
}

type DesignText = { [K in keyof Design]: Design[K] extends string ? K : never }[keyof Design];
type DesignWords = { [K in keyof Design]: Design[K] extends string | null ? (Design[K] extends string ? never : K) : never }[keyof Design];

export function Words({ ui, name, label, long = false }: { ui: Ui; name: DesignText; label: string; long?: boolean }) {
  const id = `widget-${name}`;
  const held = ui.draft.design[name];
  const value = typeof held === 'string' ? held : '';
  const change = (next: string) => ui.setDesign({ [name]: next });
  return (
    <Field label={label} htmlFor={id} error={ui.problem(`design.${name}`)}>
      {long ? <Textarea id={id} rows={3} value={value} onChange={(e) => change(e.target.value)} data-testid={id} /> : <Input id={id} value={value} onChange={(e) => change(e.target.value)} data-testid={id} />}
    </Field>
  );
}

export function Optional({ ui, name, label, hint, long = false, mono = false }: { ui: Ui; name: DesignWords; label: string; hint?: string; long?: boolean; mono?: boolean }) {
  const id = `widget-${name}`;
  const value = ui.draft.design[name] ?? '';
  const change = (next: string) => ui.setDesign({ [name]: next === '' ? null : next });
  return (
    <Field label={label} htmlFor={id} hint={hint} error={ui.problem(`design.${name}`)}>
      {long ? (
        <Textarea id={id} rows={mono ? 6 : 3} className={mono ? 'font-mono text-mono-small' : undefined} value={value} onChange={(e) => change(e.target.value)} data-testid={id} />
      ) : (
        <Input id={id} value={value} onChange={(e) => change(e.target.value)} data-testid={id} />
      )}
    </Field>
  );
}

export function Colour({ id, label, value, hint, error, onChange }: { id: string; label: string; value: string; hint: string; error: string | null; onChange: (next: string) => void }) {
  return (
    <Field label={label} htmlFor={id} error={error}>
      <div className="flex items-center gap-2">
        {/^#[0-9a-f]{6}$/i.test(value) ? <input type="color" aria-label={label} value={value} onChange={(e) => onChange(e.target.value)} className="size-control shrink-0 cursor-pointer rounded-md border border-border bg-surface" /> : null}
        <Input id={id} className="font-mono" value={value} placeholder={hint} onChange={(e) => onChange(e.target.value)} data-testid={id} />
      </div>
    </Field>
  );
}

export function Picture({ ui, name, label }: { ui: Ui; name: 'logoUrl' | 'avatarUrl' | 'iconUrl'; label: string }) {
  const { t } = useApp();
  const [picking, setPicking] = useState(false);
  const id = `widget-${name}`;
  const value = ui.draft.design[name] ?? '';
  return (
    <Field label={label} htmlFor={id} error={ui.problem(`design.${name}`)}>
      <div className="flex items-center gap-2">
        {value ? <img src={value} alt="" className="size-control shrink-0 rounded-full border border-border object-cover" /> : null}
        <Input id={id} value={value} placeholder={t('sites.widgets.pictureHint')} onChange={(e) => ui.setDesign({ [name]: e.target.value.trim() || null })} data-testid={id} />
        <Button size="sm" variant="secondary" onClick={() => setPicking(true)} aria-label={t('sites.widgets.pick')}>
          <Icon icon={ImagePlus} size="sm" />
        </Button>
      </div>
      <MediaPicker
        open={picking}
        onOpenChange={setPicking}
        accept="image/*"
        onPick={(files) => {
          const picked = files[0];
          if (picked) ui.setDesign({ [name]: picked.url });
        }}
      />
    </Field>
  );
}

export function Count({ ui, name, label, min, max }: { ui: Ui; name: 'offsetX' | 'offsetY' | 'promptDelaySeconds' | 'triggerSeconds' | 'triggerPercent' | 'width' | 'height'; label: string; min: number; max: number }) {
  const id = `widget-${name}`;
  return (
    <Field label={label} htmlFor={id} error={ui.problem(`design.${name}`)}>
      <Input id={id} type="number" min={min} max={max} className="w-28 font-mono text-mono" value={ui.draft.design[name]} onChange={(e) => ui.setDesign({ [name]: Math.min(max, Math.max(min, Math.round(Number(e.target.value) || 0))) })} data-testid={id} />
    </Field>
  );
}
