// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { FieldType, FormField } from '@mados/shared/form-fields';
import { Button, Icon, Input, Label, Notice, Skeleton, Switch, Textarea, cn } from '@mados/ui';
import { useNavigate, useParams } from '@tanstack/react-router';
import { ArrowLeft, ExternalLink, ImagePlus, Monitor, Pencil, Save, SlidersHorizontal, Smartphone, Wrench, X } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useOptionalApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { useLeaveGuard } from '../../shared/leave-guard.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { MediaPicker } from '../../money/media-picker.tsx';
import { useAct } from '../../money/common.tsx';
import { ModulePage } from '../../pages/module-page.tsx';
import { QuestionsEditor } from '../../shared/questions/questions-editor.tsx';
import { CollectorPage, type CollectorStep } from './collector-page.tsx';
import { COLLECTOR_READS, MAX_BYTES, MAX_SECONDS, type Collector, type CollectorDraft } from './types.ts';

type Pane = 'welcome' | 'questions' | 'attribution' | 'thank-you' | 'look';
const PANE_WORDS = {
  'welcome': { name: 'reputation.collector.pane.welcome' },
  'questions': { name: 'reputation.collector.pane.questions' },
  'attribution': { name: 'reputation.collector.pane.attribution' },
  'thank-you': { name: 'reputation.collector.pane.thank-you' },
  'look': { name: 'reputation.collector.pane.look' },
} as const satisfies Record<Pane, Record<'name', MessageKey>>;
const SETUP: readonly Pane[] = ['welcome', 'questions', 'attribution', 'thank-you'];
const PREVIEW_STEP: Record<Pane, CollectorStep> = { welcome: 'welcome', questions: 'questions', attribution: 'attribution', 'thank-you': 'thank-you', look: 'welcome' };
const COLOURS = ['background', 'text', 'secondaryText', 'accent', 'buttonText'] as const;
const HEX = /^#[0-9a-f]{6}$/i;
const PROMPT_TYPES: readonly FieldType[] = ['content'];
const MAX_PROMPTS = 3;

const draftOf = (c: Collector): CollectorDraft => ({ name: c.name, welcome: c.welcome, questions: c.questions, attribution: c.attribution, thankYou: c.thankYou, look: c.look });

export function VideoCollectorScreen() {
  const { subAccountId, collectorId } = useParams({ strict: false });
  const api = useOptionalApi();
  if (!api || !subAccountId || !collectorId) return <ModulePage module="reputation" />;
  return <Loader key={`${subAccountId} ${collectorId}`} subAccountId={subAccountId} collectorId={collectorId} />;
}

function Loader({ subAccountId, collectorId }: { subAccountId: string; collectorId: string }) {
  const { t } = useApp();
  const read = useToolQuery('testimonials.collectors.get', { id: collectorId });
  if (read.error && !read.data)
    return (
      <div className="flex flex-col gap-4 p-6" data-testid="collector-builder">
        <BackButton subAccountId={subAccountId} />
        <Notice tone="danger" title={read.error.code === 'not_found' ? t('reputation.collector.notFound') : t('money.readError')} description={read.error.message} />
      </div>
    );
  if (!read.data)
    return (
      <div className="flex flex-col gap-3 p-6" aria-busy="true" data-testid="collector-builder">
        <Skeleton className="h-8 w-64" />
        <Skeleton className="h-row w-full" />
      </div>
    );
  return <Builder collector={read.data} subAccountId={subAccountId} />;
}

