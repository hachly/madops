#!/bin/sh
# Copyright (c) 2026 Hachly Limited and contributors
# SPDX-License-Identifier: AGPL-3.0-only
# Builds madops-server, stripped and with no test harness in it, and the madops-render smoke test into
# the folder given. The image build runs it (infra/docker/app.Dockerfile), and so does the deploy's builder.
set -eu
out=$1
mkdir -p apps/server/src/bin && cp -p infra/docker/madops-render.rs apps/server/src/bin/
cargo build --locked --profile server -p madops-server --bins
nm target/server/madops-server > "$out/symbols" && test -s "$out/symbols"
found=0
grep -aFq __harness "$out/symbols" target/server/madops-server || found=$?
rm "$out/symbols"
[ "$found" = 1 ] || { echo 'madops-server holds __harness symbols or routes' >&2; exit 1; }
echo 'madops-server: zero __harness symbols or routes'
strip -o "$out/madops-server" target/server/madops-server
cp target/server/madops-render "$out/madops-render"
