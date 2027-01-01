// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Icon, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Textarea, cn } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { Bot, Check, Headset, ImagePlus, MessageCircle, MessageCircleMore, MessageSquare, MessagesSquare, Smile } from 'lucide-react';
import { useState, type CSSProperties, type ReactNode } from 'react';
import { Field } from '../../ai/common.tsx';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import { useCustomerWords } from '../../i18n/customer-words.ts';
import { useOfficeHours } from '../../automation/calendars/office-hours.tsx';
import { windowsFor } from '../../automation/calendars/opening-hours.ts';
import type { MessageKey } from '../../i18n/translator.ts';
import { PurposeSelect } from '../../shared/purpose-select.tsx';
import { OpenTimes } from '../../shared/open-times.tsx';
import { ZonePicker } from '../../shared/zone-picker.tsx';
import { Colour, Count, Optional, Picture, RadioCards, Section, SwitchRow, Tiles, Words, lines, modeOf, type Ask, type Design, type OfficeHours, type Ui, type Widget } from './chat-parts.tsx';
import { AGENTS, ListedPicker, useListed } from '../../shared/listed-picker.tsx';
import { useWholeList } from '../../shared/pages.tsx';
import { LinkField } from '../../shared/link-field.tsx';

const ASKS: readonly Ask[] = ['name', 'phone', 'email'];
const DAYS = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'] as const;
type Day = (typeof DAYS)[number];
const NONE = 'none';
const MINUTES = [2, 5, 10, 15, 30, 60] as const;
const OFFERED = ['live', 'sms-email', 'whatsapp', 'facebook', 'instagram'] as const;