function BackButton({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const navigate = useNavigate();
  return (
    <Button variant="ghost" className="self-start" onClick={() => void navigate({ to: '/s/$subAccountId/reputation/$tab', params: { subAccountId, tab: 'video-testimonials' }, search: { view: 'collectors' } })} data-testid="collector-builder-back">
      <Icon icon={ArrowLeft} size="sm" className="rtl:-scale-x-100" />
      {t('reputation.collector.back')}
    </Button>
  );
}

interface Ui {
  draft: CollectorDraft;
  change: (patch: (d: CollectorDraft) => CollectorDraft) => void;
  problem: (path: string) => string | null;
}

function Builder({ collector, subAccountId }: { collector: Collector; subAccountId: string }) {
  const { t } = useApp();
  const act = useAct();
  const [saved, setSaved] = useState(collector);
  const [draft, setDraft] = useState<CollectorDraft>(() => draftOf(collector));
  const [dirty, setDirty] = useState(false);
  const guard = useLeaveGuard(() => dirty);
  const [busy, setBusy] = useState(false);
  const [pane, setPane] = useState<Pane>('welcome');
  const [device, setDevice] = useState<'phone' | 'desktop'>('phone');
  const [error, setError] = useState<ToolCallError | null>(null);
  const ui: Ui = {
    draft,
    change: (patch) => {
      setDraft(patch);
      setDirty(true);
    },
    problem: (path) => error?.fieldMessage(path) ?? null,
  };

  const save = async () => {
    setBusy(true);
    const done = await act({
      tool: 'testimonials.collectors.update',
      input: { id: collector.id, name: draft.name.trim() || saved.name, welcome: draft.welcome, questions: draft.questions, attribution: draft.attribution, thankYou: draft.thankYou, look: draft.look },
      done: () => t('reputation.collector.saved'),
      refresh: COLLECTOR_READS,
      onError: (refused) => {
        setError(refused);
        return true;
      },
    });
    setBusy(false);
    if (done) {
      setSaved(done);
      setDraft(draftOf(done));
      setDirty(false);
      setError(null);
    }
  };

  const pagePath = new URL(saved.url).pathname;
  return (
    <div className="flex h-dvh flex-col bg-surface" data-testid="collector-builder" data-collector-id={collector.id}>
      {guard.question}
      <header className="flex h-17 shrink-0 items-center gap-3 border-b border-border px-6 max-md:px-3">
        <div className="flex flex-1">
          <BackButton subAccountId={subAccountId} />
        </div>
        <NameEditor name={draft.name} onName={(name) => ui.change((d) => ({ ...d, name }))} />
        <div className="flex flex-1 justify-end">
          <span className="relative inline-flex">
            <Button variant="primary" disabled={busy} onClick={() => void save()} data-testid="collector-save">
              <Icon icon={Save} size="sm" />
              {t('reputation.collector.save')}
            </Button>
            {dirty ? <span className="absolute -end-0.5 -top-0.5 size-2.5 rounded-full bg-danger ring-2 ring-surface" role="img" aria-label={t('reputation.collector.unsaved')} data-testid="collector-unsaved" /> : null}
          </span>
        </div>
      </header>
      <div className="flex min-h-0 flex-1 max-lg:flex-col max-lg:overflow-y-auto">
        <nav className="flex w-77 shrink-0 flex-col gap-1 border-e border-border px-4 py-5 max-lg:w-full max-lg:border-e-0 max-lg:border-b" aria-label={t('reputation.collector.pages')}>
          <NavHeading icon={Wrench} label={t('reputation.collector.group.setup')} />
          {SETUP.map((p) => (
            <NavButton key={p} pane={p} current={pane} onPane={setPane} />
          ))}
          <span className="my-3 h-px bg-border" aria-hidden />
          <NavHeading icon={SlidersHorizontal} label={t('reputation.collector.group.settings')} />
          <NavButton pane="look" current={pane} onPane={setPane} />
        </nav>
        <main className="flex min-h-0 min-w-0 max-w-210 flex-1 basis-0 flex-col gap-4 overflow-y-auto bg-surface-subtle px-5 py-5 max-lg:max-w-none max-lg:overflow-visible" data-testid={`collector-pane-${pane}`}>
          {error ? <Notice tone="danger" title={t('reputation.collector.notSaved')} description={error.message} data-testid="collector-refused" /> : null}
          {pane === 'welcome' ? <WelcomePane ui={ui} /> : null}
          {pane === 'questions' ? <QuestionsPane ui={ui} /> : null}
          {pane === 'attribution' ? <AttributionPane ui={ui} collector={saved} /> : null}
          {pane === 'thank-you' ? <ThankYouPane ui={ui} /> : null}
          {pane === 'look' ? <LookPane ui={ui} /> : null}
        </main>
        <aside className="flex min-h-0 min-w-96 flex-1 basis-0 flex-col items-center gap-4 overflow-y-auto bg-chip px-6 py-5 max-lg:min-w-0 max-lg:overflow-visible" aria-label={t('reputation.collector.preview')} data-testid="collector-preview">
          <h2 className="text-title-sm text-text-muted">{t(PANE_WORDS[pane].name)}</h2>
          <div className="flex overflow-hidden rounded-md border border-border-control bg-surface" role="group" aria-label={t('reputation.collector.device')}>
            {(['phone', 'desktop'] as const).map((d) => (
              <button
                key={d}
                type="button"
                aria-pressed={device === d}
                aria-label={t(`reputation.collector.device.${d}` as MessageKey)}
                onClick={() => setDevice(d)}
                className={cn('inline-flex h-control-lg w-12 items-center justify-center border-e border-border-control', device === d ? 'bg-accent-soft text-text-accent' : 'text-text-secondary hover:bg-hover')}
                data-testid={`collector-device-${d}`}
              >
                <Icon icon={d === 'phone' ? Smartphone : Monitor} size="sm" />
              </button>
            ))}
            <a href={pagePath} target="_blank" rel="noopener noreferrer" aria-label={t('reputation.collector.device.open')} className="inline-flex h-control-lg w-12 items-center justify-center text-text-secondary hover:bg-hover" data-testid="collector-open">
              <Icon icon={ExternalLink} size="sm" />
            </a>
          </div>
          <div className={cn('overflow-hidden rounded-xl border border-border bg-surface shadow-card', device === 'phone' ? 'h-150 w-82 max-w-full' : 'h-150 w-full max-w-240')} data-testid={`collector-preview-${device}`}>
            <div className="h-full overflow-y-auto">
              <CollectorPage
                content={{ ...draft, statement: saved.statement, consentWording: saved.consentWording, maxSeconds: MAX_SECONDS, maxBytes: MAX_BYTES }}
                businessName=""
                preview={{ step: PREVIEW_STEP[pane] }}
              />
            </div>
          </div>
        </aside>
      </div>
    </div>
  );
}

function NameEditor({ name, onName }: { name: string; onName: (name: string) => void }) {
  const { t } = useApp();
  const [editing, setEditing] = useState(false);
  const [text, setText] = useState(name);
  const finish = (keep: boolean) => {
    if (keep && text.trim() !== '') onName(text.trim().slice(0, 200));
    else setText(name);
    setEditing(false);
  };
  if (editing)
    return (
      <Input
        autoFocus
        className="w-72 max-md:w-44"
        aria-label={t('reputation.collector.name')}
        value={text}
        maxLength={200}
        onChange={(e) => setText(e.target.value)}
        onBlur={() => finish(true)}
        onKeyDown={(e) => {
          if (e.key === 'Enter') finish(true);
          if (e.key === 'Escape') finish(false);
        }}
        data-testid="collector-name-input"
      />
    );
  return (
    <div className="flex min-w-0 items-center gap-1">
      <span className="truncate text-heading text-text" data-testid="collector-name">
        {name}
      </span>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label={t('reputation.collector.rename')}
        onClick={() => {
          setText(name);
          setEditing(true);
        }}
        data-testid="collector-rename"
      >
        <Icon icon={Pencil} size="sm" />
      </Button>
    </div>
  );
}

function NavHeading({ icon, label }: { icon: typeof Wrench; label: string }) {
  return (
    <span className="flex items-center gap-2 px-4 pb-1 text-body-medium text-text-secondary">
      <Icon icon={icon} size="sm" />
      {label}
    </span>
  );
}

function NavButton({ pane, current, onPane }: { pane: Pane; current: Pane; onPane: (pane: Pane) => void }) {
  const { t } = useApp();
  return (
    <button
      type="button"
      aria-current={pane === current ? 'page' : undefined}
      onClick={() => onPane(pane)}
      className={cn('flex h-9 items-center rounded-md px-4 text-start text-body-medium pointer-coarse:h-control', pane === current ? 'bg-accent-soft text-text-accent' : 'text-text-secondary hover:bg-hover hover:text-text')}
      data-testid={`collector-nav-${pane}`}
    >
      {t(PANE_WORDS[pane].name)}
    </button>
  );
}

function SettingsCard({ title, children, testId }: { title?: string; children: ReactNode; testId?: string }) {
  return (
    <section className="flex flex-col gap-4 rounded-lg border border-border bg-surface p-6 max-md:p-4" {...(testId ? { 'data-testid': testId } : {})}>
      {title ? (
        <div className="flex flex-col gap-0.5 border-b border-border pb-4">
          <h2 className="text-heading text-text-secondary">{title}</h2>
        </div>
      ) : null}
      {children}
    </section>
  );
}

function Field({ id, label, hint, error, children }: { id: string; label: string; hint?: string; error?: string | null; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-1.5">
      <Label htmlFor={id} className="text-small-medium text-text-secondary">
        {label}
      </Label>
      {children}
      {error ? <p className="text-small text-danger">{error}</p> : hint ? <p className="text-small text-text-muted">{hint}</p> : null}
    </div>
  );
}

function Toggle({ checked, onChange, label, disabled, testId }: { checked: boolean; onChange: (on: boolean) => void; label: string; disabled?: boolean; testId: string }) {
  return (
    <label className={cn('flex items-center gap-2 text-body text-text', disabled && 'opacity-50')}>
      <Switch checked={checked} disabled={disabled} onCheckedChange={onChange} data-testid={testId} />
      {label}
    </label>
  );
}

function PictureField({ value, onChange, testId }: { value: string | null; onChange: (url: string | null) => void; testId: string }) {
  const { t } = useApp();
  const [picking, setPicking] = useState(false);
  return (
    <div className="flex flex-col gap-2">
      <button
        type="button"
        onClick={() => setPicking(true)}
        className="flex min-h-28 w-full flex-col items-center justify-center gap-1.5 rounded-md border border-dashed border-border-strong bg-surface-subtle px-4 py-5 text-center hover:border-border-control"
        data-testid={testId}
      >
        {value ? <img src={value} alt="" className="size-avatar-48 rounded-md object-cover" /> : <Icon icon={ImagePlus} className="text-text-muted" />}
        <span className="text-body-medium text-text-accent">{value ? t('reputation.collector.picture.change') : t('reputation.collector.picture.choose')}</span>
      </button>
      {value ? (
        <Button variant="ghost" size="sm" className="self-start" onClick={() => onChange(null)} data-testid={`${testId}-remove`}>
          <Icon icon={X} size="sm" />
          {t('reputation.collector.picture.remove')}
        </Button>
      ) : null}
      <MediaPicker
        open={picking}
        onOpenChange={setPicking}
        accept="image/*"
        onPick={(files) => {
          const picked = files[0];
          if (picked) onChange(picked.url);
        }}
      />
    </div>
  );
}

function WelcomePane({ ui }: { ui: Ui }) {
  const { t } = useApp();
  const w = ui.draft.welcome;
  const set = (patch: Partial<CollectorDraft['welcome']>) => ui.change((d) => ({ ...d, welcome: { ...d.welcome, ...patch } }));
  const person = (patch: Partial<CollectorDraft['welcome']['spokesperson']>) => set({ spokesperson: { ...w.spokesperson, ...patch } });
  return (
    <>
      <SettingsCard>
        <Field id="vc-title" label={t('reputation.collector.welcome.publicTitle')} error={ui.problem('welcome.title')}>
          <Input id="vc-title" maxLength={200} value={w.title} onChange={(e) => set({ title: e.target.value })} data-testid="vc-title" />
        </Field>
      </SettingsCard>
      <SettingsCard title={t('reputation.collector.welcome.spokesperson')}>
        <Toggle checked={w.spokesperson.enabled} onChange={(enabled) => person({ enabled })} label={t('reputation.collector.enable')} testId="vc-spokesperson" />
        {w.spokesperson.enabled ? (
          <>
            <PictureField value={w.spokesperson.photoUrl} onChange={(photoUrl) => person({ photoUrl })} testId="vc-photo" />
            <Field id="vc-person-name" label={t('reputation.collector.welcome.personName')} error={ui.problem('welcome.spokesperson.name')}>
              <Input id="vc-person-name" maxLength={200} value={w.spokesperson.name} onChange={(e) => person({ name: e.target.value })} data-testid="vc-person-name" />
            </Field>
            <Field id="vc-person-title" label={t('reputation.collector.welcome.personTitle')} error={ui.problem('welcome.spokesperson.title')}>
              <Input id="vc-person-title" maxLength={200} placeholder={t('reputation.collector.welcome.personTitleHint')} value={w.spokesperson.title} onChange={(e) => person({ title: e.target.value })} data-testid="vc-person-title" />
            </Field>
          </>
        ) : null}
      </SettingsCard>
      <SettingsCard title={t('reputation.collector.welcome.howItWorks')}>
        <Field id="vc-how-title" label={t('reputation.collector.welcome.howTitle')} error={ui.problem('welcome.howItWorksTitle')}>
          <Input id="vc-how-title" maxLength={200} value={w.howItWorksTitle} onChange={(e) => set({ howItWorksTitle: e.target.value })} data-testid="vc-how-title" />
        </Field>
        <Field id="vc-how-text" label={t('reputation.collector.welcome.howText')} error={ui.problem('welcome.howItWorks')}>
          <Textarea id="vc-how-text" rows={3} maxLength={2000} value={w.howItWorks} onChange={(e) => set({ howItWorks: e.target.value })} data-testid="vc-how-text" />
        </Field>
      </SettingsCard>
      <SettingsCard>
        <Field id="vc-message" label={t('reputation.collector.welcome.message')} error={ui.problem('welcome.message')}>
          <Textarea id="vc-message" rows={4} maxLength={2000} value={w.message} onChange={(e) => set({ message: e.target.value })} data-testid="vc-message" />
        </Field>
      </SettingsCard>
    </>
  );
}

function QuestionsPane({ ui }: { ui: Ui }) {
  const { t } = useApp();
  const q = ui.draft.questions;
  const set = (patch: Partial<CollectorDraft['questions']>) => ui.change((d) => ({ ...d, questions: { ...d.questions, ...patch } }));
  const fields: FormField[] = q.items.map((item, i) => ({ key: `q${i + 1}`, label: item, type: 'content' }));
  const problems = Array.from({ length: MAX_PROMPTS }, (_, i) => i).flatMap((i) => {
    const message = ui.problem(`questions.items.${i}`);
    return message ? [{ path: `fields.${i}.label`, message }] : [];
  });
  return (
    <>
      <QuestionsEditor
        value={fields}
        onChange={(next) => set({ items: next.map((f) => f.label) })}
        types={PROMPT_TYPES}
        features={[]}
        plain
        labelLines={4}
        problems={problems}
        min={1}
        max={MAX_PROMPTS}
        addOne="content"
        newField={(type, all) => ({ key: `q${all.length + 1}`, label: '', type })}
        words={{
          add: t('reputation.collector.questions.add'),
          type: () => t('reputation.collector.questions.type'),
          untitled: (index) => t('reputation.collector.questions.label', { n: index + 1 }),
        }}
        testIds={{ list: 'vc-questions', add: 'vc-question-add', row: (index) => `vc-question-row-${index}`, label: (index) => `vc-question-${index}`, remove: (index) => `vc-question-remove-${index}` }}
        idPrefix="vc-question"
      />
      <SettingsCard title={t('reputation.collector.questions.buttons')}>
        <Toggle checked={q.hideRecord} disabled={!q.hideRecord && q.hideUpload} onChange={(hideRecord) => set({ hideRecord })} label={t('reputation.collector.questions.hideRecord')} testId="vc-hide-record" />
        <Toggle checked={q.hideUpload} disabled={!q.hideUpload && q.hideRecord} onChange={(hideUpload) => set({ hideUpload })} label={t('reputation.collector.questions.hideUpload')} testId="vc-hide-upload" />
        {ui.problem('questions.hideUpload') ? <p className="text-small text-danger">{ui.problem('questions.hideUpload')}</p> : null}
      </SettingsCard>
    </>
  );
}

function AttributionPane({ ui, collector }: { ui: Ui; collector: Collector }) {
  const { t } = useApp();
  const a = ui.draft.attribution;
  const set = (patch: Partial<CollectorDraft['attribution']>) => ui.change((d) => ({ ...d, attribution: { ...d.attribution, ...patch } }));
  return (
    <>
      <SettingsCard>
        <Field id="vc-attribution-headline" label={t('reputation.collector.headline')} error={ui.problem('attribution.headline')}>
          <Input id="vc-attribution-headline" maxLength={200} value={a.headline} onChange={(e) => set({ headline: e.target.value })} data-testid="vc-attribution-headline" />
        </Field>
        <Field id="vc-attribution-message" label={t('reputation.collector.message')} error={ui.problem('attribution.message')}>
          <Textarea id="vc-attribution-message" rows={4} maxLength={2000} value={a.message} onChange={(e) => set({ message: e.target.value })} data-testid="vc-attribution-message" />
        </Field>
      </SettingsCard>
      <SettingsCard title={t('reputation.collector.attribution.fixed')}>
        <div className="flex flex-col gap-1">
          <span className="text-small-medium text-text-secondary">{t('reputation.collector.attribution.statement')}</span>
          <p className="rounded-md border border-border bg-surface-subtle p-3 text-small text-text-secondary" data-testid="vc-statement">
            {collector.statement}
          </p>
        </div>
        <div className="flex flex-col gap-1">
          <span className="text-small-medium text-text-secondary">{t('reputation.collector.attribution.consent')}</span>
          <p className="rounded-md border border-border bg-surface-subtle p-3 text-small text-text-secondary" data-testid="vc-consent-wording">
            {collector.consentWording}
          </p>
        </div>
      </SettingsCard>
    </>
  );
}

function ThankYouPane({ ui }: { ui: Ui }) {
  const { t } = useApp();
  const ty = ui.draft.thankYou;
  const set = (patch: Partial<CollectorDraft['thankYou']>) => ui.change((d) => ({ ...d, thankYou: { ...d.thankYou, ...patch } }));
  return (
    <>
      <SettingsCard>
        <Field id="vc-thanks-headline" label={t('reputation.collector.headline')} error={ui.problem('thankYou.headline')}>
          <Input id="vc-thanks-headline" maxLength={200} value={ty.headline} onChange={(e) => set({ headline: e.target.value })} data-testid="vc-thanks-headline" />
        </Field>
        <Field id="vc-thanks-message" label={t('reputation.collector.message')} error={ui.problem('thankYou.message')}>
          <Textarea id="vc-thanks-message" rows={4} maxLength={2000} value={ty.message} onChange={(e) => set({ message: e.target.value })} data-testid="vc-thanks-message" />
        </Field>
        <span className="h-px bg-border" aria-hidden />
        <Field id="vc-thanks-email" label={t('reputation.collector.thanks.email')} error={ui.problem('thankYou.email')}>
          <Input id="vc-thanks-email" type="email" maxLength={320} value={ty.email} onChange={(e) => set({ email: e.target.value.trim() })} data-testid="vc-thanks-email" />
        </Field>
      </SettingsCard>
    </>
  );
}

function LookPane({ ui }: { ui: Ui }) {
  const { t } = useApp();
  const look = ui.draft.look;
  const logo = (patch: Partial<CollectorDraft['look']['logo']>) => ui.change((d) => ({ ...d, look: { ...d.look, logo: { ...d.look.logo, ...patch } } }));
  const colour = (key: (typeof COLOURS)[number], value: string) => ui.change((d) => ({ ...d, look: { ...d.look, colours: { ...d.look.colours, [key]: value } } }));
  return (
    <>
      <SettingsCard title={t('reputation.collector.look.logo')}>
        <PictureField value={look.logo.url} onChange={(url) => logo({ url })} testId="vc-logo" />
        <Toggle checked={look.logo.enabled} onChange={(enabled) => logo({ enabled })} label={t('reputation.collector.enable')} testId="vc-logo-enabled" />
        <Toggle checked={look.logo.whiteBackground} onChange={(whiteBackground) => logo({ whiteBackground })} label={t('reputation.collector.look.whiteBackground')} testId="vc-logo-white" />
      </SettingsCard>
      <SettingsCard title={t('reputation.collector.look.colours')}>
        <div className="grid gap-4 sm:grid-cols-2">
          {COLOURS.map((key) => {
            const value = look.colours[key];
            const id = `vc-colour-${key}`;
            const label = t(`reputation.collector.look.colour.${key}` as MessageKey);
            return (
              <Field key={key} id={id} label={label} error={ui.problem(`look.colours.${key}`)}>
                <div className="flex items-center gap-2 rounded-md border border-border-control bg-surface px-2">
                  {HEX.test(value) ? (
                    <input type="color" aria-label={label} value={value.toLowerCase()} onChange={(e) => colour(key, e.target.value.toUpperCase())} className="size-6 shrink-0 pointer-coarse:size-control-sm cursor-pointer rounded-sm border border-border bg-transparent" />
                  ) : (
                    <span className="size-6 shrink-0 rounded-sm border border-dashed border-border-strong pointer-coarse:size-control-sm" aria-hidden />
                  )}
                  <Input id={id} className="border-0 px-0 font-mono shadow-none focus-visible:ring-0" maxLength={7} value={value} onChange={(e) => colour(key, e.target.value.trim())} data-testid={id} />
                </div>
              </Field>
            );
          })}
        </div>
      </SettingsCard>
    </>
  );
}
