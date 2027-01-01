// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { defineHarnessModule, type ObjectMakerContext } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

const PNG = 'iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEklEQVR4nGP4z8DAwPCfAUIBABvyA/3MQfc+AAAAAElFTkSuQmCC';

export async function image({ call }: Pick<ObjectMakerContext, 'call'>): Promise<string> {
  const file = await call('media.files.upload', { name: 'checks.png', contentType: 'image/png', contentBase64: PNG });
  return String(file['id']);
}

async function edited(context: ObjectMakerContext): Promise<string> {
  const id = await image(context);
  await context.call('media.images.edit', { id, operations: [{ op: 'rotate', degrees: 90 }], saveAs: 'version' });
  return id;
}

export default defineHarnessModule({
  name: 'media',
  after: ['records'],
  compose({ records }) {
    if (!records) throw new Error('Media composes after Records, whose file links it uses');
    return {
      tools: moduleTools('media'),
      makers: {
        'media.files:file': image,
        'media.files:version': edited,
        'media.images:image': image,
        'media:folder': async ({ call }) => String((await call('media.folders.create', { name: 'Checks' }))['id']),
      },
    };
  },
});
