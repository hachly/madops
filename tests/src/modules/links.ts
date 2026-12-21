// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { type WalletPassContent } from '@mados/links';
import sharp from 'sharp';
import { bridged } from '../rust-server.ts';
import { defineHarnessModule } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

export default defineHarnessModule({
  name: 'links',
  after: ['records'],
  compose({ fakes, rust }) {
    const pass = async (value: unknown): Promise<WalletPassContent> => {
      const { logoSvg, ...fields } = value as Omit<WalletPassContent, 'logoPng'> & { logoSvg: string | null };
      return { ...fields, logoPng: logoSvg === null ? null : await sharp(Buffer.from(logoSvg)).png().toBuffer() };
    };
    rust.bridge('fakes/wallets/issue', bridged(async (value) => fakes.wallets.issue(await pass(value))));
    rust.bridge('fakes/wallets/update', bridged(async (url, value) => fakes.wallets.update(String(url), await pass(value))));
    return {
      tools: moduleTools('links'),
    };
  },
});
