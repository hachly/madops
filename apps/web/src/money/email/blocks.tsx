// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, FieldRow, Icon, Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Textarea } from '@mados/ui';
import { AlignCenter, AlignLeft, AlignRight, ImagePlus, Plus, X } from 'lucide-react';
import { useState } from 'react';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { WriteWithAi } from '../../shared/write-with-ai.tsx';
import { MediaPicker } from '../media-picker.tsx';
import { ownColour } from './canvas-look.ts';
import { ItemsField, OurReviewLink } from './item-fields.tsx';
import type { Block, ComponentSpec, PropSpec } from './email-document.ts';
import { blockTextAdapter, fieldById, lineAdapter } from './write-adapters.ts';
import { LinkField } from '../../shared/link-field.tsx';

export type { Block } from './email-document.ts';

const STYLE_PROPS: ReadonlySet<string> = new Set(['colour', 'font', 'number', 'choice', 'boolean']);
const NOT_IN_PANEL: ReadonlySet<string> = new Set(['show', 'marks', 'gap', 'role']);
export const isStyleProp = (p: PropSpec): boolean => STYLE_PROPS.has(p.type) && !NOT_IN_PANEL.has(p.name);
export const isContentProp = (p: PropSpec): boolean => !STYLE_PROPS.has(p.type);

