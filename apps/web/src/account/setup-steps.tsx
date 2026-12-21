// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useNavigate, useRouter } from '@tanstack/react-router';
import { useEffect, useLayoutEffect, useState, type MouseEvent } from 'react';
import { useApi } from '../api/api-context.tsx';
import type { ToolName } from '../api/tools.generated.ts';

export interface SetupStep {
  id: string;
  completionRead: ToolName;
  followupPath?: string;
}

export function useSetupReturn(steps: readonly SetupStep[]): void {
  const { cache } = useApi();
  const router = useRouter();
  const [returnStep, setReturnStep] = useState(router.history.location.state.onboardingStep);
  useEffect(() => router.history.subscribe(({ action, location }) => {
    if (action.type === 'BACK' || action.type === 'GO' || action.type === 'FORWARD') setReturnStep(location.state.onboardingStep);
  }), [router]);
  useLayoutEffect(() => {
    if (!returnStep) return;
    const step = steps.find((item) => item.id === returnStep);
    const row = step && document.getElementById(returnStep);
    if (!step || !row) return;
    setReturnStep(undefined);
    cache.invalidate(step.completionRead);
    row.focus({ preventScroll: true });
    row.scrollIntoView({ block: 'nearest' });
  });
}

export function useOpenSetupStep(): (step: SetupStep) => (event: MouseEvent<HTMLAnchorElement>) => void {
  const router = useRouter();
  const navigate = useNavigate();
  return (step) => (event) => {
    if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    const href = event.currentTarget.pathname + event.currentTarget.search + event.currentTarget.hash;
    const dashboardIndex = router.history.location.state.__TSR_index;
    void (async () => {
      await navigate({
        href: router.state.location.href,
        replace: true,
        resetScroll: false,
        state: (prev) => ({ ...prev, onboardingStep: step.id }),
      });
      const taskPath = new URL(href, window.location.origin).pathname;
      const visit = { dashboardIndex, taskPath, ...(step.followupPath ? { followupPath: step.followupPath } : {}) };
      await navigate({ href, state: { fromOnboardingHelp: visit } });
    })();
  };
}
