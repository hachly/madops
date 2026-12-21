// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, Dialog, DialogContent, FieldRow, Icon, Input, Label, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch, Textarea } from '@mados/ui';
import { Ellipsis, Plus, Trash2 } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { ApiProvider, useApi } from '../../api/api-context.tsx';
import type { ToolName } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useSettingsChange, type ChangeOptions } from '../../settings/access.tsx';
import { PersonName, PersonPicker } from '../../shared/people.tsx';
import { SaveAsTemplateDialog } from '../../shared/templates/save-as-template.tsx';
import { REPORT_READS, type Dashboard } from './types.ts';
import { isUnsaved, useEdit } from './unsaved.ts';

type Dialogs = 'rename' | 'share' | 'copy' | 'template' | 'theme' | 'embeds' | null;
type Access = 'view' | 'edit';
const NOT_SHARED = 'none';
const FONTS = ['Inter', 'Georgia', 'system-ui', 'JetBrains Mono'] as const;

export function useDialogChange(onDone: () => void, refresh: readonly string[] = REPORT_READS) {
  const { change } = useSettingsChange();
  const [error, setError] = useState<ToolCallError | null>(null);
  const run = async <N extends ToolName>(options: Omit<ChangeOptions<N>, 'refresh' | 'manage' | 'onError'>) => {
    setError(null);
    const done = await change({
      ...options,
      manage: false,
      refresh,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    if (done.ok) onDone();
    return done;
  };
  return { run, error, clear: () => setError(null) };
}

export function DashboardMenu({ dashboard, isDefault, onDeleted }: { dashboard: Dashboard; isDefault: boolean; onDeleted: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [open, setOpen] = useState<Dialogs>(null);
  const close = () => setOpen(null);
  const quick = <N extends ToolName>(options: Omit<ChangeOptions<N>, 'refresh' | 'manage'>) => void change({ ...options, manage: false, refresh: REPORT_READS });
  const editable = dashboard.access !== 'view';
  if (isUnsaved(dashboard))
    return editable ? (
      <>
        <Menu>
          <MenuTrigger asChild>
            <Button size="icon-sm" variant="ghost" aria-label={t('money.report.menu', { name: dashboard.name })} data-testid="dashboard-menu">
              <Icon icon={Ellipsis} size="sm" />
            </Button>
          </MenuTrigger>
          <MenuContent align="end">
            <MenuItem onSelect={() => setOpen('rename')} data-testid="dashboard-rename">
              {t('money.report.rename')}
            </MenuItem>
          </MenuContent>
        </Menu>
        {open === 'rename' ? <RenameDialog dashboard={dashboard} onClose={close} /> : null}
      </>
    ) : null;
  return (
    <>
      <Menu>
        <MenuTrigger asChild>
          <Button size="icon-sm" variant="ghost" aria-label={t('money.report.menu', { name: dashboard.name })} data-testid="dashboard-menu">
            <Icon icon={Ellipsis} size="sm" />
          </Button>
        </MenuTrigger>
        <MenuContent align="end">
          {editable ? (
            <MenuItem onSelect={() => setOpen('rename')} data-testid="dashboard-rename">
              {t('money.report.rename')}
            </MenuItem>
          ) : null}
          {dashboard.access === 'owner' ? (
            <MenuItem onSelect={() => setOpen('share')} data-testid="dashboard-share">
              {t('money.report.share')}
            </MenuItem>
          ) : null}
          {isDefault ? null : (
            <MenuItem onSelect={() => quick({ tool: 'dashboards.default.set', input: { id: dashboard.id, scope: 'me' }, done: () => t('money.report.defaultMine', { name: dashboard.name }) })} data-testid="dashboard-default-me">
              {t('money.report.makeMyDefault')}
            </MenuItem>
          )}
          <MenuItem
            onSelect={() => quick({ tool: 'dashboards.default.set', input: { id: dashboard.id, scope: 'sub-account' }, done: () => t('money.report.defaultAll', { name: dashboard.name }) })}
            data-testid="dashboard-default-all"
          >
            {t('money.report.makeSubAccountDefault')}
          </MenuItem>
          <MenuSeparator />
          <MenuItem onSelect={() => setOpen('copy')} data-testid="dashboard-copy">
            {t('money.report.copyTo')}
          </MenuItem>
          <MenuItem onSelect={() => setOpen('template')} data-testid="dashboard-template">
            {t('money.report.saveTemplate')}
          </MenuItem>
          {editable ? (
            <>
              <MenuItem onSelect={() => setOpen('theme')} data-testid="dashboard-theme">
                {t('money.report.theme')}
              </MenuItem>
              <MenuItem onSelect={() => setOpen('embeds')} data-testid="dashboard-embeds">
                {t('money.report.embeds')}
              </MenuItem>
            </>
          ) : null}
          {dashboard.access === 'owner' ? (
            <>
              <MenuSeparator />
              <MenuItem
                onSelect={() =>
                  void change({ tool: 'dashboards.delete', input: { id: dashboard.id }, manage: false, refresh: REPORT_READS, done: () => t('money.report.deleted', { name: dashboard.name }) }).then((done) =>
                    done.ok ? onDeleted() : undefined,
                  )
                }
                data-testid="dashboard-delete"
              >
                <Icon icon={Trash2} size="sm" className="text-danger" />
                {t('money.report.delete')}
              </MenuItem>
            </>
          ) : null}
        </MenuContent>
      </Menu>
      {open === 'rename' ? <RenameDialog dashboard={dashboard} onClose={close} /> : null}
      {open === 'share' ? <ShareDialog dashboard={dashboard} onClose={close} /> : null}
      {open === 'copy' ? <CopyDialog dashboard={dashboard} onClose={close} /> : null}
      {open === 'template' ? <TemplateDialog dashboard={dashboard} onClose={close} /> : null}
      {open === 'theme' ? <ThemeDialog dashboard={dashboard} onClose={close} /> : null}
      {open === 'embeds' ? <EmbedsDialog dashboard={dashboard} onClose={close} /> : null}
    </>
  );
}

export function Frame({ title, testId, error, onClose, onSave, saveLabel, disabled, children }: {
  title: string;
  testId: string;
  error: ToolCallError | null;
  onClose: () => void;
  onSave: () => void;
  saveLabel?: string;
  disabled?: boolean;
  children: ReactNode;
}) {
  const { t } = useApp();
  return (
    <Dialog open onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={title} closeLabel={t('shell.close')} data-testid={testId}>
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            onSave();
          }}
        >
          {error ? <Notice tone="danger" title={t('money.report.refused')} description={error.message} /> : null}
          {children}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={onClose}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={disabled === true} data-testid={`${testId}-save`}>
              {saveLabel ?? t('money.report.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function RenameDialog({ dashboard, onClose }: { dashboard: Dashboard; onClose: () => void }) {
  const { t } = useApp();
  const [name, setName] = useState(dashboard.name);
  const { run, error } = useDialogChange(onClose);
  const edit = useEdit(dashboard);
  return (
    <Frame
      title={t('money.report.rename')}
      testId="dashboard-rename-dialog"
      error={error}
      onClose={onClose}
      disabled={!name.trim() || name.trim() === dashboard.name}
      onSave={() => void edit((saved) => run({ tool: 'dashboards.update', input: { id: saved.id, version: saved.version, name: name.trim() }, done: () => t('money.report.renamed', { name: name.trim() }) }))}
    >
      <FieldRow label={t('money.report.name')} htmlFor="dashboard-rename-name">
        <Input id="dashboard-rename-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} data-testid="dashboard-rename-name" />
      </FieldRow>
    </Frame>
  );
}

export function AccessSelect({ value, onChange, label, testId, none }: { value: string; onChange: (v: string) => void; label: string; testId: string; none?: boolean }) {
  const { t } = useApp();
  return (
    <Select value={value} onValueChange={onChange}>
      <SelectTrigger className="w-40" aria-label={label} data-testid={testId}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {none ? <SelectItem value={NOT_SHARED}>{t('money.report.notShared')}</SelectItem> : null}
        <SelectItem value="view">{t('money.report.canView')}</SelectItem>
        <SelectItem value="edit">{t('money.report.canEdit')}</SelectItem>
      </SelectContent>
    </Select>
  );
}

type ShareRow = Dashboard['shares'][number];

function ShareDialog({ dashboard, onClose }: { dashboard: Dashboard; onClose: () => void }) {
  const { t } = useApp();
  const [whole, setWhole] = useState<string>(dashboard.wholeSubAccount ?? NOT_SHARED);
  const [shares, setShares] = useState<ShareRow[]>(dashboard.shares);
  const [adding, setAdding] = useState<string | null>(null);
  const { run, error } = useDialogChange(onClose);
  const users = shares.filter((s) => s.userId !== undefined);
  return (
    <Frame
      title={t('money.report.share')}
      testId="dashboard-share-dialog"
      error={error}
      onClose={onClose}
      onSave={() =>
        void run({ tool: 'dashboards.share', input: { id: dashboard.id, shares, wholeSubAccount: whole === 'view' || whole === 'edit' ? whole : null }, done: () => t('money.report.shared', { name: dashboard.name }) })
      }
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <Label>{t('money.report.wholeSubAccount')}</Label>
        <AccessSelect value={whole} onChange={setWhole} label={t('money.report.wholeSubAccount')} testId="share-whole" none />
      </div>
      <ul className="flex flex-col gap-2" aria-label={t('money.report.sharedWith')}>
        {users.map((s) => (
          <li key={s.userId} className="flex flex-wrap items-center justify-between gap-2" data-testid="share-row">
            <span className="min-w-0 truncate text-body text-text">{s.userId ? <PersonName userId={s.userId} /> : null}</span>
            <span className="flex items-center gap-1">
              <AccessSelect value={s.access} onChange={(v) => setShares((now) => now.map((x) => (x.userId === s.userId ? { ...x, access: v as Access } : x)))} label={t('money.report.accessFor')} testId="share-access" />
              <Button size="icon-sm" variant="ghost" aria-label={t('money.report.unshare')} onClick={() => setShares((now) => now.filter((x) => x.userId !== s.userId))}>
                <Icon icon={Trash2} size="sm" />
              </Button>
            </span>
          </li>
        ))}
      </ul>
      <div className="flex flex-wrap items-end gap-2">
        <div className="min-w-0 flex-1">
          <PersonPicker id="share-person" value={adding} onChange={setAdding} label={t('money.report.shareWithPerson')} />
        </div>
        <Button
          size="sm"
          disabled={adding === null || shares.some((s) => s.userId === adding)}
          onClick={() => {
            if (adding === null) return;
            setShares((now) => [...now, { userId: adding, access: 'view' }]);
            setAdding(null);
          }}
          data-testid="share-add"
        >
          <Icon icon={Plus} size="sm" />
          {t('money.report.addPerson')}
        </Button>
      </div>
    </Frame>
  );
}

function CopyDialog({ dashboard, onClose }: { dashboard: Dashboard; onClose: () => void }) {
  const api = useApi();
  return (
    <ApiProvider session={api.session} subAccountId={null}>
      <CopyAtAccount dashboard={dashboard} from={api.subAccountId} onClose={onClose} />
    </ApiProvider>
  );
}

function CopyAtAccount({ dashboard, from, onClose }: { dashboard: Dashboard; from: string; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const others = api.session.subAccounts.filter((s) => s.id !== from);
  const [chosen, setChosen] = useState<string[]>([]);
  const { run, error } = useDialogChange(onClose);
  return (
    <Frame
      title={t('money.report.copyTo')}
      testId="dashboard-copy-dialog"
      error={error}
      onClose={onClose}
      disabled={chosen.length === 0}
      saveLabel={t('money.report.copy')}
      onSave={() =>
        void run({
          tool: 'dashboards.copy',
          input: { id: dashboard.id, toClientIds: chosen },
          done: (r) => {
            const missing = r.copies.flatMap((c) => c.missingMetrics);
            return missing.length ? t('money.report.copiedMissing', { count: r.copies.length, metrics: [...new Set(missing)].join(', ') }) : t('money.report.copied', { count: r.copies.length });
          },
        })
      }
    >
      {others.length === 0 ? <p className="text-body text-text-muted">{t('money.report.noOtherSubAccounts')}</p> : null}
      <ul className="flex max-h-64 flex-col gap-2 overflow-y-auto">
        {others.map((s) => (
          <li key={s.id} className="flex items-center gap-2">
            <Checkbox id={`copy-${s.id}`} checked={chosen.includes(s.id)} onCheckedChange={(on) => setChosen((now) => (on === true ? [...now, s.id] : now.filter((x) => x !== s.id)))} data-testid="copy-sub-account" />
            <Label htmlFor={`copy-${s.id}`}>{s.name}</Label>
          </li>
        ))}
      </ul>
    </Frame>
  );
}

function TemplateDialog({ dashboard, onClose }: { dashboard: Dashboard; onClose: () => void }) {
  return (
    <SaveAsTemplateDialog
      open
      onClose={onClose}
      defaultName={dashboard.name}
      tool="dashboard-templates.create"
      input={(name) => ({ dashboardId: dashboard.id, name })}
      refresh={REPORT_READS}
      testPrefix="dashboard-template"
    />
  );
}

function ThemeDialog({ dashboard, onClose }: { dashboard: Dashboard; onClose: () => void }) {
  const { t } = useApp();
  const theme = dashboard.theme;
  const [accent, setAccent] = useState(theme.accent);
  const [font, setFont] = useState(theme.font);
  const { run, error } = useDialogChange(onClose);
  const save = (reset: boolean) =>
    void run({
      tool: 'dashboards.theme.update',
      input: reset ? { id: dashboard.id, reset: true } : { id: dashboard.id, accent: accent.toLowerCase(), font },
      done: () => (reset ? t('money.report.themeReset') : t('money.report.themeSaved')),
    });
  return (
    <Frame title={t('money.report.theme')} testId="dashboard-theme-dialog" error={error} onClose={onClose} onSave={() => save(false)}>
      <FieldRow label={t('money.report.accent')} htmlFor="theme-accent">
        <Input id="theme-accent" type="color" className="h-control w-20 p-1" value={accent} onChange={(e) => setAccent(e.target.value)} data-testid="theme-accent" />
      </FieldRow>
      <FieldRow label={t('money.report.font')} htmlFor="theme-font">
        <Select value={font} onValueChange={setFont}>
          <SelectTrigger id="theme-font" data-testid="theme-font">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {[...new Set([font, ...FONTS])].map((f) => (
              <SelectItem key={f} value={f}>
                {f}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </FieldRow>
      {theme.fromBrand ? null : (
        <Button variant="ghost" size="sm" className="self-start" onClick={() => save(true)} data-testid="theme-reset">
          {t('money.report.themeUseBrand')}
        </Button>
      )}
    </Frame>
  );
}

function EmbedsDialog({ dashboard, onClose }: { dashboard: Dashboard; onClose: () => void }) {
  const { t } = useApp();
  const embeds = dashboard.embeds;
  const [pass, setPass] = useState(embeds.passIdentity);
  const [hosts, setHosts] = useState(embeds.hosts.join('\n'));
  const { run, error } = useDialogChange(onClose);
  const list = hosts
    .split(/[\s,]+/)
    .map((h) => h.trim())
    .filter(Boolean);
  return (
    <Frame
      title={t('money.report.embeds')}
      testId="dashboard-embeds-dialog"
      error={error}
      onClose={onClose}
      onSave={() => void run({ tool: 'dashboards.embeds.settings.update', input: { id: dashboard.id, passIdentity: pass, hosts: list }, done: () => t('money.report.embedsSaved') })}
    >
      <div className="flex items-start justify-between gap-3">
        <div className="flex flex-col">
          <Label htmlFor="embeds-pass">{t('money.report.passIdentity')}</Label>
          <span className="text-caption text-text-muted">{t('money.report.passIdentityDescription')}</span>
        </div>
        <Switch id="embeds-pass" checked={pass} onCheckedChange={setPass} data-testid="embeds-pass" />
      </div>
      <div className="flex flex-col gap-1">
        <Label htmlFor="embeds-hosts">{t('money.report.embedHosts')}</Label>
        <Textarea id="embeds-hosts" rows={3} className="font-mono" placeholder={t('money.report.embedHostsPlaceholder')} value={hosts} onChange={(e) => setHosts(e.target.value)} data-testid="embeds-hosts" />
      </div>
    </Frame>
  );
}

