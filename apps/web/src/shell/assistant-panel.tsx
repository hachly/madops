// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createContext, Suspense, useContext, type ComponentProps } from 'react';
import { lazyPart } from '../areas/lazy.ts';
import { AppErrorBoundary } from './stale-build.tsx';

const Panel = lazyPart(async () => (await import('../assistant/panel.tsx')).AssistantPanel);

export function AssistantPanel(props: ComponentProps<typeof Panel>) {
  return <AppErrorBoundary part><Suspense fallback={null}><Panel {...props} /></Suspense></AppErrorBoundary>;
}

export interface AboutChip {
  kind: 'form' | 'survey' | 'quiz' | 'site' | 'workflow' | 'record';
  id: string;
  part?: string;
  label: string;
}

export interface OpenAssistantOptions {
  firstRun?: boolean;
  prompt?: string;
  about?: readonly AboutChip[];
  chatId?: string;
}

export const AssistantOpener = createContext<((options?: OpenAssistantOptions) => void) | null>(null);

export const useOpenAssistant = () => useContext(AssistantOpener);
