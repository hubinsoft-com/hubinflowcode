# 04. 리뷰 흐름

## 1. 목표 흐름

```
에이전트 턴 종료 (상태 done, 알림)
 → ⌘⇧J 로 해당 워크스페이스로 점프, ⌘⇧R 로 리뷰 열기
 → 범위 선택: 이번 턴 / 미커밋 / 브랜치 전체
 → 왼쪽 변경 파일 목록 + 가운데 Monaco diff 편집기
 → 줄(또는 범위) 옆 + 버튼으로 코멘트 — VS Code의 PR 리뷰 코멘트와 같은 모양
 → "에이전트에게 보내기" 로 코멘트 묶음 전송 (PTY 텍스트 주입)
 → 에이전트 다시 working → 끝나면 다시 리뷰
 → 사람이 직접 고칠 줄은 diff 편집기 오른쪽(수정본)에서 바로 편집하고 저장
 → 만족하면 커밋 / PR (M8)
```

T3 Code의 턴 단위 diff와 Orca의 Annotate AI Diff를 VS Code식 diff 편집기 안으로 옮긴 것이다. 에이전트 종류와 상관없이 PTY 텍스트 주입으로 동작한다. GUI가 주 화면이고, TUI 리뷰 모드([05 §4](05-tui.md))는 같은 데몬 API를 쓰는 후순위 기능이다.

### GUI 구현 요소

| 요소 | 방식 |
|---|---|
| diff 표시 | Monaco diff editor (나란히 보기 / 인라인 보기 전환, 변경 사이 이동 `F7`/`⇧F7`) |
| 코멘트 입력·표시 | Monaco view zone(줄 사이 삽입 영역) + glyph margin `+` 버튼 |
| 변경 파일 목록 | Changes 뷰 (사이드바) 또는 리뷰 탭 왼쪽 목록 |
| 직접 수정 | diff 편집기의 수정본 쪽은 편집 가능. 저장은 `fs.write` |

## 2. diff 범위

| 범위 | 계산 방법 | 비고 |
|---|---|---|
| 미커밋 (기본, M6) | `git diff HEAD` + untracked 파일 | 가장 단순 |
| 브랜치 전체 (M6) | `git diff <merge-base(base, HEAD)>` + 작업 트리 | PR에 들어갈 전체 변경 |
| **이번 턴** (M8) | 직전 체크포인트 ↔ 현재 작업 트리 | 체크포인트 필요 |

- GUI는 데몬에서 원본·수정본 **파일 내용 쌍**을 받아 Monaco가 diff를 계산·강조한다 (`git show <base>:<path>` + 작업 트리 파일).
- TUI는 `git diff --no-color -U3` 출력을 파싱한다. 너비가 충분하면(기본 160열 이상) side-by-side, 아니면 unified.

## 3. 체크포인트 (M8)

턴 경계마다 작업 트리 스냅샷을 숨은 ref로 남긴다 (T3 방식).

- 시점: Claude Code `UserPromptSubmit` 훅(턴 시작 직전), 훅이 없는 에이전트는 사용자가 리뷰 코멘트를 보낼 때.
- 방법: 임시 인덱스(`GIT_INDEX_FILE`)에 `git add -A` → `git write-tree` → `git commit-tree` → `refs/hfc/<workspace>/<n>` 갱신. **사용자의 인덱스·스테이징·브랜치는 건드리지 않는다.**
- 원격으로 push되지 않는다 (`refs/hfc/`는 기본 refspec 밖).
- T3의 `.git` 비대화 문제를 피하기 위해 워크스페이스당 최근 N개(기본 50)만 유지하고, 아카이브 시 모두 지운다. 설정으로 끌 수 있다.
- 되돌리기(`checkpoint.restore`)는 파일만 되돌린다. 에이전트 대화는 되돌릴 수 없으므로 UI에서 그 점을 명시한다.

## 4. 코멘트

```
comments: workspace_id, file, side(old/new), line_start, line_end, body, state(draft/sent)
```

- 코멘트는 워크스페이스 단위로 저장되고 데몬에 있다. TUI를 껐다 켜도 남아 있다.
- 전송 형식 (에이전트에게 붙여넣는 텍스트)

```
다음 리뷰 코멘트를 반영해 줘.

1. src/auth/login.rs:42-48
   > let token = req.header("x-token").unwrap();
   unwrap 대신 401을 반환해야 함.

2. src/auth/mod.rs:10
   > pub mod legacy;
   더 이상 안 쓰는 모듈이면 삭제.
```

- 인용한 코드 줄은 최대 5줄로 자른다. 템플릿은 `config.toml`에서 바꿀 수 있다.
- 전송한 코멘트는 `sent` 상태와 대상 세션을 기록한다. 다음 리뷰에서 "지난 코멘트" 목록으로 다시 볼 수 있다.
- 대상 세션은 기본적으로 워크스페이스의 첫 에이전트이고, 여러 개면 고르게 한다.

## 5. 편집기 연결

- GUI: diff 편집기에서 바로 고치거나, 파일 이름을 눌러 일반 Monaco 탭으로 연다 (`editor.open`).
- TUI: `o`로 에디터 pane에서 해당 줄을 연다 ([07 §5](07-vscode-replacement.md)).
- 저장한 변경도 diff에 즉시 반영된다 (파일 감시).
- 사람이 고친 부분과 에이전트가 고친 부분을 구분하지는 않는다. 둘 다 같은 작업 트리 변경이다.

## 6. 커밋·PR (M8)

- `C`: 커밋 메시지 입력창 (빈 값이면 에이전트에게 "커밋 메시지 작성"을 요청하는 옵션).
- `P`: `gh pr create`를 호출한다. GitHub 전용 기능은 `gh`가 있을 때만 켠다.
- PR Watch(T3)·CI 실패 재전송(Orca)은 `gh pr checks` 폴링 기반으로 후순위에 둔다.
