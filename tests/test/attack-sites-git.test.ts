// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import { boot, type Harness } from '../src/index.ts';
import { acceptanceExpect } from './attack-acceptance.ts';

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const check = (name: string) => attackCheck('sites-git.ts', name, { h, expect: acceptanceExpect });
const T = 300_000;

describe('push events', () => {
  it('a push whose body changed after signing, signed with another secret or unsigned answers as unauthenticated and changes nothing', () => check('forged push events change nothing'), T);
  it('the same signed push delivered twice is applied once', () => check('a replayed push applies once'), T);
});

describe('reach', () => {
  it("a branch Acme linked can't be linked by Birch or by Juniper's Account", () => check("a linked branch can't be linked from another Sub-account or Account"), T);
  it("a link state made for one project never links Birch's project or another of Acme's", () => check('a link state made for one project never links another'), T);
  it("a push to one repository never touches the project linked to another", () => check("a push to one repository never touches another's project"), T);
});

describe("a hostile repository's files", () => {
  it('paths climbing out of the project and files of no kind it holds are ignored, the rest comes in', () => check('climbing paths and unknown files are ignored'), T);
  it('a page file that is not JSON is refused, naming the file, and the draft stays', () => check('a page file that is not JSON is refused naming it'), T);
  it('a component importing a package off the list is refused', () => check('a component importing a package off the list is refused'), T);
  it('more than 500 files are refused as a whole', () => check('too many files are refused as a whole'), T);
  it('a huge README beside a page change is not read and the change comes in', () => check('a huge README is ignored'), T);
});

describe('credentials', () => {
  it("no token the provider handed us shows in an answer, Activity log line, commit status, Needs attention or the history's export", () => check('no provider token leaks'), T);
});
