#!/usr/bin/env bash
# Imprime a versão do app: [workspace.package] version de desktop/Cargo.toml (fonte única).
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
awk '/^\[/ { sec = $0; next } sec == "[workspace.package]" && /^version *=/ { gsub(/[" ]/, "", $0); sub(/^version=/, ""); print; exit }' "$here/../Cargo.toml"
