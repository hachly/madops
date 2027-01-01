// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { FORMATS, MAX_FRAMES, SCALES, type Connection, type FromFigma, type Output, type Saved, type ToFigma } from '../core/messages.ts';

const CONNECTION = 'connection';
const OUTPUT = 'output';
const THUMBNAIL_SIDE = 160;

figma.showUI(__html__, { width: 400, height: 640, themeColors: true });

const tell = (message: FromFigma): void => figma.ui.postMessage(message);
const reasonOf = (error: unknown): string => (error instanceof Error ? error.message : typeof error === 'string' ? error : 'no reason given');

let latestRun = 0;

async function saved(): Promise<Saved> {
  const output: Output = { format: 'PNG', scale: 2 };
  try {
    const connection = (await figma.clientStorage.getAsync(CONNECTION)) as Connection | undefined;
    const kept = (await figma.clientStorage.getAsync(OUTPUT)) as Output | undefined;
    if (kept && FORMATS.includes(kept.format) && SCALES.includes(kept.scale)) Object.assign(output, kept);
    return { connection: connection ?? null, output };
  } catch {
    return { connection: null, output };
  }
}

function inReadingOrder(nodes: readonly SceneNode[]): SceneNode[] {
  const placed = nodes.map((node) => ({ node, box: node.absoluteBoundingBox }));
  placed.sort((a, b) => (a.box?.y ?? 0) - (b.box?.y ?? 0) || (a.box?.x ?? 0) - (b.box?.x ?? 0));
  return placed.map((p) => p.node);
}

async function exportSelection(run: number, output: Output): Promise<void> {
  latestRun = run;
  const nodes = inReadingOrder(figma.currentPage.selection);
  tell({ type: 'selected', run, count: nodes.length });
  if (nodes.length > MAX_FRAMES) return;
  for (const node of nodes) {
    const name = node.removed ? 'Deleted frame' : node.name;
    try {
      const bytes = await node.exportAsync(output.format === 'PDF' ? { format: 'PDF' } : { format: output.format, constraint: { type: 'SCALE', value: output.scale } });
      if (latestRun !== run) return;
      const thumbnail = await node.exportAsync({ format: 'PNG', constraint: { type: node.width >= node.height ? 'WIDTH' : 'HEIGHT', value: THUMBNAIL_SIDE } }).catch(() => null);
      if (latestRun !== run) return;
      tell({ type: 'exported', run, frame: { name, bytes, thumbnail } });
    } catch (error) {
      if (latestRun !== run) return;
      tell({ type: 'export-failed', run, name, reason: reasonOf(error) });
    }
  }
  tell({ type: 'export-done', run });
}

async function receive(message: ToFigma): Promise<void> {
  switch (message.type) {
    case 'ready':
      tell({ type: 'saved', saved: await saved() });
      break;
    case 'connect':
      await figma.clientStorage.setAsync(CONNECTION, message.connection).catch(() => tell({ type: 'not-saved' }));
      break;
    case 'disconnect':
      await figma.clientStorage.deleteAsync(CONNECTION).catch(() => tell({ type: 'not-saved' }));
      break;
    case 'send':
      await figma.clientStorage.setAsync(OUTPUT, message.output).catch(() => undefined);
      await exportSelection(message.run, message.output);
      break;
    case 'cancel':
      latestRun = 0;
      break;
  }
}

figma.ui.onmessage = (message: ToFigma) => {
  void receive(message);
};
