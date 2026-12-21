// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { bridged } from '../rust-server.ts';
import { defineHarnessModule } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

export default defineHarnessModule({
  name: 'engine',
  compose({ rust, options, stepContracts }) {
    rust.bridge('fakes/engine/describe', bridged(() => ({
      engine: options.engine === true,
      dispatch: Boolean(options.dispatch ?? options.engine),
      rates: typeof options.dispatch === 'object' ? options.dispatch.rates : {},
      contracts: stepContracts.current(),
    })));
    return { tools: moduleTools('engine') };
  },
});
