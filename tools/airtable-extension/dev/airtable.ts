// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { AbstractMockAirtableInterface } from '@airtable/blocks/unstable_testing_utils';

export interface ExampleField {
  id: string;
  name: string;
  type: string;
}

export interface ExampleTable {
  id: string;
  name: string;
  fields: ExampleField[];
  views: { id: string; name: string; only?: (cells: Cells) => boolean }[];
  records: { id: string; cells: Cells }[];
}

export interface Cells {
  [fieldId: string]: unknown;
}

export interface ExampleBase {
  id: string;
  name: string;
  installationId: string;
  tables: ExampleTable[];
  activeTable?: string;
  selected?: string[];
}

type InitData = ConstructorParameters<typeof AbstractMockAirtableInterface>[0];

const byId = <T extends { id: string }, U>(items: T[], to: (item: T) => U): { [id: string]: U } => Object.fromEntries(items.map((item) => [item.id, to(item)]));

const named = (value: unknown): string => {
  if (value === null || value === undefined) return '';
  if (Array.isArray(value)) return value.map(named).join(', ');
  if (typeof value === 'object') return 'name' in value ? String(value.name) : JSON.stringify(value);
  return typeof value === 'string' ? value : JSON.stringify(value);
};

function initData(base: ExampleBase, userId: string): InitData {
  const data = {
    initialKvValuesByKey: {},
    isDevelopmentMode: true,
    blockInstallationId: base.installationId,
    isFirstRun: false,
    intentData: null,
    isFullscreen: false,
    runContext: { type: 'dashboardApp' },
    baseData: {
      id: base.id,
      name: base.name,
      color: 'blue',
      tableOrder: base.tables.map((t) => t.id),
      activeTableId: base.activeTable ?? base.tables[0]?.id ?? null,
      cursorData: null,
      appInterface: {},
      collaboratorsById: { [userId]: { id: userId, name: 'Example user', email: 'user@example.com', isActive: true } },
      activeCollaboratorIds: [userId],
      currentUserId: userId,
      permissionLevel: 'edit',
      enabledFeatureNames: [],
      billingPlanGrouping: 'base',
      isBlockDevelopmentRestrictionEnabled: false,
      workspaceId: 'wspExample',
      tablesById: byId(base.tables, (table) => ({
        id: table.id,
        name: table.name,
        description: null,
        lock: null,
        externalSyncById: null,
        primaryFieldId: table.fields[0]?.id ?? '',
        activeViewId: table.views[0]?.id ?? null,
        viewOrder: table.views.map((v) => v.id),
        viewsById: byId(table.views, (view) => ({ id: view.id, name: view.name, type: 'grid', isLockedView: false })),
        fieldsById: byId(table.fields, (field) => ({ id: field.id, name: field.name, type: field.type, typeOptions: null, description: null, lock: null, isEditable: true })),
      })),
    },
  };
  return data as unknown as InitData;
}

export class StandInAirtable extends AbstractMockAirtableInterface {
  readonly base: ExampleBase;
  readonly sharedWrites: unknown[] = [];
  readonly opened: string[] = [];
  refuseWrites = false;

  constructor(base: ExampleBase, userId = 'usrExampleOne') {
    super(initData(base, userId));
    this.base = base;
  }

  private table(id: string): ExampleTable {
    const table = this.base.tables.find((t) => t.id === id);
    if (!table) throw new Error(`No table ${id}`);
    return table;
  }

  edit(tableId: string, recordId: string, fieldId: string, value: unknown): void {
    const record = this.table(tableId).records.find((r) => r.id === recordId);
    if (!record) throw new Error(`No record ${recordId}`);
    record.cells = { ...record.cells, [fieldId]: value };
    this.triggerModelUpdates([{ path: ['tablesById', tableId, 'recordsById', recordId, 'cellValuesByFieldId', fieldId], value }]);
  }

  override get fieldTypeProvider(): AbstractMockAirtableInterface['fieldTypeProvider'] {
    return { ...super.fieldTypeProvider, convertCellValueToString: (_app: unknown, value: unknown) => named(value) };
  }

