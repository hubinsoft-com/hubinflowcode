# 01. 아키텍처

## 1. 프로세스 모델

```
 ┌──────────────────────┐  ┌─────────────┐  ┌──────────────────┐  ┌─────────────────────┐
 │ HubInFlowCode.app    │  │  hfc (TUI)  │  │ hfc open/agent.. │  │ Finder 빠른 동작      │
 │ Tauri: Rust 측 + 웹뷰  │  │  Herdr식 보조 │  │  CLI (에이전트도 씀)│  │ → hfc open "$@"     │
 │ (Monaco, xterm.js)   │  │             │  │                  │  │                     │
 └──────┬───────────────┘  └──────┬──────┘  └────────┬─────────┘  └──────────┬──────────┘
        └────────────────┴──────────┬───────┴───────────────────────┘
                                    │ Unix 소켓 ~/.hfc/hfc.sock (0600)
                                    │ 프레임: JSON-RPC 제어 + PTY·LSP 바이트 스트림
 ┌──────────────────────────────────┴───────────────────────────────────────────┐
 │                               hfcd (데몬, 단일 인스턴스)                        │
 │  ┌──────────────┐ ┌───────────────┐ ┌──────────────┐ ┌──────────────────────┐ │
 │  │ RPC 서버      │ │ Session 매니저 │ │ Status 엔진   │ │ Workspace 매니저      │ │
 │  │ 구독·브로드캐스트│ │ PTY + VT 상태  │ │ 훅·규칙·추정   │ │ worktree·포트·서비스  │ │
 │  └──────────────┘ └───────────────┘ └──────────────┘ └──────────────────────┘ │
 │  ┌──────────────┐ ┌───────────────┐ ┌──────────────────────────────────────┐ │
 │  │ Git 서비스    │ │ Notifier      │ │ Store (SQLite: 상태 테이블 + 이벤트 로그) │ │
 │  └──────────────┘ └───────────────┘ └──────────────────────────────────────┘ │
 │  ┌──────────────┐ ┌───────────────┐ ┌──────────────────────────────────────┐ │
 │  │ FS 서비스     │ │ LSP 중계       │ │ Search (ignore·nucleo·grep-searcher) │ │
 │  │ 읽기·쓰기·감시 │ │ 창별 언어 서버  │ │ 파일 트리·빠른 열기·전체 검색           │ │
 │  └──────────────┘ └───────────────┘ └──────────────────────────────────────┘ │
 └──────────────────────────────────────────────────────────────────────────────┘
        │ fork/exec (PTY)                         │ hook 이벤트 (`hfc hook ...` → 소켓)
 ┌──────┴───────┐ ┌──────────────┐ ┌──────────────┐
 │ claude       │ │ codex        │ │ 임의 CLI/셸   │
 └──────────────┘ └──────────────┘ └──────────────┘
```

- **데몬(hfcd)이 단일 진실 공급원**이다. PTY, 자식 프로세스, 터미널 화면 상태, 워크스페이스, 상태 판정을 모두 소유한다.
- **클라이언트는 얇다.** 렌더링과 입력 전달만 한다. 클라이언트가 죽거나 detach해도 에이전트는 계속 돈다.
- 클라이언트는 둘이다. **주 화면은 Tauri 앱**(VS Code + Herdr, [08](08-gui.md)), **보조 화면은 TUI**(Herdr식, [05](05-tui.md))다. 둘은 같은 프로토콜을 쓰고 동시에 붙을 수 있다.
- Rust 실행 파일은 `hfc` 하나다. `hfc tui`는 TUI, `hfc daemon`은 데몬, 나머지 서브커맨드는 CLI다. 앱 번들 안에도 같은 `hfc`가 들어간다. 클라이언트(앱·TUI)를 띄울 때 데몬이 없으면 자동으로 띄운다.
- 파일 읽기·쓰기, 검색, 언어 서버도 **데몬 쪽**에서 돈다. 클라이언트가 파일 시스템에 직접 손대지 않으므로 SSH 원격이 생겨도 클라이언트 코드가 바뀌지 않는다.
- 에이전트가 호출하는 훅도 같은 바이너리(`hfc hook ...`)다. 별도 스크립트를 설치하지 않는다.

## 2. 크레이트 구성 (Cargo workspace)

```
crates/
  hfc-proto/    # 프로토콜 타입, 프레이밍, 버전 상수. 데몬·클라이언트·훅이 공유 (serde, schemars)
  hfc-daemon/   # 데몬 본체: session, status, workspace, git, store, notifier, rpc
  hfc-client/   # 데몬 연결 클라이언트 라이브러리 (TUI와 Tauri 백엔드가 공유)
  hfc-tui/      # ratatui 클라이언트: 레이아웃, 터미널 위젯, 리뷰 모드
  hfc/          # 바이너리: clap 서브커맨드 → daemon / tui / cli / hook 진입점
apps/
  desktop/      # Tauri v2 앱
    src-tauri/  #   Rust 측: hfc-client로 데몬에 연결, invoke·Channel로 웹뷰에 중계
    src/        #   웹뷰: React + TypeScript + Vite, Monaco, xterm.js, dockview
```

