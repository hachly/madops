# madOps

Every UI action is also an agent tool (API, MCP, CLI). Modules call each other only through tools and reach
tenant data only through `withTenant(ctx, fn)` (`@mados/db`). Each Brand's product name is configured.

- `pnpm check` checks what changed since `main`; `--force` skips Turbo's cache, which every worktree shares.
- `pnpm check:one <file>[:<line>]` runs one test. Type-check tests with `pnpm -C tests typecheck`, never a bare `tsc`.
- Exit code 3 or `ERROR env` is the environment: fix that, not the code. A `TIMING` line never fails.
- A failure pinned on your commit is reverted: fix the cause and merge again; never fight the revert.
- `pnpm db:up` once; per worktree `pnpm db:worktree create`, and `drop` before removing it. No containers per worktree.
- Keep each package's `vitest.config.ts` on `tools/agent/vitest-plan.mjs`, or fast mode breaks.
- Prove your work with a command and its output, or a screenshot. Tests of code you wrote don't count.
- In the running app: `pnpm verify:up`, `pnpm verify <script>`, `pnpm verify:down`.
- Debug in `*.scratch.test.ts`, which git ignores. Never edit a check or test to get past it: say why it is wrong.
- Keep it simple: keep what comes in raw before processing it; ask a provider once, then read back. When special cases pile up, fix the design.
- On screen, use the terms in `tools/feature-lists/terms.json`, never the words listed under them.
- Commit messages state the change only, with no attribution lines.
- Describe GoHighLevel's behaviour in our own words. Never copy its code, text or assets.
- Prefer dependencies the repo already uses; pin a new one in the root catalog and name it in the commit.
- Under the strict tsconfig, handle `undefined`; don't assert it away.
- No new Markdown: `tools/markdown-allowlist.txt` lists every `.md` file allowed, and `pnpm check` fails on any other.
  Let names and tests explain the code. Write a comment only when it is absolutely necessary: one short line for what the
  code cannot show (a tooling directive, a non-obvious external constraint). No history, measurements or reasoning.
- Save a memory only for what the code can't show and future work needs; first ask whether the code should show it.
- Review for correctness only: wrong behaviour, data reaching the wrong tenant, Role or principal, a write without its
  Activity log entry and outbox event, money or a send that can repeat or skip, a migration the previous release cannot
  run on, a SECURITY DEFINER that trusts its caller, a fix in one module for a shared cause. Every finding needs a
  failing test, a command's output or an exact input, with file:line. No style, naming or missing-test findings.
