# 05. TUI (Herdr식 보조 클라이언트)

> 주 화면은 Tauri GUI([08](08-gui.md))다. TUI는 SSH 접속, 터미널 안에서만 일할 때, GUI 없이 에이전트를 감독할 때 쓰는 보조 화면이고 Herdr의 조작감을 따른다. 데몬 API는 GUI와 같다. 진행 순서는 [06 TUI 진행](06-roadmap.md)을 따른다.

## 1. 화면 구성

```
┌ HubInFlowCode ─────────────────────────────────────────────── 🔔 ▲2 ◆1 ┐
│[W]orkspaces [F]iles [S]earch [C]hanges│ 1:editor  2:claude ▲  3:shell    │
│ myapp                 │┌────────────────────────────┬───────────────────┐│
│ ▾ feat-login      ▲   ││ src/auth/login.rs (hx)     │ claude            ││
│     ▲ claude  hook    ││ 40 fn login(req: ...) {    │ ● Do you want to  ││
│     ● codex   rule    ││ 41   let token = ...       │   make this edit? ││
│ ▸ fix-cache       ◆   ││                            │                   ││
│ ▸ main (local)    ○   ││                            │                   ││
│ infra                 │└────────────────────────────┴───────────────────┘│
│ ▸ tf-upgrade      ●   │                                                  │
├───────────────────────┴──────────────────────────────────────────────────┤
│ PASS │ myapp/feat-login │ web:20000 api:20001 │ ^b a:다음 주의  ^b p:파일 열기 │
└──────────────────────────────────────────────────────────────────────────┘
```

| 영역 | 내용 |
|---|---|
| 상단 바 | 주의 카운트 (`▲` blocked 수, `◆` done 수). 전체 프로젝트 합계 |
| 사이드바 | 4개 탭 — Workspaces / Files / Search / Changes. Workspaces가 먼저(M2–M3), 나머지는 후순위 |
| Workspaces 탭 | 프로젝트 → 워크스페이스 → 세션. 상태 아이콘 + 판정 출처(hook/rule/guess). 접힌 노드는 하위의 가장 급한 상태를 표시 |
| 탭 바 | 현재 워크스페이스의 세션 탭 |
| pane 영역 | 분할 가능한 터미널 pane |
| 상태 줄 | 현재 모드, 워크스페이스, 배정 포트, 키 힌트 |

- 사이드바는 접을 수 있다 (좁은 터미널 대응). 접혀도 상단 바의 주의 카운트는 남는다.
- 리뷰 모드는 pane 영역 전체를 덮는 오버레이다 (§4).

## 2. 모드

| 모드 | 진입 | 동작 |
|---|---|---|
| PASS (기본) | — | 모든 키를 포커스된 pane에 전달. prefix 키만 가로챔 |
| PREFIX | prefix 키 | 다음 키 하나를 명령으로 해석하고 PASS로 복귀 |
| NAV | prefix + `s` `e` `f` `g` | 사이드바의 해당 탭에 포커스. `j/k` 이동, `Enter` 열기, `Esc` 복귀 |
| QUICK OPEN | prefix + `p` | 가운데 팝업에서 파일 퍼지 검색 → 에디터 pane으로 열기 |
| REVIEW | prefix + `r` | diff·코멘트 화면 |
| PALETTE | prefix + `:` | 퍼지 검색 명령 팔레트 (워크스페이스·세션·명령) |

## 3. 단축키 (기본값, 전부 `config.toml`에서 변경 가능)

prefix 기본값은 `Ctrl+b`다 (tmux·Herdr 관례). tmux 안에서 쓰는 사용자를 위해 다른 키로 바꾸거나 여러 개를 둘 수 있다.

| 키 (prefix 다음) | 동작 |
|---|---|
| `a` | **다음 주의 대상으로 점프** (blocked 우선, 그다음 done, 오래된 순) |
| `w` | 워크스페이스 전환 (퍼지) |
| `n` | 새 워크스페이스 |
| `t` | 현재 워크스페이스에 새 세션 (프로필 선택) |
| `1`–`9` | 탭 이동 |
| `v` / `-` | 세로 / 가로 분할 |
| `h j k l` / 방향키 | pane 포커스 이동 |
| `z` | pane 확대 토글 |
| `x` | pane 닫기 (세션 종료 확인) |
| `r` | 리뷰 모드 |
| `p` | 빠른 열기 (파일 퍼지 검색) |
| `s` / `e` / `f` / `g` | 사이드바 Workspaces / Files / Search / Changes 탭 |
| `E` | 에디터 pane으로 포커스 (없으면 연다) |
| `:` | 명령 팔레트 |
| `d` | detach (데몬과 에이전트는 계속 실행) |
| `?` | 도움말 |