Rust 크레이트 5개와 앱 1개로 시작한다. 모듈이 커지면 그때 나눈다 (예: `hfc-term`으로 터미널 에뮬레이션 분리).

### 주요 의존성 후보

| 용도 | 크레이트 | 선택 이유 |
|---|---|---|
| 비동기 런타임 | `tokio` | 소켓·프로세스·타이머 표준 |
| PTY | `portable-pty` | WezTerm 출신, macOS/Linux/Windows(ConPTY) 지원 |
| VT 에뮬레이션 | `alacritty_terminal` | Zed가 쓰는 검증된 구현, 와이드 문자·스크롤백 처리. 대안 `vt100`(단순하지만 기능 적음) |
| TUI | `ratatui` + `crossterm` | 사실상 표준, kitty keyboard protocol 지원 |
| GUI 셸 | `tauri` v2 (+ single-instance 플러그인) | 시스템 웹뷰라 Electron보다 가볍고 백엔드가 Rust |
| TS 타입 생성 | `ts-rs` | Rust 프로토콜 타입 → 웹뷰 TypeScript 타입 |
| 저장소 | `rusqlite` (bundled) | 단일 파일, 외부 의존 없음 |
| 직렬화 | `serde`, `serde_json`, `toml` | 프로토콜·설정 |
| 스키마 | `schemars` | 프로토콜 JSON Schema 생성 → ts-rs와 함께 웹뷰·외부 도구 지원 |
| CLI | `clap` | 서브커맨드 |
| 알림 | `notify-rust` | macOS/Linux OS 알림 |
| 로깅 | `tracing` | 데몬 로그 `~/.hfc/logs/` |
| 파일 감시 | `notify` | 파일 트리 갱신, 에디터 reload, diff 갱신 |
| 파일 순회 | `ignore` | .gitignore를 반영한 파일 목록 (ripgrep과 같은 구현) |
| 퍼지 매칭 | `nucleo` | 빠른 열기 (Helix가 쓰는 매처) |
| 전체 검색 | `grep-searcher`, `grep-regex` | ripgrep 라이브러리 |

Git은 MVP에서 **`git` CLI를 호출**한다. 사용자 git 설정·훅·자격 증명을 그대로 따르기 위해서다. 성능 문제가 확인되면 읽기 전용 작업(status, diff)만 `gix`로 옮긴다.

## 3. 프로토콜

### 3.1 전송

- 기본은 Unix 소켓 `~/.hfc/hfc.sock`, 권한 0600이다. TCP는 열지 않는다.
- 전송 계층은 트레이트로 추상화한다. 원격 단계에서 `ssh host hfc attach --stdio`(SSH 표준입출력 터널)를 같은 프레임으로 붙인다. Herdr의 `--remote`와 같은 방식이고 포트 개방이 필요 없다.

### 3.2 프레이밍

```
[u32 길이(BE)][u8 종류][payload]
 종류 0 = JSON-RPC 2.0 메시지 (요청·응답·알림)
 종류 1 = PTY 출력  : [u64 session_id][바이트...]   데몬 → 클라이언트
 종류 2 = PTY 입력  : [u64 session_id][바이트...]   클라이언트 → 데몬
 종류 3 = 스트림    : [u64 stream_id][바이트...]    양방향 (LSP stdio 중계 등)
```

제어는 JSON이라 디버깅과 타 언어 구현이 쉽고, 터미널 바이트는 JSON 인코딩 비용 없이 바이너리로 흐른다.

### 3.3 핸드셰이크

```jsonc
// 클라이언트 → 데몬 (첫 메시지)
{"jsonrpc":"2.0","id":1,"method":"hello","params":{"proto":1,"client":"tui","build":"0.1.0"}}
// 데몬 → 클라이언트
{"jsonrpc":"2.0","id":1,"result":{"proto":1,"daemon_build":"0.1.0","pid":4242}}
```

- `proto` 메이저가 다르면 연결을 거절하고 "`hfc daemon restart` 필요, 실행 중 에이전트 N개 종료됨" 안내를 보낸다.
- 데몬 재시작은 사용자가 명시적으로만 한다. 자동 업데이트·자동 재시작은 하지 않는다.

### 3.4 주요 메서드 (초안)

