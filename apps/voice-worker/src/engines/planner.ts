// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { llm } from '@livekit/agents';
import type { Line, ToolSpec } from '../setup.ts';

const MAX_TOOL_STEPS = 10;
const FAILED = 'That could not be checked.';

export const LOOKUPS = new Set(['find_times', 'find_bookings', 'search_knowledge']);

export interface PlannerOptions {
  brief: string;
  tools: readonly ToolSpec[];
  brain: llm.LLM;
  run: (name: string, input: unknown) => Promise<unknown>;
  heard: () => readonly Line[];
  timeline: (line: Record<string, unknown>) => void;
}

export interface Planner {
  ask: (request: string) => Promise<string>;
}

export function plannerFor(o: PlannerOptions): Planner {
  const toolCtx = new llm.ToolContext(o.tools.map((tool) => llm.tool({ name: tool.name, description: tool.description, parameters: tool.parameters as { type: 'object' }, execute: (input) => o.run(tool.name, input) })));
  const chatCtx = llm.ChatContext.empty();
  chatCtx.addMessage({ role: 'system', content: o.brief });
  let read = 0;

  const run = async (call: llm.FunctionCall): Promise<llm.FunctionCallOutput> => {
    const answer = await o.run(call.name, JSON.parse(call.args || '{}')).then(
      (output) => ({ output: typeof output === 'string' ? output : JSON.stringify(output), isError: false }),
      (error: unknown) => ({ output: error instanceof Error ? error.message : String(error), isError: true }),
    );
    return llm.FunctionCallOutput.create({ callId: call.callId, name: call.name, ...answer });
  };

  const answer = async (request: string, told: string[]): Promise<string> => {
    const said = o.heard();
    const fresh = said.slice(read).map((line) => `${line.role === 'user' ? 'Caller' : 'Assistant'}: ${line.text}`);
    read = said.length;
    chatCtx.addMessage({ role: 'user', content: `${fresh.length === 0 ? '' : `<conversation>\n${fresh.join('\n')}\n</conversation>\n\n`}${request}` });
    for (let step = 0; ; step++) {
      const { text, toolCalls } = await o.brain.chat({ chatCtx, toolCtx, toolChoice: step < MAX_TOOL_STEPS ? 'auto' : 'none' }).collect();
      const [first] = toolCalls;
      if (first === undefined) {
        chatCtx.addMessage({ role: 'assistant', content: text });
        return text || told.join('\n') || FAILED;
      }
      for (const call of toolCalls) call.groupId = first.id;
      let outputs: llm.FunctionCallOutput[] = [];
      if (toolCalls.every((call) => LOOKUPS.has(call.name))) outputs = await Promise.all(toolCalls.map(run));
      else for (const call of toolCalls) outputs.push(await run(call));
      chatCtx.insert([...toolCalls, ...outputs]);
      for (const { output } of outputs) told.push(output);
      if (toolCalls.some((call) => call.name === 'end_call')) return told.join('\n');
    }
  };

  let last: Promise<unknown> = Promise.resolve();
  return {
    ask: (request) => {
      const started = Date.now();
      const told: string[] = [];
      const mine = last.then(() => answer(request, told));
      last = mine.then(
        () => o.timeline({ kind: 'tool', tool: 'ask_planner', ms: Date.now() - started, outcome: 'done' }),
        (error: unknown) => o.timeline({ kind: 'tool', tool: 'ask_planner', ms: Date.now() - started, outcome: 'refused', error: (error instanceof Error ? error.message : String(error)).slice(0, 500) }),
      );
      return mine.catch(() => told.join('\n') || FAILED);
    },
  };
}

const doing = (tool: ToolSpec): string => tool.description.split('**Invocation Condition:**')[0]?.trim() ?? '';

export const askPlanner = (planner: Planner, tools: readonly ToolSpec[]): llm.FunctionTool =>
  llm.tool({
    name: 'ask_planner',
    description: `Does this call's work and answers with what to say:\n${tools.map((tool) => `- ${doing(tool)}`).join('\n')}\n**Invocation Condition:** Invoke this tool before you answer anything that depends on one of these, and as soon as they agree to one of them.`,
    parameters: { type: 'object', properties: { need: { type: 'string', description: 'What the user needs, with every detail they gave, and the exact day and time if they agreed to one' } }, required: ['need'] } as { type: 'object' },
    execute: async (input: Record<string, unknown>) => ({ say: await planner.ask(typeof input['need'] === 'string' ? input['need'] : '') }),
  }) as llm.FunctionTool;
