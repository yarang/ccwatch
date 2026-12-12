#!/usr/bin/env bash
# docs/diagrams/*.mmd 를 같은 이름의 .svg 로 그립니다. 문서는 .svg 를 이미지로 넣고,
# 원본은 .mmd 입니다. .mmd 를 고친 뒤 이 스크립트를 다시 실행하십시오.
#
#   bash scripts/render-diagrams.sh          # 바뀐 것만
#   bash scripts/render-diagrams.sh --all    # 모두 다시
#
# 필요: node(npx). mermaid-cli 는 npx 가 받아 씁니다(@mermaid-js/mermaid-cli@11).
set -euo pipefail
cd "$(dirname "$0")/../docs/diagrams"
all=0
[ "${1:-}" = "--all" ] && all=1
count=0
for src in *.mmd; do
    out="${src%.mmd}.svg"
    if [ "$all" = 1 ] || [ ! -e "$out" ] || [ "$src" -nt "$out" ]; then
        printf '그림: %s -> %s\n' "$src" "$out"
        npx -y @mermaid-js/mermaid-cli@11 -q -i "$src" -o "$out" -b white
        count=$((count + 1))
    fi
done
printf '%d개를 그렸습니다.\n' "$count"