| 영역 | 메서드 |
|---|---|
| 구독 | `subscribe(topics)` → `event` 알림 (상태 변경, 세션 생성/종료, 워크스페이스 변경) |
| 프로젝트 | `project.add / list / remove` |
| 워크스페이스 | `workspace.create / list / archive / open_in_editor` |
| 세션 | `session.spawn(workspace, profile, cmd?) / attach / detach / resize / kill / list` |
| 세션 입력 | `session.send_text(text, submit)` — 브래킷 붙여넣기로 감싸 전송 |
| 상태 | `status.get / explain(session)` / `attention.next()` |
| 리뷰 | `review.diff(workspace, scope) / comment.add / comment.list / review.submit(session)` |
| 열기 | `open(path, new_branch?, agent?, target?, new_window?)` — `hfc open`·Finder 진입점 ([07 §3](07-vscode-replacement.md)) |
| 파일 | `files.tree / files.find(query) / files.search(pattern, globs)` / `fs.create / rename / delete` |
| 파일 I/O | `fs.read(path) → {content, etag}` / `fs.write(path, content, if_etag)` — etag가 다르면 충돌로 거절 (에이전트가 그사이 고친 경우) / `fs.watch` 이벤트 |
| 편집기 | `editor.open(workspace, path, line?, col?)` — GUI는 Monaco 탭, TUI는 에디터 pane으로 연다 |
| LSP | `lsp.start(workspace, language) → stream_id` / `lsp.stop` — 언어 서버 stdio를 종류 3 프레임으로 중계 |
| UI | `ui.open_workspace` / `ui.focus_workspace` 이벤트 — `hfc open`이 떠 있는 클라이언트를 전환할 때 |
| 체크포인트 | `checkpoint.list / restore` (2단계) |
| 훅 | `hook.report(session, source, event, payload)` |

`schemars`로 생성한 스키마를 `hfc schema` 명령으로 출력한다. 에이전트와 외부 도구가 이것을 보고 데몬을 조작할 수 있다 (Herdr `hc schema` 참고).

### 3.5 attach 흐름

1. 클라이언트가 `session.attach(id, cols, rows)`를 호출한다.
2. 데몬은 VT 상태에서 **현재 화면 스냅샷을 ANSI 시퀀스로 재구성**해 PTY 출력 프레임으로 먼저 보낸다.
3. 이후 PTY 원본 바이트를 그대로 스트리밍한다.
4. 클라이언트는 자기 VT 에뮬레이터에 바이트를 넣어 그린다.

스냅샷 + 원본 바이트 방식이라 TUI(`alacritty_terminal`)든 GUI(xterm.js)든 같은 스트림을 쓸 수 있다. 데몬과 클라이언트가 둘 다 파싱하는 비용은 감수한다.

## 4. 저장소

경로는 `~/.hfc/` 아래다.

```
~/.hfc/
  hfc.sock            # 데몬 소켓
  hfcd.lock           # 단일 인스턴스 잠금 (pid, proto 버전 기록)
  state.db            # SQLite
  config.toml         # 사용자 전역 설정 (키맵, 에이전트 프로필, 알림)
  rules/              # 사용자 화면 규칙 덮어쓰기 (<agent>.toml)
  logs/               # 데몬 로그, 세션별 출력 로그(선택)
  worktrees/<repo>/<slug>/   # 기본 worktree 위치
```

### 4.1 테이블 (초안)

| 테이블 | 내용 |
|---|---|
| `projects` | id, name, repo_root, default_base |
| `workspaces` | id, project_id, slug, branch, path, kind(local/worktree), state(active/archived), created_at |
| `sessions` | id, workspace_id, kind(agent/shell/editor/service), profile, argv, cwd, pid, agent_session_id(훅으로 수집), status, status_source, started_at, ended_at, exit_code |
| `port_leases` | workspace_id, port, name |
| `comments` | id, workspace_id, file, line_range, side, body, state(draft/sent), sent_to_session |
| `checkpoints` | id, session_id, turn, git_ref, created_at (2단계) |
| `events` | 추가 전용 로그 — seq, ts, kind, entity, payload(JSON) |

현재 상태는 일반 테이블에 두고, 변경 이력은 `events`에 추가만 한다. T3처럼 완전한 이벤트 소싱(프로젝션 재생)은 하지 않는다. 타임라인·알림 목록·디버깅에는 이 정도면 충분하고 구현이 훨씬 단순하다.

## 5. 데몬 생명주기와 안정성

- **단일 인스턴스**: `hfcd.lock`에 `flock`. 잠금을 못 잡으면 기존 데몬에 붙는다.
- **자식 프로세스 수거**: 세션은 자기 프로세스 그룹으로 띄운다. kill 시 그룹 전체에 SIGTERM → 유예 → SIGKILL. 데몬 시작 시 지난 실행의 고아 pid를 `sessions` 테이블에서 찾아 정리한다.
- **크래시 격리**: 세션별 tokio 태스크. 한 세션의 파서 패닉이 데몬 전체를 죽이지 않도록 `catch_unwind` 경계를 둔다.
- **백프레셔**: 느린 클라이언트 때문에 PTY 읽기가 막히지 않게 클라이언트별 송신 버퍼에 상한을 두고, 넘치면 해당 클라이언트에 재동기화(스냅샷 재전송)를 요청한다.
- **자원 목표**: 데몬 유휴 RSS 30MB 이하, 에이전트 10개 동시 출력 시 CPU 5% 이하 (측정 기준은 마일스톤 M1에서 정한다).
- **데몬 재시작 시**: 프로세스는 살릴 수 없다(PTY 마스터 fd가 데몬에 있음). 레이아웃과 세션 메타데이터를 복원하고, 재개 가능한 에이전트는 재개 명령을 제안한다 ([02 §5](02-agent-runtime.md)).
