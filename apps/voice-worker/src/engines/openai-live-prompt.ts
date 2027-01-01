// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

const TOKEN_BYTES = 3;
const INSTRUCTION_TOKENS = 16_384;
const LINE_TOKENS = 350;

const bytes = (text: string): number => Buffer.byteLength(text, 'utf8');

export const roughTokens = (text: string): number => Math.ceil(bytes(text) / TOKEN_BYTES);

export function clip(text: string, tokens: number): string {
  if (roughTokens(text) <= tokens) return text;
  let kept = '';
  let size = 0;
  for (const char of text) {
    size += bytes(char);
    if (size > tokens * TOKEN_BYTES) break;
    kept += char;
  }
  return kept;
}

export const lastOf = (text: string, tokens: number): string => [...clip([...text].reverse().join(''), tokens)].reverse().join('');

export function pieces(text: string, tokens: number): string[] {
  const parts: string[] = [];
  let part = '';
  const push = (): void => {
    if (part.trim() !== '') parts.push(part.trim());
    part = '';
  };
  for (const sentence of text.split(/(?<=[.!?؟]\s|[。！？\n])/u)) {
    if (roughTokens(part + sentence) > tokens) push();
    let rest = sentence;
    while (roughTokens(rest) > tokens) {
      const head = clip(rest, tokens);
      parts.push(head.trim());
      rest = rest.slice(head.length);
    }
    part += rest;
  }
  push();
  return parts;
}

function delegationPolicy(tools: readonly { description: string }[]): string {
  return [
    'Delegation policy:',
    'Backend tools:',
    ...tools.map((tool) => `- ${firstSentence(tool.description)}`),
    'Delegate to the backend when:',
    '- The request needs a backend capability or careful reasoning.',
    '- A correction, a confirmation or a new detail changes the work already requested.',
    'Do not delegate when:',
    '- You can answer from the conversation or a still-current result.',
    '- You need a brief clarification to understand the request.',
    'Delegate to the backend before giving an answer that depends on backend work.',
    'Do not guess the result while waiting.',
  ].join('\n');
}

const firstSentence = (text: string): string => /^[\s\S]*?[.!?](?=\s|$)/.exec(text.trim())?.[0] ?? text.trim();

export const backendPrompt = (brief: string): string =>
  [
    '## Voice conversation context',
    'You are helping an assistant in a live voice conversation. Transcripts can contain mistakes, unfinished phrases, and later corrections. Use the latest context and verified records. If a needed detail is still unclear, ask for that detail instead of guessing.',
    '',
    '## Task instructions',
    brief,
    '',
    '## Return the result',
    "Return the relevant facts, the task's current status, and the next step. Report an action as complete after the tool or service confirms success. If the outcome is unclear, state that and explain what needs to be checked.",
  ].join('\n');

export function voicePrompt(brief: string, tools: readonly { description: string }[], finishesSentence: boolean, noted: (warning: string) => void): string {
  const policies = [
    'Backchannel policy: Use moderate backchannels. Acknowledge naturally without competing with the main response.',
    finishesSentence
      ? 'Interruption policy: When the user interrupts, finish the sentence you are in, then stop speaking. Listen to what they say.'
      : 'Interruption policy: Stop speaking when the user interrupts. Listen to what they say.',
    delegationPolicy([...tools, { description: 'End the call, once the conversation is over.' }]),
  ].join('\n');
  const kept = clip(brief, INSTRUCTION_TOKENS - roughTokens(policies) - 1);
  if (kept !== brief) noted("The agent's instructions: longer than GPT-Live takes, so the end was left out.");
  return `${kept}\n\n${policies}`;
}

export const sayExactly = (text: string): string => `Read the following exactly, without an introduction or explanation: <say>${text}</say>`;
export const linesOf = (text: string): string[] => pieces(text, LINE_TOKENS);