const MAIL_FONTS = ['Arial, Helvetica, sans-serif', 'Georgia, serif', "'Times New Roman', Times, serif", 'Verdana, Geneva, sans-serif', "'Trebuchet MS', Helvetica, sans-serif", 'Tahoma, Geneva, sans-serif', "'Courier New', Courier, monospace"];
const DEFAULT_FONT = '__default';
const firstFont = (family: string) => family.split(',')[0]?.replace(/'/g, '').trim() ?? family;

export function BlockFields({ block, spec, onChange, tokens, only, heading = true }: { block: Block; spec: ComponentSpec; onChange: (props: Record<string, unknown>) => void; tokens: Record<string, string>; only?: (p: PropSpec) => boolean; heading?: boolean }) {
  const { t } = useApp();
  const [picking, setPicking] = useState<string | null>(null);
  const props = block.props ?? {};
  const set = (name: string, value: unknown) => {
    const next = { ...props };
    if (value === undefined || value === '') delete next[name];
    else next[name] = value;
    onChange(next);
  };
  const id = (name: string) => `block-${spec.type}-${name}`;
  return (
    <div className="flex flex-col gap-1" data-testid="block-fields">
      {heading ? <h3 className="pb-1 text-body-medium">{spec.title}</h3> : null}
      {spec.props.filter((p) => !only || only(p)).length === 0 ? <p className="text-small text-text-muted">{t('money.email.noFields')}</p> : null}
      {spec.props.filter((p) => !only || only(p)).map((p) => {
        const value = props[p.name];
        const named = p.name === 'padding' && spec.type !== 'section' ? 'space' : p.name === 'width' && spec.type === 'column' ? 'columnWidth' : p.name === 'colour' && spec.type === 'divider' ? 'lineColour' : p.name;
        const label = `${t(`money.email.prop.${named}` as MessageKey)}${p.required ? ' *' : ''}`;
        switch (p.type) {
          case 'rich-text':
            return (
              <FieldRow key={p.name} label={label} htmlFor={id(p.name)}>
                <div className="flex items-start gap-1">
                  <Textarea id={id(p.name)} rows={3} className="flex-1" value={typeof value === 'string' ? value : ''} onChange={(e) => set(p.name, e.target.value)} data-testid={`field-${p.name}`} />
                  <WriteWithAi
                    compact
                    adapter={blockTextAdapter(fieldById(id(p.name), HTMLTextAreaElement), () => (typeof value === 'string' ? value : ''), (next) => set(p.name, next))}
                    example={t('money.email.writeAiText')}
                    place={{ kind: 'email-text-block' }}
                    testId={`field-${p.name}-write-ai`}
                  />
                </div>
              </FieldRow>
            );
          case 'html':
            return (
              <FieldRow key={p.name} label={label} htmlFor={id(p.name)}>
                <Textarea id={id(p.name)} rows={6} className="font-mono text-mono" value={typeof value === 'string' ? value : ''} onChange={(e) => set(p.name, e.target.value)} data-testid={`field-${p.name}`} />
              </FieldRow>
            );
          case 'number':
            if (p.name === 'level' && spec.type === 'heading') {
              const level = typeof value === 'number' ? value : 1;
              return (
                <FieldRow key={p.name} label={t('money.email.size')}>
                  <div className="flex items-center gap-1" role="group" aria-label={t('money.email.size')}>
                    {([1, 2, 3] as const).map((n) => (
                      <Button key={n} size="sm" variant={level === n ? 'secondary' : 'ghost'} aria-pressed={level === n} onClick={() => set(p.name, n === 1 ? undefined : n)} data-testid={`field-level-${n}`}>
                        {t(`money.email.level.${n}`)}
                      </Button>
                    ))}
                  </div>
                </FieldRow>
              );
            }
            return (
              <FieldRow key={p.name} label={label} htmlFor={id(p.name)}>
                <Input id={id(p.name)} type="number" value={typeof value === 'number' ? String(value) : ''} onChange={(e) => set(p.name, e.target.value === '' ? undefined : Number(e.target.value))} data-testid={`field-${p.name}`} />
              </FieldRow>
            );
          case 'boolean':
            return (
              <FieldRow key={p.name} label={label} htmlFor={id(p.name)}>
                <Switch id={id(p.name)} checked={value === true} onCheckedChange={(v) => set(p.name, v)} />
              </FieldRow>
            );
          case 'choice':
            if (p.name === 'align') {
              const icons = { left: AlignLeft, center: AlignCenter, right: AlignRight } as const;
              return (
                <FieldRow key={p.name} label={label}>
                  <div className="flex items-center gap-1" role="group" aria-label={label}>
                    {(['left', 'center', 'right'] as const).map((c) => (
                      <Button key={c} size="icon-sm" variant={value === c ? 'secondary' : 'ghost'} aria-label={t(`money.email.choice.${c}`)} aria-pressed={value === c} onClick={() => set(p.name, value === c ? undefined : c)} data-testid={`field-align-${c}`}>
                        <Icon icon={icons[c]} size="sm" />
                      </Button>
                    ))}
                  </div>
                </FieldRow>
              );
            }
            return (
              <FieldRow key={p.name} label={label} htmlFor={id(p.name)}>
                <Select value={typeof value === 'string' ? value : ''} onValueChange={(v) => set(p.name, v)}>
                  <SelectTrigger id={id(p.name)}>
                    <SelectValue placeholder={t('money.email.default')} />
                  </SelectTrigger>
                  <SelectContent>
                    {(p.choices ?? []).map((c) => (
                      <SelectItem key={c} value={c}>
                        {t(`money.email.choice.${c}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
            );
          case 'colour': {
            const theme = p.token ? tokens[p.token] : (ownColour(spec.type, p.name) ?? undefined);
            const own = typeof value === 'string' ? value : null;
            return (
              <FieldRow key={p.name} label={label} htmlFor={id(p.name)}>
                <div className="flex items-center gap-2">
                  <input id={id(p.name)} type="color" value={own ?? theme ?? ''} onChange={(e) => set(p.name, e.target.value)} className="h-control w-12 rounded-md border border-border-strong bg-surface" />
                  {own ? (
                    <>
                      <span className="text-small text-text-muted">{own}</span>
                      <Button size="icon-sm" variant="ghost" aria-label={t('money.email.useTheme')} onClick={() => set(p.name, undefined)}>
                        <Icon icon={X} size="sm" />
                      </Button>
                    </>
                  ) : null}
                </div>
              </FieldRow>
            );
          }
          case 'font': {
            const own = typeof value === 'string' ? value : '';
            const brand = [tokens['font.heading'], tokens['font.body']].filter((f): f is string => typeof f === 'string' && f !== '');
            const offered = [...new Set([...brand, ...MAIL_FONTS, ...(own ? [own] : [])])];
            return (
              <FieldRow key={p.name} label={label} htmlFor={id(p.name)}>
                <Select value={own || DEFAULT_FONT} onValueChange={(v) => set(p.name, v === DEFAULT_FONT ? undefined : v)}>
                  <SelectTrigger id={id(p.name)} data-testid={`field-${p.name}`}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={DEFAULT_FONT}>{t('money.email.fontDefault', { font: firstFont((p.token ? tokens[p.token] : undefined) ?? '') })}</SelectItem>
                    {offered.map((f) => (
                      <SelectItem key={f} value={f}>
                        {brand.includes(f) ? t('money.email.fontBrand', { font: firstFont(f) }) : firstFont(f)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
            );
          }
          case 'image':
            return (
              <FieldRow key={p.name} label={label} htmlFor={id(p.name)}>
                <div className="flex items-center gap-2">
                  <Input id={id(p.name)} type="url" value={typeof value === 'string' ? value : ''} onChange={(e) => set(p.name, e.target.value)} />
                  <Button size="icon-sm" aria-label={t('money.email.chooseImage')} onClick={() => setPicking(p.name)} data-testid={`field-${p.name}-pick`}>
                    <Icon icon={ImagePlus} size="sm" />
                  </Button>
                </div>
              </FieldRow>
            );
          case 'list': {
            if (p.fields && p.fields.length > 0) {
              return <ItemsField key={p.name} label={label} type={spec.type} fields={p.fields} value={value} onChange={(next) => set(p.name, next.length ? next : undefined)} onPick={(field, i) => setPicking(`${p.name}.${i}.${field}`)} />;
            }
            const items = Array.isArray(value) ? (value as { network?: string; url?: string }[]) : [];
            const put = (next: { network?: string; url?: string }[]) => set(p.name, next.length ? next : undefined);
            return (
              <FieldRow key={p.name} label={label}>
                <div className="flex flex-col gap-1">
                  {items.map((item, i) => (
                    <div key={i} className="flex items-center gap-1">
                      <Input aria-label={t('money.email.network', { n: i + 1 })} className="w-28" value={item.network ?? ''} onChange={(e) => put(items.map((x, k) => (k === i ? { ...x, network: e.target.value } : x)))} />
                      <Input aria-label={t('money.email.linkN', { n: i + 1 })} type="url" value={item.url ?? ''} onChange={(e) => put(items.map((x, k) => (k === i ? { ...x, url: e.target.value } : x)))} />
                      <Button size="icon-sm" variant="ghost" aria-label={t('money.email.removeLink', { n: i + 1 })} onClick={() => put(items.filter((_, k) => k !== i))}>
                        <Icon icon={X} size="sm" />
                      </Button>
                    </div>
                  ))}
                  <Button size="sm" variant="ghost" className="self-start" onClick={() => put([...items, { network: '', url: '' }])}>
                    <Icon icon={Plus} size="sm" />
                    {t('money.email.addLink')}
                  </Button>
                </div>
              </FieldRow>
            );
          }
          case 'text':
            if (p.name === 'text') {
              return (
                <FieldRow key={p.name} label={label} htmlFor={id(p.name)}>
                  <div className="flex items-center gap-1">
                    <Input id={id(p.name)} className="flex-1" value={typeof value === 'string' ? value : ''} onChange={(e) => set(p.name, e.target.value)} data-testid={`field-${p.name}`} />
                    <WriteWithAi
                      compact
                      adapter={lineAdapter(fieldById(id(p.name), HTMLInputElement), () => (typeof value === 'string' ? value : ''), (next) => set(p.name, next))}
                      example={t('money.email.writeAiLine')}
                      place={{ kind: spec.type === 'button' ? 'email-button' : 'email-heading' }}
                      testId={`field-${p.name}-write-ai`}
                    />
                  </div>
                </FieldRow>
              );
            }
            return (
              <FieldRow key={p.name} label={label} htmlFor={id(p.name)}>
                <Input id={id(p.name)} type="text" value={typeof value === 'string' ? value : ''} onChange={(e) => set(p.name, e.target.value)} data-testid={`field-${p.name}`} />
              </FieldRow>
            );
          default:
            return (
              <FieldRow key={p.name} label={label} htmlFor={id(p.name)}>
                {p.type === 'url' ? (
                  <LinkField id={id(p.name)} label={label} value={typeof value === 'string' ? value : ''} onChange={(url) => set(p.name, url)} testId={`field-${p.name}`} />
                ) : (
                  <Input id={id(p.name)} type="text" value={typeof value === 'string' ? value : ''} onChange={(e) => set(p.name, e.target.value)} data-testid={`field-${p.name}`} />
                )}
                {spec.type === 'review' && p.name === 'href' ? <OurReviewLink onLink={(url) => set('href', url)} /> : null}
              </FieldRow>
            );
        }
      })}
      <MediaPicker
        open={picking !== null}
        onOpenChange={(open) => (open ? null : setPicking(null))}
        accept="image/*"
        onPick={(files) => {
          const file = files[0];
          const [list, at, field] = (picking ?? '').split('.');
          if (picking && file && at !== undefined && field !== undefined) {
            const items = Array.isArray(props[list ?? '']) ? (props[list ?? ''] as Record<string, unknown>[]) : [];
            set(list ?? '', items.map((x, k) => (k === Number(at) ? { ...x, [field]: file.url } : x)));
          } else if (picking && file) set(picking, file.url);
          setPicking(null);
        }}
      />
    </div>
  );
}
