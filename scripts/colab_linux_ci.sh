#!/usr/bin/env bash
# Persistent Linux CI & incremental build helper for Google Colab high-memory CPU instances.
# Safety rules:
# - NEVER stops, releases, resets, or restarts the Colab runtime.
# - ONLY execute on trusted repository branches/commits (never untrusted external PRs).
# - Reuses persistent cache directories for Rust/Cargo, Go, npm, Tauri, and Playwright.

set -euo pipefail

REPO_DIR="${DAUMHOST_REPO_DIR:-$(pwd)}"
CACHE_ROOT="${DAUMHOST_CACHE_ROOT:-/content/daumhost-cache}"

export CARGO_HOME="${CACHE_ROOT}/cargo"
export CARGO_TARGET_DIR="${CACHE_ROOT}/target"
export TAURI_TARGET_DIR="${CACHE_ROOT}/tauri-target"
export GOMODCACHE="${CACHE_ROOT}/go/pkg/mod"
export GOCACHE="${CACHE_ROOT}/go/build-cache"
export npm_config_cache="${CACHE_ROOT}/npm"
export PLAYWRIGHT_BROWSERS_PATH="${CACHE_ROOT}/ms-playwright"

mkdir -p "$CARGO_HOME" "$CARGO_TARGET_DIR" "$TAURI_TARGET_DIR" "$GOMODCACHE" "$GOCACHE" "$npm_config_cache" "$PLAYWRIGHT_BROWSERS_PATH"

echo "[colab-ci] Using persistent cache root: ${CACHE_ROOT}"
cd "$REPO_DIR"

t_start=$(date +%s)
echo "[colab-ci] Step 1/5: Rust workspace test & release daemon build"
cargo test --workspace
cargo build --release -p daumhost-daemon
t_rust=$(date +%s)

echo "[colab-ci] Step 2/5: Go server, CLI & bridge test + build"
mkdir -p bin
(
  cd server
  go test -v ./...
  go build -o ../bin/daumhost ./cmd/daumhost
  go build -o ../bin/daumhost-bridge ./cmd/daumhost-bridge
)
t_go=$(date +%s)

echo "[colab-ci] Step 3/5: Web client build"
(
  cd apps/web
  if [[ ! -d node_modules ]]; then
    npm ci
  else
    npm ci --prefer-offline
  fi
  npm run build
)
t_web=$(date +%s)

echo "[colab-ci] Step 4/5: Tauri 2 Linux desktop build"
(
  cd apps/desktop/src-tauri
  CARGO_TARGET_DIR="$TAURI_TARGET_DIR" cargo build --release
)
t_tauri=$(date +%s)

echo "[colab-ci] Step 5/5: E2E & UI verification"
DAUMHOSTD_BIN="${CARGO_TARGET_DIR}/release/daumhostd" node scripts/e2e_cli.mjs
DAUMHOSTD_BIN="${CARGO_TARGET_DIR}/release/daumhostd" node scripts/e2e_relay_and_update.mjs
node scripts/build_update_test_fixture.mjs
node scripts/e2e_release_verify.mjs --daemon "${CARGO_TARGET_DIR}/release/daumhostd"
t_end=$(date +%s)

echo "[colab-ci] Timing summary (seconds):"
echo "  Rust core & daemon : $((t_rust - t_start))s"
echo "  Go server/CLI/brg  : $((t_go - t_rust))s"
echo "  Web client         : $((t_web - t_go))s"
echo "  Tauri 2 Linux      : $((t_tauri - t_web))s"
echo "  E2E suites         : $((t_end - t_tauri))s"
echo "  Total              : $((t_end - t_start))s"
