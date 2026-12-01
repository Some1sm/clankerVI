#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec nix-shell "$ROOT/shell.nix" --run "python3 '$ROOT/scripts/launcher.py' $*"
