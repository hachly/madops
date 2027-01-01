// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useMemo } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { AGENT_TOOL } from './steps.ts';
import type { Trigger, TriggerKind } from './types.ts';

export interface ToolInputField {
  name: string;
  type: 'text' | 'number' | 'date' | 'yes-no' | 'choice';
  required: boolean;
  description: string;
  options: string[];
}

export const toolInputs = (trigger: Pick<Trigger, 'kind' | 'options'>): ToolInputField[] =>
  trigger.kind === AGENT_TOOL && Array.isArray(trigger.options['inputs']) ? (trigger.options['inputs'] as Partial<ToolInputField>[]).map((input) => ({ name: '', type: 'text', required: false, description: '', options: [], ...input })) : [];

export const ASKED_MOST = 20;

export const askedKinds = (wanted: readonly string[]): string[] => [...new Set(wanted.filter((kind) => kind !== ''))].sort().slice(0, ASKED_MOST);

export const factName = (name: string): string => name.replace(/^trigger\./, '').replace(/\.money$/, '');

export const factsOf = (kinds: readonly TriggerKind[], trigger: { kind: string; options: Readonly<Record<string, unknown>> }): TriggerKind['facts'] =>
  (trigger.kind === AGENT_TOOL ? [] : (kinds.find((k) => k.kind === trigger.kind)?.facts ?? [])).filter((fact) => fact.of === undefined || fact.of === trigger.options['kind']);

export function useTriggerKinds(wanted: readonly string[] | null): TriggerKind[] {
  const asked = wanted === null ? [] : askedKinds(wanted);
  const lines = useToolQuery('workflows.triggers.list', wanted === null ? null : {}).data?.triggers;
  const full = useToolQuery('workflows.triggers.list', asked.length === 0 ? null : { kinds: asked }).data?.triggers;
  return useMemo(() => {
    const byKind = new Map((full ?? []).map((k) => [k.kind, k]));
    return (lines ?? []).map((line) => {
      const whole = byKind.get(line.kind);
      return { kind: line.kind, description: line.description, module: whole?.module ?? '', facts: whole?.facts ?? [], options: whole?.options ?? [], noRecord: whole?.noRecord ?? false };
    });
  }, [lines, full]);
}
