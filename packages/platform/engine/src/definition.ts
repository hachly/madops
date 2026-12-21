// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mergeFieldUses, type MergeGrammar } from '@mados/shared';
import * as z from 'zod';

const WORKFLOW_FIELDS: MergeGrammar = { openBraces: true };

export const PURPOSES = ['transactional', 'marketing', 'reminder'] as const;

const Input = z.record(z.string(), z.unknown());

const Contract = z.object({ kind: z.string().min(1).max(64), number: z.number().int().positive() }).optional();

export const StepId = z.string().regex(/^[A-Za-z0-9_-]{1,64}$/);

const AgentGrant = z.object({
  tools: z.union([z.literal('all'), z.array(z.string().min(1)).min(1)]),
  spendingCapMicros: z.number().int().nonnegative().nullable().default(null),
});

const ToolStep = z.object({
  kind: z.literal('tool'),
  tool: z.string().min(1),
  input: Input.default({}),
  agent: AgentGrant.optional(),
  contract: Contract,
  alone: z.boolean().optional(),
});

const SendStep = z.object({
  kind: z.literal('send'),
  tool: z.string().min(1),
  input: Input.default({}),
  purpose: z.enum(PURPOSES),
  contract: Contract,
});

const WaitStep = z
  .object({
    kind: z.literal('wait'),
    seconds: z.number().int().min(1).max(5 * 366 * 86_400).optional(),
    until: z.string().min(1).optional(),
    contract: Contract,
  })
  .refine((step) => (step.seconds === undefined) !== (step.until === undefined), 'a wait step has seconds or until, not both');

export const Step = z.union([ToolStep, SendStep, WaitStep]);
export type Step = z.infer<typeof Step>;

const Branch = z.object({ id: StepId, next: StepId.nullable() });

const GraphStep = z.intersection(
  Step,
  z.object({
    id: StepId,
    next: StepId.nullable().optional(),
    branches: z.array(Branch).min(1).max(100).optional(),
  }),
);

const FormatOne = z.object({
  format: z.literal(1),
  trigger: z.object({ event: z.string().trim().min(1).max(200) }),
  steps: z.array(Step).min(1).max(1000),
});

const FormatTwo = z.object({
  format: z.literal(2),
  trigger: z.object({ event: z.string().trim().min(1).max(200) }).nullable().default(null),
  start: StepId.optional(),
  steps: z.array(GraphStep).min(1).max(1000),
  builder: z.unknown().optional(),
});

export const WorkflowDefinition = z.discriminatedUnion('format', [FormatOne, FormatTwo]).superRefine((definition, ctx) => {
  if (definition.format !== 2) return;
  const ids = new Set<string>();
  for (const [n, step] of definition.steps.entries()) {
    if (ids.has(step.id)) ctx.addIssue({ code: 'custom', path: ['steps', n, 'id'], message: `two steps have the id ${step.id}` });
    ids.add(step.id);
  }
  const known = (id: string | null | undefined, path: (string | number)[]) => {
    if (id !== null && id !== undefined && !ids.has(id)) ctx.addIssue({ code: 'custom', path, message: `no step has the id ${id}` });
  };
  known(definition.start, ['start']);
  for (const [n, step] of definition.steps.entries()) {
    known(step.next, ['steps', n, 'next']);
    if (step.branches) {
      if (step.kind !== 'tool') ctx.addIssue({ code: 'custom', path: ['steps', n, 'branches'], message: 'only a tool step picks a branch' });
      if (step.next !== undefined) ctx.addIssue({ code: 'custom', path: ['steps', n, 'next'], message: 'a step with branches goes where its branch says' });
      const branchIds = new Set<string>();
      for (const [b, branch] of step.branches.entries()) {
        if (branchIds.has(branch.id)) ctx.addIssue({ code: 'custom', path: ['steps', n, 'branches', b, 'id'], message: `two branches have the id ${branch.id}` });
        branchIds.add(branch.id);
        known(branch.next, ['steps', n, 'branches', b, 'next']);
      }
    }
  }
});
export type WorkflowDefinition = z.infer<typeof WorkflowDefinition>;
export type WorkflowDefinitionInput = z.input<typeof WorkflowDefinition>;

export type ProgramStep = Step & {
  id: string;
  index: number;
  next: number | null;
  branches: ReadonlyMap<string, number | null> | null;
  keepsOutput: boolean;
};

export interface Program {
  readonly definition: WorkflowDefinition;
  readonly trigger: string | null;
  readonly start: number;
  readonly steps: readonly ProgramStep[];
  indexOf(id: string): number | undefined;
}

export function compile(definition: WorkflowDefinition): Program {
  const ids = definition.format === 2 ? definition.steps.map((step) => step.id) : definition.steps.map((_, n) => String(n));
  const byId = new Map(ids.map((id, n) => [id, n]));
  const at = (id: string | null | undefined): number | null => (id === null || id === undefined ? null : (byId.get(id) ?? null));
  const read = new Set<string>();
  for (const step of definition.steps) {
    for (const name of mergeFieldNames('input' in step ? step.input : step.kind === 'wait' ? step.until : undefined)) {
      const match = /^steps\.([A-Za-z0-9_-]{1,64})(\.|$)/.exec(name);
      if (match?.[1]) read.add(match[1]);
    }
  }
  const steps: ProgramStep[] = definition.steps.map((step, index) => {
    const id = ids[index] ?? String(index);
    if (definition.format === 1) {
      return { ...step, id, index, next: index + 1 < definition.steps.length ? index + 1 : null, branches: null, keepsOutput: read.has(id) };
    }
    const graph = step as Extract<WorkflowDefinition, { format: 2 }>['steps'][number];
    const { next, branches } = graph;
    const own = without(graph, ['id', 'next', 'branches']) as Step;
    return {
      ...own,
      id,
      index,
      next: at(next),
      branches: branches ? new Map(branches.map((branch) => [branch.id, at(branch.next)])) : null,
      keepsOutput: read.has(id),
    };
  });
  const start = definition.format === 2 && definition.start !== undefined ? (byId.get(definition.start) ?? 0) : 0;
  return { definition, trigger: definition.trigger?.event ?? null, start, steps, indexOf: (id) => byId.get(id) };
}

export function without(value: object, keys: readonly string[]): Record<string, unknown> {
  return Object.fromEntries(Object.entries(value).filter(([key]) => !keys.includes(key)));
}

export function mergeFieldNames(value: unknown): string[] {
  if (typeof value === 'string') return mergeFieldUses(value, WORKFLOW_FIELDS).map((use) => use.field);
  if (Array.isArray(value)) return value.flatMap(mergeFieldNames);
  if (value !== null && typeof value === 'object') return Object.values(value).flatMap(mergeFieldNames);
  return [];
}
