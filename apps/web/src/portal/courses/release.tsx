// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { DateTimeInput } from '../../shared/date-input.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import type { Course, Lesson, Release, ReleaseNeeds } from '../types.ts';

const KINDS = ['immediate', 'date', 'days', 'after-previous', 'after-lesson'] as const;
const NEEDS: readonly ReleaseNeeds[] = ['complete', 'quiz-passed', 'assignment-approved'];

export const lessonsOf = (course: Course): Lesson[] => course.modules.flatMap((m) => m.lessons);

export function useReleaseText(): (release: Release, course: Course) => string {
  const { t, format } = useApp();
  return (release, course) => {
    switch (release.kind) {
      case 'immediate':
        return t('portal.release.immediate');
      case 'date':
        return t('portal.release.dateText', { date: format.dateTime(new Date(release.at)) });
      case 'days':
        return t('portal.release.daysText', { days: release.days });
      case 'after-previous':
        return t('portal.release.after-previous');
      case 'after-lesson': {
        const name = lessonsOf(course).find((l) => l.id === release.lessonId)?.name ?? t('portal.item.gone');
        return t(`portal.release.needsText.${release.needs}` as MessageKey, { lesson: name });
      }
    }
  };
}

export function ReleaseEditor({ value, onChange, before, idPrefix }: { value: Release; onChange: (next: Release) => void; before: readonly Lesson[]; idPrefix: string }) {
  const { t, prefs } = useApp();
  const pick = (kind: (typeof KINDS)[number]) => {
    if (kind === value.kind) return;
    if (kind === 'immediate' || kind === 'after-previous') onChange({ kind });
    else if (kind === 'date') onChange({ kind, at: new Date(Date.now() + 7 * 86_400_000).toISOString() });
    else if (kind === 'days') onChange({ kind, days: 7 });
    else {
      const first = before[before.length - 1];
      if (first) onChange({ kind, lessonId: first.id, needs: 'complete' });
    }
  };
  return (
    <div className="flex flex-col gap-2" data-testid={`${idPrefix}-release`}>
      <Select value={value.kind} onValueChange={(v) => pick(v as (typeof KINDS)[number])}>
        <SelectTrigger className="w-full sm:w-72" aria-label={t('portal.release')} data-testid={`${idPrefix}-release-kind`}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {KINDS.filter((k) => k !== 'after-lesson' || before.length > 0).map((k) => (
            <SelectItem key={k} value={k}>
              {t(`portal.release.${k}` as MessageKey)}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      {value.kind === 'date' ? (
        <DateTimeInput
          zone={prefs.timeZone}
          className="w-full sm:w-72"
          aria-label={t('portal.release.date')}
          value={value.at}
          onChange={(at) => (at ? onChange({ kind: 'date', at }) : undefined)}
          data-testid={`${idPrefix}-release-date`}
        />
      ) : null}
      {value.kind === 'days' ? (
        <label className="flex items-center gap-2 text-body text-text-secondary">
          <Input
            type="number"
            min={0}
            max={3650}
            className="w-24"
            aria-label={t('portal.release.days')}
            value={String(value.days)}
            onChange={(e) => {
              const days = Number.parseInt(e.target.value, 10);
              if (Number.isInteger(days) && days >= 0) onChange({ kind: 'days', days });
            }}
            data-testid={`${idPrefix}-release-days`}
          />
          {t('portal.release.daysAfter')}
        </label>
      ) : null}
      {value.kind === 'after-lesson' ? (
        <div className="flex flex-wrap gap-2">
          <Select value={value.lessonId} onValueChange={(lessonId) => onChange({ ...value, lessonId })}>
            <SelectTrigger className="w-full sm:w-56" aria-label={t('portal.release.lesson')}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {before.map((l) => (
                <SelectItem key={l.id} value={l.id}>
                  {l.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Select value={value.needs} onValueChange={(needs) => onChange({ ...value, needs: needs as ReleaseNeeds })}>
            <SelectTrigger className="w-full sm:w-52" aria-label={t('portal.release.needs')}>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {NEEDS.map((n) => (
                <SelectItem key={n} value={n}>
                  {t(`portal.release.needs.${n}` as MessageKey)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
      ) : null}
    </div>
  );
}
