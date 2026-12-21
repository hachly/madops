// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { kept, type Place } from '@mados/record-core';
import { ToolError, sameValue, type ToolContext } from '@mados/tools';
import type { ClientBase } from 'pg';
import { resolveSavedBlocks } from './blocks.ts';
import { checkFiles, type Checked, type Files, type Problem } from './format.ts';
import { contentFromPages } from './languages.ts';
import { PUSH_DUE } from './git.ts';
import { PROJECT_KIND, changeProject, insertVersion, stateOf, type ProjectRow, type Publisher } from './store.ts';

export function refuse(problems: readonly Problem[]): never {
  const first = problems[0];
  throw new ToolError({
    code: 'invalid_input',
    message: problems.length === 1 && first ? first.message : `${problems.length} problems, each named with its place.`,
    fields: problems.map((p) => ({ path: p.path, message: p.message })),
  });
}

export function publisher(context: ToolContext): Publisher {
  const { kind, id, onBehalfOf } = context.tenant.principal;
  return { kind, id, onBehalfOf: onBehalfOf ?? null };
}

function checkExpected(row: ProjectRow, expected: number | undefined): void {
  if (expected !== undefined && expected !== row.draft_version) {
    refuse([{ path: 'expectedVersion', message: `This project changed since version ${expected}: it is at version ${row.draft_version} now. Read it again and save from there.` }]);
  }
}

export type ProblemMap = (problem: Problem) => Problem;

export function placeOfProblem(problem: Problem): { file: string; at: string } {
  const hash = problem.path.indexOf('#');
  return hash === -1 ? { file: problem.path, at: '' } : { file: problem.path.slice(0, hash), at: problem.path.slice(hash + 1) };
}

export function checked(files: Files, map?: ProblemMap): Checked {
  const result = checkFiles(files);
  if (result.problems.length > 0) refuse(map ? result.problems.map(map) : result.problems);
  return result.checked;
}

export interface SaveOptions {
  summary: string;
  upload?: boolean;
  name?: string;
  restoredFrom?: number;
  map?: ProblemMap;
  expectedVersion?: number | undefined;
}

export async function saveFiles(context: ToolContext, db: ClientBase, place: Place, row: ProjectRow, given: Files, now: string, options: SaveOptions): Promise<ProjectRow> {
  const uploaded = row.files['static.upload'] !== undefined;
  if (uploaded && !options.upload && !options.restoredFrom) refuse([{ path: 'id', message: 'Replace this Site with Upload a site.' }]);
  const files = uploaded ? given : contentFromPages(await resolveSavedBlocks(db, place, given));
  if (!uploaded) checked(files, options.map);
  const name = options.name ?? row.name;
  if (name === row.name && sameValue(files, row.files)) return options.upload ? row : kept(context, row);
  checkExpected(row, options.expectedVersion);
  const changedPaths = [...new Set([...Object.keys(files), ...Object.keys(row.files)])].filter((path) => files[path] !== row.files[path]).sort();
  const version = row.last_version + 1;
  await insertVersion(db, place, row.id, { version, name, files, note: options.summary, changed: changedPaths, restoredFrom: options.restoredFrom ?? null, by: publisher(context), at: now });
  const linked = await db.query(`SELECT 1 FROM sites_git_links WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND status = 'linked'`, [place.subAccountId, place.accountId, row.id]);
  if ((linked.rowCount ?? 0) > 0) context.activity.event({ type: PUSH_DUE, schemaVersion: 1, recordKind: PROJECT_KIND, recordId: row.id, data: { projectId: row.id, version } });
  return changeProject(context, db, place, row, { ...stateOf(row), name, draftVersion: version, lastVersion: version }, now);
}
