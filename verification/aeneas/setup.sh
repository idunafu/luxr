#!/usr/bin/env bash
set -euo pipefail

# Aeneas の依存は通常の Cargo と Lake のビルドから分離する。
if [[ $(uname -sm) != 'Linux x86_64' ]]; then
    echo 'このセットアップは x86_64 Linux 用です。' >&2
    exit 1
fi

cd "$(dirname "$0")/../.."
version=nightly-2026.12.12-b89ab1e
sha256=acb55c886c4a2619a37b00efa012c93d07e8b23edc1f3fc43c50a3d2fa121f52
mkdir -p target/tools/aeneas
cd target/tools/aeneas
if ! echo "$sha256  dist.tar.gz" | sha256sum --check --status 2>/dev/null; then
    curl -fsSL "https://github.com/AeneasVerif/aeneas/releases/download/$version/aeneas-linux-x86_64.tar.gz" -o dist.tar.gz
fi
echo "$sha256  dist.tar.gz" | sha256sum --check
tar -xzf dist.tar.gz
rustup toolchain install "$(./charon toolchain-version)" --profile minimal \
    --component rustc-dev,rust-src,llvm-tools --no-update --no-self-update

# Aeneas が参照する Mathlib モジュールとその依存だけを取得する。
cd backends/lean
module_names=$(
    grep -rhE '^([a-z]+ )*import (all )?Mathlib\.' Aeneas AeneasMeta ./*.lean \
        | grep -oE 'Mathlib\.[A-Za-z0-9_.]+' | sort -u
)
mapfile -t mathlib_modules <<< "$module_names"
lake exe cache get "${mathlib_modules[@]}"
# cache get はキャッシュの欠落を警告するだけなので、不足分をソースからビルドする。
lake build Batteries.Data.BitVec.Lemmas "${mathlib_modules[@]}"
