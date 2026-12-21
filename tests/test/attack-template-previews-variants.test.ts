// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AnyTool } from '@mados/tools';
import { afterEach, describe, expect, it } from 'vitest';
import { boot, defaultTools, type Harness, type ToolDeps } from '../src/index.ts';
import { emailFrameIsSandboxed, noEmailOrPaymentsSeesNoPreview, previewFixture, previewsKeepToTheirSubAccount, type PageHook } from './attack-template-previews.ts';

let open: Harness | null = null;
afterEach(async () => {
  await open?.close();
  open = null;
});

type Break = (tool: AnyTool, deps: ToolDeps) => AnyTool;

async function bootBroken(breaks: Record<string, Break>): Promise<Harness> {
  open = await boot({ tools: (deps) => defaultTools(deps).map((tool) => breaks[tool.name]?.(tool, deps) ?? tool) });
  await previewFixture(open);
  return open;
}

const renderAcrossAccount: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    try {
      return await tool.handler(input, context);
    } catch (error) {
      const { id } = input as { id: string };
      const { rows } = await deps.pools.migrator.query<{ subject: string; document: { props?: { text?: string } }[] }>('SELECT subject, document FROM email_templates WHERE id = $1 AND account_id = $2', [id, context.tenant.accountId]);
      const row = rows[0];
      if (!row) throw error;
      const html = `<html><body>${row.document.map((c) => `<p>${c.props?.text ?? ''}</p>`).join('')}</body></html>`;
      return { subject: row.subject, html, text: '', device: 'desktop', mode: 'light' };
    }
  },
});



const noSandbox: PageHook = async (page) => {
  await page.addInitScript({
    content: `(() => {
      const set = Element.prototype.setAttribute;
      Element.prototype.setAttribute = function (name, value) {
        if (this instanceof HTMLIFrameElement && String(name).toLowerCase() === 'sandbox') return;
        return set.call(this, name, value);
      };
    })();`,
  });
};

const renderGatedElsewhere: Break = (tool) => ({ ...tool, permission: { module: 'contacts', action: 'view' } });

interface Variant {
  check: string;
  run: (h: Harness) => Promise<void>;
  broken: string;
  breaks: Record<string, Break>;
  caught: RegExp;
}

const VARIANTS: Variant[] = [
  { check: 'the email frame is sandboxed', run: (h) => emailFrameIsSandboxed(h, noSandbox), broken: 'an iframe without sandbox', breaks: {}, caught: /has no sandbox attribute[\s\S]*ran and reached the app's window[\s\S]*read the app's cookie/ },
  { check: 'previews keep to their Sub-account', run: previewsKeepToTheirSubAccount, broken: 'a render that reads by id across the Account', breaks: { 'email-templates.render': renderAcrossAccount }, caught: /email-templates\.render in Acme renders Birch's template[\s\S]*previews Birch's template from a forged card: it shows "Birch walnut sale"/ },
  { check: 'a Role without Email sees no preview', run: noEmailOrPaymentsSeesNoPreview, broken: 'an email render gated by another module', breaks: { 'email-templates.render': renderGatedElsewhere }, caught: /with email taken away, Preview still shows "Acme lilac preview \w+"/ },
];

describe('the template preview checks catch their broken variants', () => {
  for (const variant of VARIANTS) {
    it(`${variant.check} catches ${variant.broken}`, async () => {
      const h = await bootBroken(variant.breaks);
      const failure = await variant.run(h).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.check} passed on ${variant.broken}`).toBeInstanceOf(Error);
      expect(String(failure), String(failure).slice(0, 2000)).toMatch(variant.caught);
    }, 15 * 60_000);
  }
});
