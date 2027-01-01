// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Menu, MenuContent, MenuItem, MenuTrigger, cn } from '@mados/ui';
import { ChevronDown, Copy, Image as ImageIcon, LayoutGrid, Megaphone, MoreHorizontal, Pause, Play, Plus, Trash2 } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useApp } from '../../../app-context.tsx';
import { switchOf } from '../common.tsx';
import { atNetwork, type Ad, type AdSet, type Campaign } from './editor-model.ts';
import { StateDot } from './editor-parts.tsx';

export type LevelRef = { kind: 'campaign' } | { kind: 'set'; id: string } | { kind: 'ad'; id: string };

export interface TreeProps {
  campaign: Campaign;
  sets: readonly AdSet[];
  ads: readonly Ad[];
  open: LevelRef;
  dirty: (level: LevelRef) => boolean;
  onOpen: (level: LevelRef) => void;
  onNewSet: () => void;
  onNewAd: (setId: string) => void;
  onDuplicateSet: (set: AdSet) => void;
  onDuplicateAd: (ad: Ad) => void;
  onPauseSet: (set: AdSet, paused: boolean) => void;
  onPauseAd: (ad: Ad, paused: boolean) => void;
  onRemoveSet?: ((set: AdSet) => void) | undefined;
  onRemoveAd?: ((ad: Ad) => void) | undefined;
  busy: boolean;
  readOnly: boolean;
}

const same = (a: LevelRef, b: LevelRef) => a.kind === b.kind && (a.kind === 'campaign' || (b.kind !== 'campaign' && a.id === b.id));

function Row({ icon, name, delivery, current, dirty, onOpen, depth, lead, menu, testId }: { icon: typeof Megaphone; name: string; delivery: string; current: boolean; dirty: boolean; onOpen: () => void; depth: 0 | 1 | 2; lead?: ReactNode; menu?: ReactNode; testId: string }) {
  const { t } = useApp();
  return (
    <div className={cn('group flex h-control-lg items-center gap-1 rounded-md pe-1 transition-colors', current ? 'bg-surface shadow-xs' : 'hover:bg-surface/60', depth === 1 && 'ps-1', depth === 2 && 'ps-7')} data-testid={testId} data-current={current || undefined}>
      {lead}
      <button type="button" onClick={onOpen} aria-current={current ? 'true' : undefined} data-testid={`${testId}-open`} className={cn('flex h-full min-w-0 flex-1 items-center gap-2 rounded-md ps-2 text-start', current ? 'text-text-accent' : 'text-text')} title={name}>
        <Icon icon={icon} size="sm" className={current ? 'text-text-accent' : 'text-text-muted'} />
        <span className={cn('min-w-0 flex-1 truncate', depth === 0 ? 'text-body-strong' : 'text-body-medium')}>{name}</span>
        {dirty ? <span className="size-1.5 shrink-0 rounded-full bg-accent" role="img" aria-label={t('ads.editor.unsaved')} data-testid={`${testId}-unsaved`} /> : null}
        <StateDot delivery={delivery} />
      </button>
      {menu}
    </div>
  );
}

function RowMenu({ label, children, testId }: { label: string; children: ReactNode; testId: string }) {
  return (
    <Menu>
      <MenuTrigger asChild>
        <Button size="icon-sm" variant="ghost" aria-label={label} data-testid={testId}>
          <Icon icon={MoreHorizontal} size="sm" />
        </Button>
      </MenuTrigger>
      <MenuContent>{children}</MenuContent>
    </Menu>
  );
}

