// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { defineHarnessModule, type ObjectMakerContext } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

interface Board {
  id: string;
  first: string;
  last: string;
}

function boardOf(pipeline: Record<string, unknown>): Board {
  const stages = pipeline['stages'];
  const ids = Array.isArray(stages) ? stages.map((stage) => (stage !== null && typeof stage === 'object' ? (stage as Record<string, unknown>)['id'] : undefined)) : [];
  const [first] = ids;
  const last = ids.at(-1);
  if (typeof pipeline['id'] !== 'string' || typeof first !== 'string' || typeof last !== 'string') throw new Error(`a pipeline without an id or stages: ${JSON.stringify(pipeline)}`);
  return { id: pipeline['id'], first, last };
}

export default defineHarnessModule({
  name: 'opportunities',
  after: ['records', 'contacts'],
  compose() {
    const boards = new Map<string, Promise<Board>>();
    const board = (context: ObjectMakerContext): Promise<Board> => {
      const key = context.subAccountId ?? '';
      let made = boards.get(key);
      if (!made) {
        made = context.call('pipelines.create', { name: 'Harness board', stages: [{ name: 'New' }, { name: 'Proposal', probability: 50 }] }).then(boardOf);
        void made.catch(() => boards.delete(key));
        boards.set(key, made);
      }
      return made;
    };
    let n = 0;
    const opportunity = async (context: ObjectMakerContext): Promise<string> => {
      const { id: pipelineId, first } = await board(context);
      const tag = `${++n}.${Date.now().toString(36)}`;
      const contact = await context.call('contacts.create', { firstName: `Deal${n}`, email: `deal${tag}@example.com` });
      const made = await context.call('opportunities.create', { name: `Deal ${tag}`, pipelineId, stageId: first, contactId: contact['id'], value: { amountMicros: 1_000_000_000 } });
      return String(made['id']);
    };
    return {
      tools: moduleTools('opportunities'),
      makers: {
        'opportunities:opportunitie': (context) => opportunity(context),
        'opportunities.bulk:setup': async (context) => {
          await opportunity(context);
          return '';
        },
        'opportunities.bulk:producer-setup': async (context) => {
          await opportunity(context);
          return '';
        },
        'opportunities.tags:record': (context) => opportunity(context),
        'opportunities.owner:record': (context) => opportunity(context),
        'opportunities.followers:record': (context) => opportunity(context),
        'opportunities:entry': async (context) => {
          const id = await opportunity(context);
          await context.call('opportunities.update', { id, name: `Renamed ${id.slice(-6)}` });
          const { entries } = (await context.call('activity-log.list', { recordId: id, limit: 1 })) as { entries?: { id: string }[] };
          const entry = entries?.[0]?.id;
          if (entry === undefined) throw new Error(`no Activity log entry for the Opportunity ${id}`);
          return entry;
        },
        'opportunities:stage': async (context) => {
          const pipelineId = context.made['pipelineId'];
          if (typeof pipelineId === 'string') return boardOf(await context.call('pipelines.get', { id: pipelineId })).first;
          return (await board(context)).last;
        },
      },
    };
  },
});
