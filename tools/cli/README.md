# madops

[madOps](https://madops.ai) from the command line. Everything you can do in madOps, from Contacts
and conversations to Tasks, calendars and invoices, is a command, with the rights of the API key
you use. For people, scripts and AI agents.

```sh
npx madops --help
```

## Install

You need [Node.js](https://nodejs.org) 22.4 or newer, on macOS, Windows or Linux.

```sh
npm install -g madops
```

Or put `npx` before any command to run it without installing.

## Sign in

In madOps, open **Settings, API keys** and make a key. Copy it, then run:

```sh
madops login
```

It asks for the key, checks it and keeps it. The key is hidden as you type or paste it.

If you host madOps yourself, give your server's address too: `madops login --url https://crm.example.com`.
If the server uses its own certificate authority, set `NODE_EXTRA_CA_CERTS` to that authority's certificate file.

A key that reaches several Sub-accounts must be told which to act in: add `--sub-account <id>` to a
command, or to `madops login` to keep it. The id is in the browser's address bar when the
Sub-account is open in madOps, after `/s/`. With a master key, `madops clients list` lists them.

`madops logout` forgets the address and key.

## Three things to try

List your Contacts:

```sh
madops contacts list --limit 10
```

Add a Task:

```sh
madops tasks create --title "Call Ada back"
```

Save Contacts as JSON:

```sh
madops contacts list --limit 200 --json > contacts.json
```

A long list comes a page at a time. While the answer has a `cursor`, add `--cursor <cursor>` to
get the next page.

## Find a command

```sh
madops help                    # the groups
madops help contacts           # the commands in one group
madops contacts list --help    # one command's flags
```

You see only the commands your key has the right to use.

| Flag | What it does |
|---|---|
| `--json` | Prints the whole answer as JSON. Without it you get a table made for reading. |
| `--input <json>` | Gives the whole input as JSON. `--input -` reads it from stdin, which avoids quoting trouble in PowerShell. |
| `--sub-account <id>` | The Sub-account to act in, for a key that reaches several. |
| `--operation-id <id>` | For a change. Run it again with the same id and it happens only once. |

## Scripts and AI agents

Set these instead of signing in:

| Variable | What it holds |
|---|---|
| `MADOPS_API_KEY` | The key |
| `MADOPS_URL` | Your server's address, only if you host madOps yourself |
| `MADOPS_SUB_ACCOUNT` | The Sub-account to act in, if the key reaches several |

Or sign in once with the key piped in, so it never shows in your shell's history:

```sh
madops login --key-stdin < key.txt
```

- Answers go to stdout and everything else to stderr. With `--json`, a refusal or failure (exit code
  `1`) is JSON too: `{"error": {"code": "...", "message": "..."}}`.
- Exit codes: `0` done, `1` refused or failed, `2` wrong use, `130` cancelled.
- To let an AI agent work in madOps, give it a key with only the rights it needs, and tell it to
  start with `madops help` and to use `--json`.

## Where settings are kept

`madops login` writes `config.json` in the `madops` folder of `~/.config` (or `$XDG_CONFIG_HOME`),
or of `%APPDATA%` on Windows. On macOS and Linux only you can read the file. On Windows it has your
user folder's protection. `MADOPS_CONFIG_DIR` and `MADOPS_CACHE_DIR` choose other folders.

The first one found is used: `--url` and `--key` before the command, then the variables, then what
`madops login` kept. A kept key is only ever sent to the server you signed in to, and the kept
Sub-account goes only with that key.

The older names still work: `MADOS_URL`, `MADOS_API_KEY` and the other `MADOS_*` variables, and a
login kept in a `mados` folder. Where both exist, the `madops` one is used.

## Help

- [madops.ai/developers](https://madops.ai/developers): the API, MCP server and command line
- [Discord](https://discord.gg/Q69wuvfr7d): ask us anything
- [GitHub issues](https://github.com/hachly/madops/issues): report a problem

MIT licence.