export function EditorTree({ campaign, sets, ads, open, dirty, onOpen, onNewSet, onNewAd, onDuplicateSet, onDuplicateAd, onPauseSet, onPauseAd, onRemoveSet, onRemoveAd, busy, readOnly }: TreeProps) {
  const { t } = useApp();
  const [folded, setFolded] = useState<ReadonlySet<string>>(new Set());
  const fold = (id: string) => setFolded((now) => (now.has(id) ? new Set([...now].filter((x) => x !== id)) : new Set([...now, id])));
  return (
    <nav className="flex flex-col gap-2" aria-label={t('ads.editor.levels')} data-testid="ads-editor-tree">
      <Row icon={Megaphone} name={campaign.name} delivery={campaign.delivery} current={open.kind === 'campaign'} dirty={dirty({ kind: 'campaign' })} onOpen={() => onOpen({ kind: 'campaign' })} depth={0} testId="ads-editor-tree-campaign" />
      {readOnly ? null : (
        <Button variant="primary" className="w-full" onClick={onNewSet} disabled={busy || campaign.outside} data-testid="ads-editor-new-set">
          <Icon icon={Plus} size="sm" />
          {t('ads.editor.newSet')}
        </Button>
      )}
      <ul className="flex flex-col gap-1 border-b border-border pb-3">
        {sets.map((s) => {
          const mine = ads.filter((a) => a.adSetId === s.id);
          const isFolded = folded.has(s.id);
          const live = atNetwork(s) && !s.outside;
          return (
            <li key={s.id} className="flex flex-col gap-1">
              <Row
                icon={LayoutGrid}
                name={s.name}
                delivery={s.delivery}
                current={same(open, { kind: 'set', id: s.id })}
                dirty={dirty({ kind: 'set', id: s.id })}
                onOpen={() => onOpen({ kind: 'set', id: s.id })}
                depth={1}
                testId={`ads-editor-tree-set-${s.id}`}
                lead={
                  <Button size="icon-sm" variant="ghost" aria-expanded={!isFolded} aria-label={t(isFolded ? 'ads.editor.unfold' : 'ads.editor.fold', { name: s.name })} onClick={() => fold(s.id)} data-testid={`ads-editor-fold-${s.id}`}>
                    <Icon icon={ChevronDown} size="sm" className={cn('transition-transform', isFolded && '-rotate-90 rtl:rotate-90')} />
                  </Button>
                }
                menu={
                  readOnly && !onRemoveSet ? null : <RowMenu label={t('ads.editor.setMenu', { name: s.name })} testId={`ads-editor-set-menu-${s.id}`}>
                    {readOnly ? null : <>
                    <MenuItem onSelect={() => onNewAd(s.id)} disabled={busy || s.outside} data-testid={`ads-editor-new-ad-${s.id}`}>
                      <Icon icon={Plus} size="sm" />
                      {t('ads.editor.newAd')}
                    </MenuItem>
                    <MenuItem onSelect={() => onDuplicateSet(s)} disabled={busy} data-testid={`ads-editor-duplicate-set-${s.id}`}>
                      <Icon icon={Copy} size="sm" />
                      {t('ads.editor.duplicate')}
                    </MenuItem>
                    {live && switchOf(s) === 'pause' ? (
                      <MenuItem onSelect={() => onPauseSet(s, true)} disabled={busy} data-testid={`ads-editor-pause-set-${s.id}`}>
                        <Icon icon={Pause} size="sm" />
                        {t('ads.editor.pause')}
                      </MenuItem>
                    ) : null}
                    {live && switchOf(s) === 'resume' ? (
                      <MenuItem onSelect={() => onPauseSet(s, false)} disabled={busy} data-testid={`ads-editor-resume-set-${s.id}`}>
                        <Icon icon={Play} size="sm" />
                        {t('ads.editor.resume')}
                      </MenuItem>
                    ) : null}
                    </>}
                    {onRemoveSet ? (
                      <MenuItem onSelect={() => onRemoveSet(s)} disabled={busy} data-testid={`ads-editor-delete-set-${s.id}`}>
                        <Icon icon={Trash2} size="sm" />
                        {t('ads.editor.delete')}
                      </MenuItem>
                    ) : null}
                  </RowMenu>
                }
              />
              {isFolded ? null : (
                <ul className="flex flex-col gap-1">
                  {mine.map((a) => {
                    return (
                      <li key={a.id}>
                        <Row
                          icon={ImageIcon}
                          name={a.name}
                          delivery={a.delivery}
                          current={same(open, { kind: 'ad', id: a.id })}
                          dirty={dirty({ kind: 'ad', id: a.id })}
                          onOpen={() => onOpen({ kind: 'ad', id: a.id })}
                          depth={2}
                          testId={`ads-editor-tree-ad-${a.id}`}
                          menu={
                            readOnly && !onRemoveAd ? null : <RowMenu label={t('ads.editor.adMenu', { name: a.name })} testId={`ads-editor-ad-menu-${a.id}`}>
                              {readOnly ? null : <>
                              <MenuItem onSelect={() => onDuplicateAd(a)} disabled={busy} data-testid={`ads-editor-duplicate-ad-${a.id}`}>
                                <Icon icon={Copy} size="sm" />
                                {t('ads.editor.duplicate')}
                              </MenuItem>
                              {switchOf(a) === 'pause' ? (
                                <MenuItem onSelect={() => onPauseAd(a, true)} disabled={busy} data-testid={`ads-editor-pause-ad-${a.id}`}>
                                  <Icon icon={Pause} size="sm" />
                                  {t('ads.editor.pause')}
                                </MenuItem>
                              ) : null}
                              {switchOf(a) === 'resume' ? (
                                <MenuItem onSelect={() => onPauseAd(a, false)} disabled={busy} data-testid={`ads-editor-resume-ad-${a.id}`}>
                                  <Icon icon={Play} size="sm" />
                                  {t('ads.editor.resume')}
                                </MenuItem>
                              ) : null}
                              </>}
                              {onRemoveAd ? (
                                <MenuItem onSelect={() => onRemoveAd(a)} disabled={busy} data-testid={`ads-editor-delete-ad-${a.id}`}>
                                  <Icon icon={Trash2} size="sm" />
                                  {t('ads.editor.delete')}
                                </MenuItem>
                              ) : null}
                            </RowMenu>
                          }
                        />
                      </li>
                    );
                  })}
                  {mine.length === 0 ? <li className="ps-9 text-small text-text-muted">{t('ads.editor.noAds')}</li> : null}
                </ul>
              )}
            </li>
          );
        })}
        {sets.length === 0 ? <li className="px-2 text-small text-text-muted">{t('ads.editor.noSets')}</li> : null}
      </ul>
    </nav>
  );
}