REVIEW 모드 키

| 키 | 동작 |
|---|---|
| `Tab` | 범위 전환 (미커밋 / 브랜치 / 이번 턴) |
| `j k` / `n N` | 줄 이동 / 다음·이전 hunk |
| `]` `[` | 다음·이전 파일 |
| `V` | 줄 범위 선택 |
| `c` | 코멘트 작성 (선택 범위 또는 현재 줄) |
| `e` / `D` | 코멘트 수정 / 삭제 |
| `S` | 코멘트 묶음을 에이전트에게 전송 |
| `s` | unified ↔ side-by-side |
| `o` | 에디터 pane에서 현재 줄 열기 |
| `q` | 리뷰 종료 |

마우스: pane·사이드바 클릭으로 포커스, 휠은 pane이 마우스 보고를 켜지 않았을 때 스크롤백으로 쓴다.

## 4. 리뷰 화면

```
┌ Review: myapp/feat-login ── [미커밋] 브랜치  이번턴 ── 코멘트 2 (미전송) ┐
│ M src/auth/login.rs  +12 -3 │ 40   fn login(req: Request) -> Resp {      │
│ A src/auth/token.rs  +40    │ 41 -   let t = req.header("x").unwrap(); │
│ M Cargo.toml         +1     │ 41 +   let token = req.header("x-token") │
│                             │ 42 +       .unwrap();                    │
│                             │    💬 unwrap 대신 401 반환               │
├─────────────────────────────┴───────────────────────────────────────┤
│ c 코멘트  S 전송(→claude)  o 에디터  Tab 범위  q 닫기                 │
└─────────────────────────────────────────────────────────────────────┘
```

## 5. 한국어 입력 (1급 요구사항)

TUI에서 한글 조합(IME)은 **사용자의 터미널 앱**이 처리한다. 우리가 지켜야 할 것은 다음과 같다.

1. **하드웨어 커서를 포커스 pane의 커서 위치에 정확히 둔다.** 매 프레임 `Frame::set_cursor_position`. 터미널 앱은 이 위치에 조합 중인 글자를 그린다. 위치가 틀리면 Orca #38889처럼 조합 글자가 엉뚱한 곳에 나온다.
2. **와이드 문자 폭을 일관되게 계산한다.** VT 에뮬레이터와 ratatui 위젯이 같은 폭 규칙(`unicode-width`)을 써야 한글 뒤 커서가 어긋나지 않는다.
3. **키 이벤트를 가공하지 않고 전달한다.** 조합 완료 문자열은 crossterm에서 `Char` 이벤트로 들어오며, 그대로 UTF-8로 인코딩해 PTY로 보낸다.
4. **붙여넣기는 crossterm 브래킷 붙여넣기 이벤트로 받는다.** 한 덩어리로 전달하고, 대상 앱이 2004 모드일 때만 다시 감싼다.

검증 매트릭스 (M1 완료 조건)

| 터미널 | 시나리오 |
|---|---|
| Ghostty, iTerm2, WezTerm, Terminal.app (macOS 기본 한글 입력기) | 조합 중 Space / Enter / 방향키 / Backspace, 조합 중 pane 전환, 조합 중 prefix 키, 긴 문장 붙여넣기, Claude Code 입력창에서 한글 입력 |

## 6. 렌더링

- 변경된 pane만 다시 그린다 (dirty 플래그). 프레임은 최대 60fps로 묶는다.
- 보이지 않는 탭의 pane은 VT 상태만 갱신하고 그리지 않는다.
- 터미널 위젯은 `alacritty_terminal` 그리드를 ratatui `Buffer` 셀로 옮기는 자체 위젯이다 (색, 굵게, 밑줄, 반전, 와이드 문자 처리).
- kitty keyboard protocol을 지원하는 터미널에서는 켜서 `Ctrl+Enter` 같은 조합을 구분한다.
