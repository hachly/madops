// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge } from '@mados/ui';
import { useCallback, useMemo, useState } from 'react';
import { useApp } from '../../app-context.tsx';
import type { Money } from '../../money/common.tsx';
import { isLevel } from '../models.ts';
import { minutePrice, modelOf, sameParts, type Parts, type Setup } from './catalogue.ts';

export interface TestRun {
  id: string;
  parts: Parts;
  setup: Setup;
  replies: number[];
  voicemail: boolean;
}

const MOST_RUNS = 4;
const kept = new Map<string, TestRun[]>();

export function useTestRuns(agentId: string): [TestRun[], (change: (runs: TestRun[]) => TestRun[]) => void] {
  const [runs, setRuns] = useState<TestRun[]>(() => kept.get(agentId) ?? []);
  const change = useCallback(
    (next: (runs: TestRun[]) => TestRun[]) => {
      const now = next(kept.get(agentId) ?? []).slice(0, MOST_RUNS);
      kept.set(agentId, now);
      setRuns(now);
    },
    [agentId],
  );
  return [runs, change];
}

export function usual(replies: readonly number[]): number | null {
  if (replies.length === 0) return null;
  const sorted = [...replies].sort((a, b) => a - b);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 1 ? (sorted[middle] ?? null) : ((sorted[middle - 1] ?? 0) + (sorted[middle] ?? 0)) / 2;
}

export function useSetupWords() {
  const { t } = useApp();
  const thinking = (level: string | null | undefined) => (isLevel(level) ? t('ai.level.thinking', { level: t(`ai.level.${level}`) }) : null);
  return { thinking, setup: (setup: Setup) => [setup.mode, modelOf(setup), thinking(setup.thinking)].filter(Boolean).join(' · ') };
}

export function useSeconds(): (ms: number | null) => string {
  const { t, prefs } = useApp();
  const tenths = useMemo(() => new Intl.NumberFormat(prefs.locale, { minimumFractionDigits: 1, maximumFractionDigits: 1 }), [prefs.locale]);
  return (ms) => (ms === null ? '—' : t('ai.agent.test.call.seconds', { seconds: tenths.format(ms / 1000) }));
}

export function TestResults({ runs, saved, onUse, busy }: { runs: readonly TestRun[]; saved: Parts | null; onUse: (run: TestRun) => void; busy: boolean }) {
  const { t, format } = useApp();
  const words = useSetupWords();
  const seconds = useSeconds();
  if (runs.length === 0) return null;
  const price = (money: Money | null) => (money ? minutePrice(format, money) : '—');
  return (
    <table className="w-full text-start" data-testid="test-results">
      <thead>
        <tr className="border-b border-border text-caption text-text-muted">
          <th scope="col" className="pb-1.5 text-start font-regular">{t('ai.agent.test.call.setup')}</th>
          <th scope="col" className="ps-3 pb-1.5 text-end font-regular whitespace-nowrap">{t('ai.agent.test.call.usualReply')}</th>
          <th scope="col" className="ps-3 pb-1.5 text-end font-regular whitespace-nowrap">{t('ai.agent.test.call.minute')}</th>
        </tr>
      </thead>
      <tbody className="divide-y divide-border">
        {runs.map((run) => (
          <tr key={run.id} className="align-top" data-testid="test-result">
            <td className="py-2.5">
              <span className="flex flex-col items-start gap-0.5">
                <span className="text-body text-text">{modelOf(run.setup)}</span>
                <span className="text-small text-text-secondary">{[run.setup.mode, words.thinking(run.setup.thinking)].filter(Boolean).join(' · ')}</span>
                <span className="text-small text-text-secondary">{run.setup.sound}</span>
                {saved && sameParts(saved, run.parts) ? (
                  <Badge tone="success" className="mt-1">{t('ai.agent.test.call.inUse')}</Badge>
                ) : (
                  <button type="button" className="mt-0.5 text-small text-text-accent hover:underline disabled:opacity-50" disabled={busy} onClick={() => onUse(run)} data-testid="test-result-use">
                    {t('ai.agent.test.call.use')}
                  </button>
                )}
              </span>
            </td>
            {run.voicemail ? (
              <td className="py-2.5 ps-3 text-end text-small whitespace-nowrap text-text-secondary">{t('ai.agent.test.call.voicemail')}</td>
            ) : (
              <td className="py-2.5 ps-3 text-end font-mono text-mono whitespace-nowrap text-text">{seconds(usual(run.replies))}</td>
            )}
            <td className="py-2.5 ps-3 text-end font-mono text-mono whitespace-nowrap text-text">{price(run.setup.price)}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}
