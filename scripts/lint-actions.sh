#!/usr/bin/env bash
set -euo pipefail

if [[ $(uname -sm) != 'Linux x86_64' ]]; then
    echo 'この検査スクリプトは x86_64 Linux 用です。' >&2
    exit 1
fi

cd "$(dirname "$0")/.."
tools="$PWD/target/tools/workflow-lint"
mkdir -p "$tools"

# 再実行時もアーカイブを照合し、検証済みの実行ファイルだけを展開する。
install_linter() {
    local url=$1 digest=$2 member=$3
    local archive="$tools/${url##*/}"
    if ! echo "$digest  $archive" | sha256sum --check --status 2>/dev/null; then
        curl -fsSL --retry 3 "$url" -o "$archive"
        echo "$digest  $archive" | sha256sum --check
    fi
    tar -xzf "$archive" -C "$tools" "$member"
}

run_actionlint() {
    install_linter \
        https://github.com/rhysd/actionlint/releases/download/v1.7.12/actionlint_1.7.12_linux_amd64.tar.gz \
        8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8 \
        actionlint
    install_linter \
        https://github.com/koalaman/shellcheck/releases/download/v0.12.0/shellcheck-v0.12.0.linux.x86_64.tar.gz \
        11b3672390576d2dc9d7172d52d51a90f917100b07e0f840a1a96bcc6bc9294e \
        shellcheck-v0.12.0/shellcheck
    local shellcheck="$tools/shellcheck-v0.12.0/shellcheck"
    "$tools/actionlint" -shellcheck "$shellcheck"
    # actionlint が直接検査するのはワークフロー内の run ブロックまで。
    "$shellcheck" scripts/lint-actions.sh verification/aeneas/*.sh
}

run_zizmor() {
    install_linter \
        https://github.com/zizmorcore/zizmor/releases/download/v1.33.1/zizmor-x86_64-unknown-linux-gnu.tar.gz \
        3e6a301c7a820a2501915f5a9de8c0486da82bdec7965f068477538a98743d43 \
        zizmor
    local args=(--persona pedantic --strict-collection --cache-dir "$tools/http-cache")
    if [[ -z ${GH_TOKEN:-} && -z ${GITHUB_TOKEN:-} && -z ${ZIZMOR_GITHUB_TOKEN:-} ]]; then
        echo 'GitHub トークン未指定のため zizmor はオフラインで検査します。'
        args+=(--offline)
    fi
    "$tools/zizmor" "${args[@]}" .
}

case "${1:-all}" in
    all) run_actionlint; run_zizmor ;;
    actionlint) run_actionlint ;;
    zizmor) run_zizmor ;;
    *) echo "Usage: $0 [all|actionlint|zizmor]" >&2; exit 2 ;;
esac