  override get globalConfigHelpers(): AbstractMockAirtableInterface['globalConfigHelpers'] {
    return {
      ...super.globalConfigHelpers,
      validateAndApplyUpdates: (updates, store) => {
        this.sharedWrites.push(updates);
        return { newKvStore: store, changedTopLevelKeys: [] };
      },
    };
  }

  fetchAndSubscribeToTableDataAsync(tableId: string): ReturnType<AbstractMockAirtableInterface['fetchAndSubscribeToTableDataAsync']> {
    const recordsById = byId(this.table(tableId).records, ({ id }) => ({ id, commentCount: 0, createdTime: '2026-12-01T10:00:00.000Z', cellValuesByFieldId: {} }));
    return Promise.resolve({ recordsById });
  }

  fetchAndSubscribeToCellValuesInFieldsAsync(tableId: string, fieldIds: string[]): Promise<unknown> {
    const recordsById = byId(this.table(tableId).records, ({ id, cells }) => ({ id, commentCount: 0, createdTime: '2026-12-01T10:00:00.000Z', cellValuesByFieldId: Object.fromEntries(fieldIds.map((f) => [f, cells[f] ?? null])) }));
    return Promise.resolve({ recordsById });
  }

  fetchAndSubscribeToViewDataAsync(tableId: string, viewId: string): ReturnType<AbstractMockAirtableInterface['fetchAndSubscribeToViewDataAsync']> {
    const table = this.table(tableId);
    const only = table.views.find((v) => v.id === viewId)?.only;
    const fieldIds = table.fields.map((f) => f.id);
    return Promise.resolve({ visibleRecordIds: table.records.filter((r) => only?.(r.cells) ?? true).map((r) => r.id), fieldOrder: { fieldIds, visibleFieldCount: fieldIds.length } });
  }

  fetchAndSubscribeToCursorDataAsync(): ReturnType<AbstractMockAirtableInterface['fetchAndSubscribeToCursorDataAsync']> {
    return Promise.resolve({ selectedRecordIdSet: Object.fromEntries((this.base.selected ?? []).map((id) => [id, true])), selectedFieldIdSet: {} });
  }

  override async applyMutationAsync(mutation: { type: string }): Promise<void> {
    if (mutation.type !== 'setMultipleRecordsCellValues') throw new Error(`Not stood in for: ${mutation.type}`);
    const { tableId, records } = mutation as unknown as { tableId: string; records: { id: string; cellValuesByFieldId: Cells }[] };
    if (this.refuseWrites) throw new Error('Airtable refused the change.');
    if (records.length > 50) throw new Error('Airtable takes 50 records at a time.');
    const table = this.table(tableId);
    for (const { id, cellValuesByFieldId } of records) {
      const record = table.records.find((r) => r.id === id);
      if (!record) throw new Error(`No record ${id}`);
      record.cells = { ...record.cells, ...cellValuesByFieldId };
    }
    await Promise.resolve();
  }

  fetchDefaultCellValuesByFieldIdAsync(): Promise<{ [key: string]: unknown }> {
    return Promise.resolve({});
  }
  expandRecord(_tableId: string, recordId: string): void {
    this.opened.push(recordId);
  }
  expandRecordPickerAsync(): Promise<string | null> {
    return Promise.resolve(null);
  }
  fetchAndSubscribeToPerformRecordActionAsync(): Promise<null> {
    return Promise.resolve(null);
  }
  performBackendFetchAsync(): Promise<never> {
    return Promise.reject(new Error('Not stood in for.'));
  }
  expandRecordList(): void {}
  reloadFrame(): void {}
  setSettingsButtonVisibility(): void {}
  setUndoRedoMode(): void {}
  setFullscreenMaxSize(): void {}
  enterFullscreen(): void {}
  exitFullscreen(): void {}
  trackEvent(): void {}
  trackExposure(): void {}
  sendStat(): void {}
}

export function install(standIn: StandInAirtable): void {
  (window as unknown as { __getAirtableInterfaceAtVersion: () => StandInAirtable }).__getAirtableInterfaceAtVersion = () => standIn;
}
