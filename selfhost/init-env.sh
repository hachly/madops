#!/bin/sh
# Copyright (c) 2026 Hachly Limited and contributors
# SPDX-License-Identifier: AGPL-3.0-only
set -eu
cd "$(dirname "$0")"
if [ -e .env ]; then
  echo "selfhost/.env exists already; it holds your install's secrets, so it is left as it is." >&2
  exit 1
fi
if ! command -v openssl >/dev/null 2>&1; then
  echo "Install the OpenSSL command-line tools before running this script." >&2
  exit 1
fi
umask 077
key=$(mktemp "${TMPDIR:-/tmp}/mados-key.XXXXXX")
trap 'rm -f "$key"' EXIT
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out "$key" 2>/dev/null
private=$(awk '{ printf "%s\\n", $0 }' "$key")
public=$(openssl pkey -in "$key" -pubout | openssl base64 -A)

secret() { openssl rand -base64 32; }
while IFS= read -r line; do
  case "$line" in
    POSTGRES_PASSWORD= | MADOS_DB_APP_PASSWORD= | MADOS_DB_MIGRATOR_PASSWORD= | ZITADEL_DB_PASSWORD= | \
    MADOS_KEY_SEED= | LIVE_TOKEN_SECRET=)
      printf '%s%s\n' "$line" "$(secret)" ;;
    MADOS_SECRETS_KEYS=) printf 'MADOS_SECRETS_KEYS=local1:%s\n' "$(secret)" ;;
    ZITADEL_MASTERKEY=) printf 'ZITADEL_MASTERKEY=%s\n' "$(openssl rand -hex 16)" ;;
    ZITADEL_ADMIN_PASSWORD=) printf 'ZITADEL_ADMIN_PASSWORD=%sAa1-\n' "$(openssl rand -hex 16)" ;;
    MADOS_FIRST_RUN_OWNER_PASSWORD=) printf 'MADOS_FIRST_RUN_OWNER_PASSWORD=%s\n' "$(openssl rand -hex 12)" ;;
    MADOS_SETUP_TOKEN=) printf 'MADOS_SETUP_TOKEN=%s\n' "$(openssl rand -hex 32)" ;;
    ZITADEL_SYSTEM_API_KEY=) printf 'ZITADEL_SYSTEM_API_KEY="%s"\n' "$private" ;;
    ZITADEL_SYSTEM_API_PUBLIC_KEY=) printf 'ZITADEL_SYSTEM_API_PUBLIC_KEY=%s\n' "$public" ;;
    *) printf '%s\n' "$line" ;;
  esac
done < .env.example > .env
echo "wrote selfhost/.env; keep it safe and out of version control"
echo "before the first up, set there: MADOS_NEUTRAL_DOMAIN (a domain you hold), and your Agency and its Owner's email (MADOS_FIRST_RUN_AGENCY, MADOS_FIRST_RUN_OWNER_EMAIL)"
echo "this install's setup token is MADOS_SETUP_TOKEN in selfhost/.env: the first-run page (https://<your host>/first-run) asks for it before it makes the first Agency"
