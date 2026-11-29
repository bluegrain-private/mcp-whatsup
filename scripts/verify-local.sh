#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
: "${TEST_DATABASE_URL:?must name an isolated disposable administrator-owned PostgreSQL database}"
mkdir -p artifacts
cargo fmt --all --check
cargo clippy --locked --all-targets --features restore-drill -- -D warnings 2>&1 | tee artifacts/clippy.log
cargo test --locked --all-targets -- --include-ignored --test-threads=1 --nocapture 2>&1 | tee artifacts/rust-tests.log
npm --prefix web ci
npm --prefix web exec -- playwright install chromium
npm --prefix web run build 2>&1 | tee artifacts/frontend-build.log
npm --prefix web test 2>&1 | tee artifacts/browser-tests.log
python3 scripts/verify-provenance.py
python3 scripts/verify-compose.py
python3 -m py_compile scripts/*.py
bash -n scripts/backup.sh
python3 scripts/restore-drill.py > artifacts/restore-drill.log 2>&1
docker build -t whatsup:hardening . > artifacts/container-build.log 2>&1
docker build -t whatsup-keycloak:26.8.1 deploy/keycloak > artifacts/keycloak-build.log 2>&1
python3 scripts/smoke-compose.py > artifacts/container-smoke.log 2>&1
tar -C web -czf artifacts/frontend-dist.tar.gz dist
printf 'Verification passed. Local images and artifacts/ retained.\n'