function Choice({ ui, name, values }: { ui: Ui; name: 'theme' | 'font' | 'launcherIcon' | 'launcherShape' | 'launcherSize' | 'panelSize' | 'corners' | 'trigger'; values: readonly string[] }) {
  const { t } = useApp();
  const id = `widget-${name}`;
  return (
    <Field label={t(`sites.widgets.design.${name}` as MessageKey)} htmlFor={id}>
      <Select value={ui.draft.design[name]} onValueChange={(value) => ui.setDesign({ [name]: value })}>
        <SelectTrigger id={id} data-testid={id}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {values.map((value) => (
            <SelectItem key={value} value={value}>
              {t(`sites.widgets.${name}.${value}` as MessageKey)}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </Field>
  );
}

function Group({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-2">
      <span className="text-small-medium text-text-secondary">{label}</span>
      {children}
    </div>
  );
}

function MinutesChoice({ id, label, value, onChange }: { id: string; label: string; value: number | null; onChange: (next: number | null) => void }) {
  const { t, format } = useApp();
  return (
    <Field label={label} htmlFor={id}>
      <Select value={value === null ? NONE : String(value)} onValueChange={(next) => onChange(next === NONE ? null : Number(next))}>
        <SelectTrigger id={id} data-testid={id}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value={NONE}>{t('sites.chat.window.never')}</SelectItem>
          {[...new Set([...MINUTES, ...(value === null ? [] : [value])])]
            .sort((a, b) => a - b)
            .map((m) => (
              <SelectItem key={m} value={String(m)}>
                {t('sites.chat.insights.minutes', { count: format.number(m) })}
              </SelectItem>
            ))}
        </SelectContent>
      </Select>
    </Field>
  );
}

function ThemePicture({ colour }: { colour: string | null }) {
  return (
    <span className="flex h-14 w-16 flex-col overflow-hidden rounded-sm border border-border bg-surface" style={{ '--tile': colour ?? 'transparent' } as CSSProperties} aria-hidden="true">
      <span className={cn('h-3 shrink-0', colour === null ? 'bg-chip' : 'bg-(--tile)')} />
      <span className="mx-1 mt-1 h-1.5 w-8 rounded-full bg-chip" />
      <span className={cn('ms-auto me-1 mt-1 h-1.5 w-6 rounded-full', colour === null ? 'bg-chip' : 'bg-(--tile)')} />
      <span className="mx-1 mt-1 h-1.5 w-9 rounded-full bg-chip" />
    </span>
  );
}

function SpotPicture({ cell }: { cell: number }) {
  return (
    <span className="grid grid-cols-3 gap-0.5" aria-hidden="true">
      {Array.from({ length: 9 }, (_, i) => (
        <span key={i} className={cn('size-3 rounded-2xs border', i === cell ? 'border-accent bg-accent' : 'border-border-strong')} />
      ))}
    </span>
  );
}

const SPOTS = [
  { value: 'bottom-right', position: 'right', vertical: 'bottom', cell: 8 },
  { value: 'top-left', position: 'left', vertical: 'top', cell: 0 },
  { value: 'bottom-left', position: 'left', vertical: 'bottom', cell: 6 },
  { value: 'middle-left', position: 'left', vertical: 'middle', cell: 3 },
  { value: 'top-right', position: 'right', vertical: 'top', cell: 2 },
  { value: 'middle-right', position: 'right', vertical: 'middle', cell: 5 },
] as const;

export function StyleTab({ ui, widget }: { ui: Ui; widget: Widget }) {
  const { t } = useApp();
  const forCustomers = useCustomerWords();
  const d = ui.draft.design;
  const custom = d.palette === 'custom';
  const presets: Readonly<Record<string, string>> = widget.palettes;
  const spot = SPOTS.find((s) => s.position === d.position && s.vertical === d.vertical)?.value ?? 'bottom-right';
  const icons = [
    { value: 'chat', label: t('sites.chat.style.icon.chat'), picture: <Icon icon={MessageCircle} size="md" /> },
    { value: 'bubbles', label: t('sites.chat.style.icon.bubbles'), picture: <Icon icon={MessagesSquare} size="md" /> },
    { value: 'square', label: t('sites.chat.style.icon.square'), picture: <Icon icon={MessageSquare} size="md" /> },
    { value: 'dots', label: t('sites.chat.style.icon.dots'), picture: <Icon icon={MessageCircleMore} size="md" /> },
    { value: 'headset', label: t('sites.chat.style.icon.headset'), picture: <Icon icon={Headset} size="md" /> },
    { value: 'custom', label: t('sites.chat.style.icon.custom'), picture: <Icon icon={ImagePlus} size="md" /> },
  ] as const;
  const iconValue = (icons as readonly { value: string }[]).some((i) => i.value === d.launcherIcon) ? (d.launcherIcon as (typeof icons)[number]['value']) : 'chat';
  return (
    <>
      <div className="border-b border-border py-4">
        <Group label={t('sites.chat.style.placement')}>
          <RadioCards
            label={t('sites.chat.style.placement')}
            value={d.placement}
            onChange={(placement) => ui.setDesign({ placement })}
            options={[
              { value: 'sticky', title: t('sites.chat.style.sticky') },
              { value: 'inline', title: t('sites.chat.style.inline') },
            ]}
            testId="widget-placement"
          />
        </Group>
      </div>
      {widget.type !== 'live' && widget.type !== 'sms-email' ? <ChannelsSection ui={ui} widget={widget} /> : null}
      <Section title={t('sites.chat.style.appearances')} open testId="section-appearances">
        <SwitchRow checked={d.promptOn} onChange={(promptOn) => ui.setDesign({ promptOn })} label={t('sites.chat.style.prompt')} testId="widget-promptOn" />
        {d.promptOn ? (
          <Tiles
            label={t('sites.chat.style.promptStyle')}
            size="lg"
            value={d.promptStyle}
            onChange={(promptStyle) => ui.setDesign({ promptStyle })}
            options={[
              { value: 'avatar', label: t('sites.chat.style.promptAvatar'), picture: <PromptPicture avatar /> },
              { value: 'plain', label: t('sites.chat.style.promptPlain'), picture: <PromptPicture avatar={false} /> },
            ]}
            testId="widget-promptStyle"
          />
        ) : null}
        <Group label={t('sites.chat.style.icon')}>
          <Tiles label={t('sites.chat.style.icon')} value={iconValue} onChange={(launcherIcon) => ui.setDesign({ launcherIcon })} options={icons} testId="widget-launcherIcon" />
        </Group>
        {d.launcherIcon === 'custom' ? <Picture ui={ui} name="iconUrl" label={t('sites.chat.style.iconUrl')} /> : null}
        <Group label={t('sites.chat.style.theme')}>
          <Tiles
            label={t('sites.chat.style.theme')}
            size="lg"
            value={d.palette}
            onChange={(palette) => (palette === 'custom' ? ui.setDesign({ palette }) : ui.set({ color: presets[palette] ?? ui.draft.color, design: { ...d, palette } }))}
            options={[
              ...(['blue', 'teal', 'tan', 'golden', 'lavender'] as const).map((p) => ({ value: p, label: t(`sites.chat.style.palette.${p}`), picture: <ThemePicture colour={presets[p] ?? null} /> })),
              { value: 'custom' as const, label: t('sites.chat.style.palette.custom'), picture: <ThemePicture colour={null} /> },
            ]}
            testId="widget-palette"
          />
        </Group>
        <Colour id="widget-color" label={t('sites.widgets.color')} value={ui.draft.color} hint={t('sites.widgets.colorDefault')} error={ui.problem('color')} onChange={(color) => ui.set({ color, design: { ...d, palette: 'custom' } })} />
        {custom ? (
          <>
            <Colour id="widget-headerColor" label={t('sites.widgets.design.headerColor')} value={d.headerColor ?? ''} hint={t('sites.widgets.sameColour')} error={ui.problem('design.headerColor')} onChange={(v) => ui.setDesign({ headerColor: v.trim() || null })} />
            <Colour id="widget-replyColor" label={t('sites.widgets.design.replyColor')} value={d.replyColor ?? ''} hint={t('sites.widgets.themeColour')} error={ui.problem('design.replyColor')} onChange={(v) => ui.setDesign({ replyColor: v.trim() || null })} />
          </>
        ) : null}
        <Optional ui={ui} name="prompt" label={t('sites.chat.style.welcome')} long />
        <SwitchRow
          checked={d.returningPrompt !== null}
          onChange={(on) => ui.setDesign({ returningPrompt: on ? forCustomers('sites.chat.style.returningDefault') : null })}
          label={t('sites.chat.style.returning')}
          testId="widget-returning"
        />
        {d.returningPrompt !== null ? <Optional ui={ui} name="returningPrompt" label={t('sites.chat.style.returningWords')} hint={t('sites.chat.style.returningHint')} long /> : null}
      </Section>
      <Section title={t('sites.chat.style.customization')} testId="section-customization">
        <SwitchRow checked={d.avatarOn} onChange={(avatarOn) => ui.setDesign({ avatarOn })} label={t('sites.chat.style.avatar')} testId="widget-avatarOn" />
        {d.avatarOn ? (
          <>
            <Picture ui={ui} name="avatarUrl" label={t('sites.widgets.design.avatarUrl')} />
            <Words ui={ui} name="avatarAlt" label={t('sites.chat.style.avatarAlt')} />
          </>
        ) : null}
        <Group label={t('sites.chat.style.position')}>
          <Tiles
            label={t('sites.chat.style.position')}
            size="lg"
            value={spot}
            onChange={(next) => {
              const found = SPOTS.find((s) => s.value === next);
              if (found) ui.setDesign({ position: found.position, vertical: found.vertical });
            }}
            options={SPOTS.map((s) => ({ value: s.value, label: t(`sites.chat.style.spot.${s.value}`), picture: <SpotPicture cell={s.cell} /> }))}
            testId="widget-spot"
          />
        </Group>
        <Group label={t('sites.chat.style.dimension')}>
          <div role="radiogroup" aria-label={t('sites.chat.style.dimension')} className="flex gap-4">
            {(['auto', 'custom'] as const).map((value) => (
              <label key={value} className="flex items-center gap-1.5 text-body text-text">
                <input type="radio" name="widget-dimension" checked={d.dimension === value} onChange={() => ui.setDesign({ dimension: value })} className="accent-accent" data-testid={`widget-dimension-${value}`} />
                {t(`sites.chat.style.dimension.${value}`)}
              </label>
            ))}
          </div>
        </Group>
        {d.dimension === 'custom' ? (
          <div className="flex gap-3">
            <Count ui={ui} name="width" label={t('sites.chat.style.width')} min={200} max={1200} />
            <Count ui={ui} name="height" label={t('sites.chat.style.height')} min={200} max={1200} />
          </div>
        ) : null}
      </Section>
      <Section title={t('sites.chat.style.more')} testId="section-more-looks">
        <Choice ui={ui} name="theme" values={['light', 'dark', 'auto']} />
        <Choice ui={ui} name="font" values={['system', 'page', 'serif', 'rounded', 'mono']} />
        <Choice ui={ui} name="launcherIcon" values={['chat', 'bubbles', 'square', 'dots', 'headset', 'message', 'help', 'avatar', 'custom']} />
        <Choice ui={ui} name="launcherShape" values={['circle', 'rounded', 'square']} />
        <Choice ui={ui} name="launcherSize" values={['small', 'medium', 'large']} />
        <Optional ui={ui} name="launcherText" label={t('sites.widgets.design.launcherText')} hint={t('sites.widgets.launcherTextHint')} />
        {d.dimension === 'auto' ? <Choice ui={ui} name="panelSize" values={['compact', 'standard', 'large']} /> : null}
        <Choice ui={ui} name="corners" values={['square', 'soft', 'round']} />
        <Picture ui={ui} name="logoUrl" label={t('sites.widgets.design.logoUrl')} />
        <Optional ui={ui} name="subtitle" label={t('sites.widgets.design.subtitle')} />
        <div className="flex gap-3">
          <Count ui={ui} name="offsetX" label={t('sites.widgets.design.offsetX')} min={0} max={200} />
          <Count ui={ui} name="offsetY" label={t('sites.widgets.design.offsetY')} min={0} max={200} />
        </div>
        <Optional ui={ui} name="customCss" label={t('sites.widgets.design.customCss')} long mono />
      </Section>
      <WhereAndWhen ui={ui} />
    </>
  );
}

function PromptPicture({ avatar }: { avatar: boolean }) {
  return (
    <span className="flex w-16 flex-col items-end gap-1" aria-hidden="true">
      <span className="flex w-full items-center gap-1 rounded-sm bg-accent-soft p-1">
        {avatar ? <span className="size-2.5 shrink-0 rounded-full bg-accent" /> : null}
        <span className="h-1.5 flex-1 rounded-full bg-accent" />
      </span>
      <span className="size-3 rounded-full bg-accent" />
    </span>
  );
}

function ChannelsSection({ ui, widget }: { ui: Ui; widget: Widget }) {
  const { t } = useApp();
  const { subAccountId = '' } = useParams({ strict: false });
  const accounts = useToolQuery('channel-accounts.list', {});
  const d = ui.draft.design;
  const ch = ui.draft.channels;
  const of = (channel: 'whatsapp' | 'facebook' | 'instagram') => (accounts.data?.channelAccounts ?? []).filter((a) => a.channel === channel && a.status !== 'disconnected');
  const shown = (['whatsapp', 'facebook', 'instagram'] as const).filter((c) => widget.type === c || (widget.type === 'all-in-one' && d.channelsOffered.includes(c)));
  return (
    <Section title={t('sites.chat.channels.title')} open testId="section-channels">
      {widget.type === 'all-in-one' ? (
        <Group label={t('sites.chat.channels.offered')}>
          {OFFERED.map((channel) => (
            <label key={channel} className="flex items-center gap-2 text-body text-text">
              <Checkbox
                checked={d.channelsOffered.includes(channel)}
                onCheckedChange={(on) => {
                  const next = on === true ? [...d.channelsOffered.filter((c) => c !== channel), channel] : d.channelsOffered.filter((c) => c !== channel);
                  if (next.length > 0) ui.setDesign({ channelsOffered: OFFERED.filter((c) => next.includes(c)) });
                }}
                data-testid={`widget-offered-${channel}`}
              />
              {t(`sites.chat.type.${channel === 'sms-email' ? 'sms-email' : channel}` as MessageKey)}
            </label>
          ))}
        </Group>
      ) : null}
      {shown.map((channel) => {
        const listed = of(channel);
        return (
          <div key={channel} className="flex flex-col gap-2">
            <Field label={t(`sites.chat.channels.${channel}`)} htmlFor={`widget-channel-${channel}`} error={ui.problem(`channels.${channel}`)}>
              {listed.length === 0 ? (
                <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'channels' }} className="text-small text-accent hover:underline">
                  {t(`sites.chat.chooser.connect.${channel}`)}
                </Link>
              ) : (
                <Select value={ch[channel] ?? NONE} onValueChange={(value) => ui.set({ channels: { ...ch, [channel]: value === NONE ? null : value } })}>
                  <SelectTrigger id={`widget-channel-${channel}`} data-testid={`widget-channel-${channel}`}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {widget.type === channel ? null : <SelectItem value={NONE}>{t('sites.chat.channels.none')}</SelectItem>}
                    {listed.map((a) => (
                      <SelectItem key={a.id} value={a.id}>
                        {a.displayName ?? a.name}
                        {a.address ? ` (${a.address})` : ''}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              )}
            </Field>
            {widget.type === channel && widget.links[channel] === null && ch[channel] === widget.channels[channel] && (channel !== 'facebook' || ch.facebookPage === widget.channels.facebookPage) ? (
              <Notice tone="warning" title={t(`sites.chat.channels.noLink.${channel}`)} />
            ) : null}
            {channel === 'facebook' ? (
              <Field label={t('sites.chat.channels.facebookPage')} htmlFor="widget-facebookPage" hint={t('sites.chat.channels.facebookPageHint')} error={ui.problem('channels.facebookPage')}>
                <Input id="widget-facebookPage" value={ch.facebookPage ?? ''} onChange={(e) => ui.set({ channels: { ...ch, facebookPage: e.target.value.trim() || null } })} data-testid="widget-facebookPage" />
              </Field>
            ) : null}
          </div>
        );
      })}
    </Section>
  );
}

function WhereAndWhen({ ui }: { ui: Ui }) {
  const { t } = useApp();
  const d = ui.draft.design;
  const [shownPages, setShownPages] = useState(d.pagesShown.join('\n'));
  const [hiddenPages, setHiddenPages] = useState(d.pagesHidden.join('\n'));
  const sites = useWholeList('sites.projects.list', 'projects', {});
  const pages = sites.rows.filter((p) => p.type === 'website' || p.type === 'funnel' || p.type === 'store' || p.type === 'blog' || p.type === 'webinar');
  const toggleDevice = (device: Design['devices'][number], on: boolean) => ui.setDesign({ devices: on ? [...d.devices.filter((x) => x !== device), device] : d.devices.filter((x) => x !== device) });
  const toggleProject = (id: string, on: boolean) => ui.set({ projectIds: on ? [...ui.draft.projectIds.filter((x) => x !== id), id] : ui.draft.projectIds.filter((x) => x !== id) });
  return (
    <Section title={t('sites.chat.style.where')} testId="section-where">
      <Field label={t('sites.widgets.websites')} htmlFor="widget-hosts" hint={t('sites.widgets.websitesHint')} error={ui.problem('allowedHosts')}>
        <Input id="widget-hosts" className="font-mono" value={ui.draft.allowedHosts} onChange={(e) => ui.set({ allowedHosts: e.target.value })} data-testid="widget-hosts" />
      </Field>
      <Group label={t('sites.widgets.projects')}>
        <div className="flex max-h-40 flex-col gap-1 overflow-y-auto">
          {pages.length === 0 ? <span className="text-small text-text-muted">{t('sites.widgets.noProjects')}</span> : null}
          {pages.map((p) => (
            <label key={p.id} className="flex items-center gap-2 text-body">
              <Checkbox checked={ui.draft.projectIds.includes(p.id)} onCheckedChange={(on) => toggleProject(p.id, on === true)} />
              <span className="truncate">{p.name}</span>
            </label>
          ))}
        </div>
      </Group>
      <Field label={t('sites.widgets.design.pagesShown')} htmlFor="widget-pagesShown" hint={t('sites.widgets.pagesShownHint')} error={ui.problem('design.pagesShown')}>
        <Textarea
          id="widget-pagesShown"
          rows={2}
          className="font-mono text-mono-small"
          value={shownPages}
          onChange={(e) => {
            setShownPages(e.target.value);
            ui.setDesign({ pagesShown: lines(e.target.value) });
          }}
          data-testid="widget-pagesShown"
        />
      </Field>
      <Field label={t('sites.widgets.design.pagesHidden')} htmlFor="widget-pagesHidden" hint={t('sites.widgets.pagesHiddenHint')} error={ui.problem('design.pagesHidden')}>
        <Textarea
          id="widget-pagesHidden"
          rows={2}
          className="font-mono text-mono-small"
          value={hiddenPages}
          onChange={(e) => {
            setHiddenPages(e.target.value);
            ui.setDesign({ pagesHidden: lines(e.target.value) });
          }}
          data-testid="widget-pagesHidden"
        />
      </Field>
      <Group label={t('sites.widgets.design.devices')}>
        <div className="flex flex-wrap gap-4">
          {(['desktop', 'mobile'] as const).map((device) => (
            <label key={device} className="flex items-center gap-2 text-body text-text">
              <Checkbox checked={d.devices.includes(device)} onCheckedChange={(on) => toggleDevice(device, on === true)} data-testid={`widget-device-${device}`} />
              {t(`sites.widgets.device.${device}`)}
            </label>
          ))}
        </div>
        {ui.problem('design.devices') ? <p className="text-small text-danger">{ui.problem('design.devices')}</p> : null}
      </Group>
      <Choice ui={ui} name="trigger" values={['load', 'delay', 'scroll', 'exit']} />
      {d.trigger === 'delay' || d.trigger === 'exit' ? <Count ui={ui} name="triggerSeconds" label={t(d.trigger === 'exit' ? 'sites.widgets.exitSeconds' : 'sites.widgets.design.triggerSeconds')} min={0} max={600} /> : null}
      {d.trigger === 'scroll' ? <Count ui={ui} name="triggerPercent" label={t('sites.widgets.design.triggerPercent')} min={1} max={100} /> : null}
      <Count ui={ui} name="promptDelaySeconds" label={t('sites.widgets.design.promptDelaySeconds')} min={0} max={600} />
      <label className="flex flex-wrap items-center gap-2 text-body text-text">
        <Switch checked={d.autoOpenSeconds !== null} onCheckedChange={(on) => ui.setDesign({ autoOpenSeconds: on ? 10 : null })} data-testid="widget-autoOpen" />
        {t('sites.widgets.autoOpen')}
        {d.autoOpenSeconds !== null ? (
          <Input
            type="number"
            min={0}
            max={600}
            aria-label={t('sites.widgets.autoOpenSeconds')}
            className="w-24 font-mono text-mono"
            value={d.autoOpenSeconds}
            onChange={(e) => ui.setDesign({ autoOpenSeconds: Math.min(600, Math.max(0, Math.round(Number(e.target.value) || 0))) })}
            data-testid="widget-autoOpenSeconds"
          />
        ) : null}
      </label>
      <SwitchRow checked={d.oncePerVisitor} onChange={(oncePerVisitor) => ui.setDesign({ oncePerVisitor })} label={t('sites.widgets.design.oncePerVisitor')} testId="widget-oncePerVisitor" />
    </Section>
  );
}

export function WindowTab({ ui }: { ui: Ui }) {
  const { t } = useApp();
  const forCustomers = useCustomerWords();
  const d = ui.draft.design;
  const [replies, setReplies] = useState(d.quickReplies.join('\n'));
  const toggleAsk = (field: Ask, on: boolean) => ui.set({ preChat: on ? ASKS.filter((f) => f === field || ui.draft.preChat.includes(f)) : ui.draft.preChat.filter((f) => f !== field) });
  const toggleRequired = (field: Ask, required: boolean) => ui.setDesign({ optionalFields: required ? d.optionalFields.filter((f) => f !== field) : [...d.optionalFields.filter((f) => f !== field), field] });
  const compliance = d.legalText !== null || d.consent !== null;
  return (
    <>
      <Section title={t('sites.chat.window.titleIntro')} open testId="section-title">
        <Words ui={ui} name="title" label={t('sites.chat.window.windowTitle')} />
        <Field label={t('sites.chat.window.introMessage')} htmlFor="widget-greeting" error={ui.problem('greeting')}>
          <Textarea id="widget-greeting" rows={3} value={ui.draft.greeting} onChange={(e) => ui.set({ greeting: e.target.value })} data-testid="widget-greeting" />
        </Field>
        <Group label={t('sites.chat.window.formFields')}>
          <div className="flex flex-wrap gap-4">
            {ASKS.map((field) => (
              <label key={field} className="flex items-center gap-2 text-body text-text">
                <Checkbox checked={ui.draft.preChat.includes(field)} onCheckedChange={(on) => toggleAsk(field, on === true)} data-testid={`widget-ask-${field}`} />
                {t(`sites.widgets.ask.${field}`)}
              </label>
            ))}
          </div>
        </Group>
        {ui.draft.preChat.length > 0 ? (
          <Group label={t('sites.chat.window.mandatory')}>
            <div className="flex flex-wrap gap-4">
              {ui.draft.preChat.map((field) => (
                <label key={field} className="flex items-center gap-2 text-body text-text">
                  <Checkbox checked={!d.optionalFields.includes(field)} onCheckedChange={(on) => toggleRequired(field, on === true)} data-testid={`widget-required-${field}`} />
                  {t(`sites.widgets.ask.${field}`)}
                </label>
              ))}
            </div>
          </Group>
        ) : null}
        <Words ui={ui} name="startLabel" label={t('sites.chat.window.buttonText')} />
        <SwitchRow checked={d.redirectOn} onChange={(redirectOn) => ui.setDesign({ redirectOn })} label={t('sites.chat.window.redirect')} testId="widget-redirectOn" />
        {d.redirectOn ? (
          <>
            <Words ui={ui} name="redirectText" label={t('sites.chat.window.redirectText')} />
            <Words ui={ui} name="redirectLabel" label={t('sites.chat.window.redirectLabel')} />
            <Field label={t('sites.chat.window.redirectUrl')} htmlFor="widget-redirectUrl" error={ui.problem('design.redirectUrl')}>
              <LinkField id="widget-redirectUrl" label={t('sites.chat.window.redirectUrl')} value={ui.draft.design.redirectUrl ?? ''} onChange={(url) => ui.setDesign({ redirectUrl: url.trim() || null })} testId="widget-redirectUrl" />
            </Field>
          </>
        ) : null}
      </Section>
      <Section title={t('sites.chat.window.buttons')} testId="section-buttons">
        <Field label={t('sites.widgets.design.quickReplies')} htmlFor="widget-quickReplies" hint={t('sites.widgets.quickRepliesHint')} error={ui.problem('design.quickReplies')}>
          <Textarea
            id="widget-quickReplies"
            rows={3}
            value={replies}
            onChange={(e) => {
              setReplies(e.target.value);
              ui.setDesign({ quickReplies: lines(e.target.value) });
            }}
            data-testid="widget-quickReplies"
          />
        </Field>
        <WorkflowsLink />
      </Section>
      <Section title={t('sites.chat.window.assigned')} testId="section-assigned">
        <Optional ui={ui} name="liveMessage" label={t('sites.chat.window.liveMessage')} hint={t('sites.chat.window.liveMessageHint')} long />
        <SwitchRow checked={d.contactForm} onChange={(contactForm) => ui.setDesign({ contactForm })} label={t('sites.chat.window.contactForm')} testId="widget-contactForm" />
        {d.contactForm ? <Words ui={ui} name="formIntro" label={t('sites.chat.window.formMessage')} long /> : null}
        <SwitchRow checked={d.liveWelcome !== null} onChange={(on) => ui.setDesign({ liveWelcome: on ? forCustomers('sites.chat.window.liveWelcomeDefault') : null })} label={t('sites.chat.window.liveWelcome')} testId="widget-liveWelcomeOn" />
        {d.liveWelcome !== null ? <Optional ui={ui} name="liveWelcome" label={t('sites.chat.window.liveWelcomeWords')} long /> : null}
        <MinutesChoice id="widget-idleMinutes" label={t('sites.chat.window.idleMinutes')} value={d.idleMinutes} onChange={(idleMinutes) => ui.setDesign({ idleMinutes })} />
        {d.idleMinutes !== null ? <Words ui={ui} name="idleMessage" label={t('sites.chat.window.idleMessage')} long /> : null}
      </Section>
      <Section title={t('sites.chat.window.closed')} testId="section-closed">
        <MinutesChoice id="widget-closeMinutes" label={t('sites.chat.window.closeMinutes')} value={d.closeMinutes} onChange={(closeMinutes) => ui.setDesign({ closeMinutes })} />
        {d.closeMinutes !== null ? <Words ui={ui} name="closedMessage" label={t('sites.chat.window.closedMessage')} long /> : null}
      </Section>
      <Section title={t('sites.chat.window.hours')} testId="section-hours">
        <Hours ui={ui} />
        {ui.draft.officeHours !== null ? (
          <>
            <Field label={t('sites.widgets.away')} htmlFor="widget-away">
              <Textarea id="widget-away" rows={2} value={ui.draft.awayMessage} onChange={(e) => ui.set({ awayMessage: e.target.value })} data-testid="widget-away" />
            </Field>
            <Words ui={ui} name="awayStatus" label={t('sites.widgets.design.awayStatus')} />
            <SwitchRow checked={d.hideWhenAway} onChange={(hideWhenAway) => ui.setDesign({ hideWhenAway })} label={t('sites.widgets.design.hideWhenAway')} testId="widget-hideWhenAway" />
          </>
        ) : null}
      </Section>
      <Section title={t('sites.chat.window.additional')} testId="section-additional">
        <SwitchRow checked={d.sound} onChange={(sound) => ui.setDesign({ sound })} label={t('sites.chat.window.sound')} testId="widget-sound" />
        <SwitchRow checked={d.voiceNotes} onChange={(voiceNotes) => ui.setDesign({ voiceNotes })} label={t('sites.chat.window.voiceNotes')} testId="widget-voiceNotes" />
        <SwitchRow checked={d.attachments} onChange={(attachments) => ui.setDesign({ attachments })} label={t('sites.chat.window.attachments')} testId="widget-attachments" />
        <SwitchRow checked={d.loadOnInteraction} onChange={(loadOnInteraction) => ui.setDesign({ loadOnInteraction })} label={t('sites.chat.window.loadOnInteraction')} testId="widget-loadOnInteraction" />
        <SwitchRow checked={d.poweredBy} onChange={(poweredBy) => ui.setDesign(poweredBy || d.brandingUrl !== null ? { poweredBy } : { poweredBy, brandingOn: false })} label={t('sites.chat.window.poweredBy')} testId="widget-poweredBy" />
        {d.poweredBy ? <SwitchRow checked={d.brandingOn} onChange={(brandingOn) => ui.setDesign({ brandingOn })} label={t('sites.chat.window.branding')} testId="widget-brandingOn" /> : null}
        {d.poweredBy && d.brandingOn ? (
          <>
            <Words ui={ui} name="brandingTitle" label={t('sites.chat.window.brandingTitle')} />
            <Optional ui={ui} name="brandingName" label={t('sites.chat.window.brandingName')} />
            <UrlField ui={ui} name="brandingUrl" label={t('sites.chat.window.brandingUrl')} />
          </>
        ) : null}
        <SwitchRow
          checked={compliance}
          onChange={(on) => ui.setDesign(on ? { legalText: forCustomers('sites.chat.window.noticeDefault') } : { legalText: null, consent: null })}
          label={t('sites.chat.window.compliance')}
          testId="widget-compliance"
        />
        {compliance ? <Compliance ui={ui} /> : null}
      </Section>
      <Section title={t('sites.chat.window.spam')} testId="section-spam">
        <SwitchRow checked={ui.draft.spam} onChange={(spam) => ui.set({ spam })} label={t('sites.chat.window.spamOn')} hint={t('sites.chat.window.spamHint')} testId="widget-spam" />
        {ui.draft.spam ? (
          <Group label={t('sites.chat.window.spamWhen')}>
            <div role="radiogroup" aria-label={t('sites.chat.window.spamWhen')} className="flex flex-col gap-2">
              {(['tag', 'tag-dnd-sms', 'tag-dnd-email', 'tag-dnd-both'] as const).map((action) => (
                <label key={action} className="flex items-center gap-2 text-body text-text">
                  <input type="radio" name="widget-spam-action" checked={ui.draft.spamAction === action} onChange={() => ui.set({ spamAction: action })} className="accent-accent" data-testid={`widget-spam-${action}`} />
                  {t(`sites.chat.window.spamAction.${action}`)}
                </label>
              ))}
            </div>
          </Group>
        ) : null}
      </Section>
    </>
  );
}

function UrlField({ ui, name, label }: { ui: Ui; name: 'brandingUrl'; label: string }) {
  const { t } = useApp();
  const id = `widget-${name}`;
  const held = ui.draft.design[name] ?? '';
  const shown = held.replace(/^https:\/\//, '');
  return (
    <Field label={label} htmlFor={id} error={ui.problem(`design.${name}`)}>
      <div className="flex items-stretch">
        <span className="flex items-center rounded-s-md border border-e-0 border-border bg-surface-subtle px-2 font-mono text-mono-small text-text-muted" aria-hidden="true">
          {t('sites.chat.window.https')}
        </span>
        <Input id={id} className="rounded-s-none" value={shown} onChange={(e) => ui.setDesign({ [name]: e.target.value.trim() === '' ? null : /^[a-z][a-z0-9+.-]*:\/\//i.test(e.target.value.trim()) ? e.target.value.trim() : `https://${e.target.value.trim()}` })} data-testid={id} />
      </div>
    </Field>
  );
}

function WorkflowsLink() {
  const { t } = useApp();
  const { subAccountId = '' } = useParams({ strict: false });
  return (
    <Link to="/s/$subAccountId/automation" params={{ subAccountId }} className="text-small text-accent hover:underline" data-testid="widget-buttons-workflows">
      {t('sites.chat.window.buttonsLink')}
    </Link>
  );
}

function Compliance({ ui }: { ui: Ui }) {
  const { t } = useApp();
  const forCustomers = useCustomerWords();
  const d = ui.draft.design;
  const box = d.consent;
  const setBox = (patch: Partial<NonNullable<Design['consent']>>) => (box ? ui.setDesign({ consent: { ...box, ...patch } }) : undefined);
  return (
    <div className="flex flex-col gap-3 ps-6">
      <SwitchRow checked={d.legalText !== null} onChange={(on) => ui.setDesign({ legalText: on ? forCustomers('sites.chat.window.noticeDefault') : null })} label={t('sites.chat.window.notice')} testId="widget-legalOn" />
      {d.legalText !== null ? <Optional ui={ui} name="legalText" label={t('sites.chat.window.noticeText')} hint={t('sites.widgets.legalHint')} long /> : null}
      <SwitchRow
        checked={box !== null}
        onChange={(on) => ui.setDesign({ consent: on ? { wording: '', channel: ui.draft.preChat.includes('email') && !ui.draft.preChat.includes('phone') ? 'email' : 'sms', purpose: 'marketing', required: false, ticked: false } : null })}
        label={t('sites.chat.window.consentBox')}
        testId="widget-consent"
      />
      {box ? (
        <>
          <Field label={t('sites.chat.window.consentLabel')} htmlFor="widget-consent-wording" hint={t('sites.widgets.consent.wordingHint')} error={ui.problem('design.consent.wording') ?? ui.problem('consent')}>
            <Textarea id="widget-consent-wording" rows={3} value={box.wording} onChange={(e) => setBox({ wording: e.target.value })} data-testid="widget-consent-wording" />
          </Field>
          <Field label={t('sites.widgets.consent.channel')} htmlFor="widget-consent-channel">
            <Select value={box.channel} onValueChange={(value) => setBox({ channel: value === 'email' ? 'email' : 'sms' })}>
              <SelectTrigger id="widget-consent-channel" data-testid="widget-consent-channel">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="sms">{t('sites.widgets.consent.sms')}</SelectItem>
                <SelectItem value="email">{t('sites.widgets.consent.email')}</SelectItem>
              </SelectContent>
            </Select>
          </Field>
          <Field label={t('sites.widgets.consent.purpose')} htmlFor="widget-consent-purpose" error={ui.problem('design.consent.purpose')}>
            <PurposeSelect id="widget-consent-purpose" value={box.purpose} onChange={(purpose) => setBox({ purpose })} />
          </Field>
          <SwitchRow checked={box.required} onChange={(required) => setBox({ required })} label={t('sites.chat.window.consentRequired')} testId="widget-consent-required" />
          <SwitchRow checked={box.ticked} onChange={(ticked) => setBox({ ticked })} label={t('sites.chat.window.consentTicked')} testId="widget-consent-ticked" />
          {box.required ? <Words ui={ui} name="consentNeeded" label={t('sites.widgets.design.consentNeeded')} /> : null}
        </>
      ) : null}
    </div>
  );
}

function Hours({ ui }: { ui: Ui }) {
  const { t } = useApp();
  const office = useOfficeHours();
  const hours = ui.draft.officeHours;
  const setHours = (officeHours: OfficeHours | null) => ui.set({ officeHours });
  const windowsOf = (day: Day) => hours?.weekly.find((w) => w.day === day)?.windows ?? [];
  const setDay = (day: Day, windows: OfficeHours['weekly'][number]['windows']) => {
    if (!hours) return;
    setHours({ ...hours, weekly: DAYS.flatMap((x) => ((x === day ? windows : windowsOf(x)).length ? [{ day: x, windows: x === day ? windows : windowsOf(x) }] : [])) });
  };
  return (
    <>
      <SwitchRow
        checked={hours !== null}
        onChange={(on) => (on ? office.take(setHours) : setHours(null))}
        label={t('sites.chat.window.hoursOn')}
        testId="widget-hours"
      />
      {office.question}
      {hours ? (
        <>
          <Field label={t('ai.agent.hours.timeZone')} htmlFor="widget-zone" error={ui.problem('officeHours.timeZone')}>
            <ZonePicker id="widget-zone" value={hours.timeZone} onChange={(timeZone) => setHours({ ...hours, timeZone })} label={t('ai.agent.hours.timeZone')} testId="widget-zone" />
          </Field>
          <ul className="flex flex-col gap-1.5">
            {DAYS.map((day) => {
              const windows = windowsOf(day);
              return (
                <li key={day} className="flex flex-wrap items-center gap-2">
                  <label className="flex w-32 items-center gap-2 text-body text-text">
                    <Switch checked={windows.length > 0} onCheckedChange={(on) => setDay(day, on ? windowsFor(day, hours, office.hours) : [])} aria-label={t(`ai.day.${day}` as MessageKey)} />
                    {t(`ai.day.${day}` as MessageKey)}
                  </label>
                  {windows.length === 0 ? <span className="text-small text-text-muted">{t('ai.agent.hours.closed')}</span> : null}
                  {windows.map((w, n) => (
                    <span key={n} className="flex items-center gap-1">
                      <OpenTimes className="w-24 font-mono text-mono" value={w} onChange={(next) => setDay(day, windows.map((x, m) => (m === n ? next : x)))} opens={t('ai.agent.hours.opens')} closes={t('ai.agent.hours.closes')} />
                    </span>
                  ))}
                </li>
              );
            })}
          </ul>
          {ui.problem('officeHours') ? <p className="text-small text-danger">{ui.problem('officeHours')}</p> : null}
        </>
      ) : null}
    </>
  );
}

export function MessagingTab({ ui }: { ui: Ui }) {
  const { t } = useApp();
  const d = ui.draft.design;
  return (
    <>
      <Section title={t('sites.chat.messaging.acknowledgement')} open testId="section-acknowledgement">
        <Words ui={ui} name="endedText" label={t('sites.chat.messaging.ended')} long />
        <SwitchRow checked={d.rating} onChange={(rating) => ui.setDesign({ rating })} label={t('sites.widgets.design.rating')} testId="widget-rating" />
        {d.rating ? (
          <>
            <Words ui={ui} name="rateText" label={t('sites.chat.messaging.feedback')} long />
            <Words ui={ui} name="ratedText" label={t('sites.chat.messaging.feedbackNote')} long />
          </>
        ) : null}
        <Words ui={ui} name="restartText" label={t('sites.chat.messaging.restart')} long />
        <Words ui={ui} name="restartLabel" label={t('sites.chat.messaging.restartLabel')} />
        <Group label={t('sites.chat.messaging.icon')}>
          <Tiles
            label={t('sites.chat.messaging.icon')}
            value={d.ackIcon}
            onChange={(ackIcon) => ui.setDesign({ ackIcon })}
            options={[
              { value: 'chat', label: t('sites.chat.style.icon.chat'), picture: <Icon icon={MessageCircleMore} size="md" /> },
              { value: 'smile', label: t('sites.chat.messaging.iconSmile'), picture: <Icon icon={Smile} size="md" /> },
              { value: 'check', label: t('sites.chat.messaging.iconCheck'), picture: <Icon icon={Check} size="md" /> },
            ]}
            testId="widget-ackIcon"
          />
        </Group>
        <Colour id="widget-ackColor" label={t('sites.chat.messaging.colour')} value={d.ackColor} hint={t('sites.chat.messaging.colourHint')} error={ui.problem('design.ackColor')} onChange={(ackColor) => ui.setDesign({ ackColor: ackColor.trim() })} />
      </Section>
      <Section title={t('sites.chat.messaging.language')} testId="section-language">
        <Field label={t('sites.chat.messaging.selectLanguage')} htmlFor="widget-language">
          <Select value={d.language} onValueChange={() => ui.setDesign({ language: 'en-US' })}>
            <SelectTrigger id="widget-language" data-testid="widget-language">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="en-US">{t('sites.chat.messaging.english')}</SelectItem>
            </SelectContent>
          </Select>
        </Field>
      </Section>
      <Section title={t('sites.chat.messaging.words')} testId="section-words">
        <Words ui={ui} name="placeholder" label={t('sites.widgets.design.placeholder')} />
        <Words ui={ui} name="sendLabel" label={t('sites.widgets.design.sendLabel')} />
        <Words ui={ui} name="typingText" label={t('sites.widgets.design.typingText')} />
        <Words ui={ui} name="nameLabel" label={t('sites.widgets.design.nameLabel')} />
        <Words ui={ui} name="phoneLabel" label={t('sites.widgets.design.phoneLabel')} />
        <Words ui={ui} name="emailLabel" label={t('sites.widgets.design.emailLabel')} />
        <Words ui={ui} name="messageLabel" label={t('sites.chat.messaging.messageLabel')} />
        <Optional ui={ui} name="successMessage" label={t('sites.widgets.design.successMessage')} long />
        <Words ui={ui} name="attachLabel" label={t('sites.widgets.design.attachLabel')} />
        <Words ui={ui} name="feedbackTitle" label={t('sites.chat.messaging.feedbackTitle')} />
        <Words ui={ui} name="teamName" label={t('sites.widgets.design.teamName')} />
        <Words ui={ui} name="aiName" label={t('sites.widgets.design.aiName')} />
      </Section>
    </>
  );
}

export function AgentTab({ ui }: { ui: Ui }) {
  const { t } = useApp();
  const agents = useListed(AGENTS, ui.draft.agentId ? [ui.draft.agentId] : []);
  const mode = modeOf(ui.draft);
  const connected = ui.draft.agentId ? agents.row(ui.draft.agentId) : undefined;
  return (
    <>
      <div className="flex flex-col gap-4 py-4">
        {connected ? (
          <div className="flex items-center gap-3 rounded-lg border border-border p-3" data-testid="widget-agent-row">
            <span className="flex size-8 shrink-0 items-center justify-center rounded-full bg-accent-soft text-accent">
              <Icon icon={Bot} size="sm" />
            </span>
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="truncate text-body-medium text-text">{connected.name}</span>
              <span className="text-small text-text-secondary">{t(connected.status !== 'live' ? 'sites.widgets.agentNotLive' : mode === 'outside-hours' ? 'sites.widgets.outsideHours' : 'sites.widgets.always')}</span>
            </span>
            <Button size="sm" variant="ghost" onClick={() => ui.set({ agentId: null })} data-testid="widget-agent-remove">
              {t('sites.chat.agent.remove')}
            </Button>
          </div>
        ) : null}
        <Field label={t('sites.widgets.agent')} htmlFor="widget-agent" error={ui.problem('agentId')}>
          <ListedPicker of={AGENTS} id="widget-agent" label={t('sites.widgets.agent')} value={ui.draft.agentId} onChange={(agentId) => ui.set({ agentId })} none={t('sites.widgets.noAgent')} testId="widget-agent" />
        </Field>
        {ui.draft.agentId ? (
          <>
            <Field label={t('sites.widgets.agentAnswers')} htmlFor="widget-agent-mode">
              <Select value={mode} onValueChange={(value) => ui.set({ agentMode: value === 'outside-hours' ? 'outside-hours' : 'always' })}>
                <SelectTrigger id="widget-agent-mode" data-testid="widget-agent-mode">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="always">{t('sites.widgets.always')}</SelectItem>
                  <SelectItem value="outside-hours">{t('sites.widgets.outsideHours')}</SelectItem>
                </SelectContent>
              </Select>
            </Field>
            <Field label={t('sites.widgets.aiNotice')} htmlFor="widget-ai-notice" hint={t('sites.widgets.aiNoticeOff')} error={ui.problem('aiNotice')}>
              <Textarea id="widget-ai-notice" rows={2} value={ui.draft.aiNotice} onChange={(e) => ui.set({ aiNotice: e.target.value })} placeholder={t('sites.widgets.aiNoticeHint')} data-testid="widget-ai-notice" />
            </Field>
          </>
        ) : null}
      </div>
    </>
  );
}
