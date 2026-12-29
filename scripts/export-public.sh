#!/bin/sh
# 공개용 소스 내보내기: 커밋된 파일만 꺼내고 내부 작업 기록·실험 폴더를 빼서 대상 폴더(.git은 보존)에 맞춘다
# 사용: scripts/export-public.sh <대상 폴더>
set -eu
SRC=$(cd "$(dirname "$0")/.." && pwd)
DST=${1:?대상 폴더를 주세요}
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

# 커밋된 파일만 (빌드 결과·release·.claude·개인 설정은 git에 없으므로 자연히 빠진다)
git -C "$SRC" archive HEAD | tar -x -C "$TMP"

# 내부 작업 기록(기기·계정 정보와 결정 기록)과 초기 실험 폴더(오래된 의존성)
rm -rf "$TMP/checklist.md" "$TMP/context-notes.md" "$TMP/spikes"

# 빠진 파일을 가리키는 링크 정리 (BSD·GNU sed 모두 되도록 임시 파일로)
fix() { sed "$1" "$2" > "$2.tmp" && mv "$2.tmp" "$2"; }
fix 's# \[checklist\](\.\./\.\./checklist\.md) 참고\.##' "$TMP/docs/design/02-agent-runtime.md"
fix 's#(`spikes/vscode-ext/`, 2026-12-11)#(2026-12-11)#' "$TMP/docs/design/07-vscode-replacement.md"

mkdir -p "$DST"
rsync -a --delete --exclude .git "$TMP/" "$DST/"
echo "exported $(git -C "$SRC" rev-parse --short HEAD) -> $DST"
