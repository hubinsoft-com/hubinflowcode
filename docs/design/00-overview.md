# HubInFlowCode 설계 개요

> 상태: 초안 v0.3 (2026-12-10). 이름은 HubInFlowCode, 실행 파일 이름은 `hfc`다.
> 근거 자료는 [../05-comparison.md](../05-comparison.md)와 도구별 분석 문서다.

## 1. 한 문장 정의

**VS Code를 대체하는** ADE. Rust 데몬 하나에 **VS Code처럼 생긴 Tauri 데스크톱 앱**과 **Herdr식 TUI**가 함께 붙는다. Finder나 `hfc open .`으로 폴더를 열면 Monaco 편집기·탐색기·검색·터미널·에이전트가 한 화면에 뜨고, 여러 CLI 코딩 에이전트를 worktree 단위로 격리해 병렬로 돌리며, **누가 내 손을 기다리는지 즉시 보여 주고, 변경을 화면 안에서 리뷰해 에이전트에게 되돌려 보낸다.**

## 2. 확정된 결정 (2026-12-10 사용자 답변)

| 항목 | 결정 |
|---|---|
| 언어 | Rust (데몬, TUI, Tauri 백엔드). GUI 웹뷰만 TypeScript |
| 클라이언트 | **Tauri GUI(주) + TUI(보조, SSH·터미널용)**, 같은 데몬·같은 프로토콜 |
| UI | **VS Code + Herdr** — VS Code의 워크벤치 구조·단축키, Herdr의 에이전트 상태 사이드바·터미널 1급 취급·detach ([08](08-gui.md)) |
| 원격·모바일 | 설계만 열어 두고 구현은 후순위 |
| 에이전트 지원 | PTY로 넓게 (임의 CLI 에이전트) |
| 해결할 불편 | ① 상태 파악 ② 리뷰/diff 흐름 ③ 무겁고 불안정 ④ 격리/환경 충돌 |
| 목적 | **VS Code 대체**. Finder 빠른 동작 "hfc에서 열기"와 `hfc open`으로 워크스페이스를 바로 띄운다 |
| 편집기 | GUI는 **Monaco**(VS Code 편집기) + 데몬이 중계하는 LSP. TUI는 터미널 에디터 pane (후순위) |
| 이름·prefix·git | `hfc` 유지, prefix `Ctrl+b`(변경 가능), git 저장소로 관리 |

## 3. 목표와 비목표

### 목표

1. **상태 가시성** — 모든 에이전트의 상태를 사이드바 한 곳에서 보고, 키 하나로 "다음에 내 손이 필요한 곳"으로 점프한다.
2. **터미널 안 리뷰 루프** — 턴 단위 diff를 보고 줄에 코멘트를 달아 에이전트에게 한 번에 보낸다. 직접 고칠 줄은 내장 에디터에서 바로 연다.
3. **가볍고 안정적** — Electron 대신 Tauri(시스템 웹뷰), 데몬 하나만 존재, 보이는 터미널만 렌더링, 클라이언트가 죽어도 에이전트는 산다.
4. **진짜 격리** — worktree에 더해 포트·환경변수·서비스·DB/Docker 이름까지 워크스페이스별로 분리한다.
5. **에이전트 무관** — 어떤 CLI 에이전트든 PTY로 돌리고, 아는 에이전트(Claude Code, Codex)는 훅으로 더 정확하게 다룬다.
6. **VS Code 없이 하루 작업이 끝난다** — 폴더 열기, 파일 탐색, 빠른 열기, 전체 검색, 편집(LSP 포함), 터미널, 변경 리뷰를 hfc 안에서 한다.

### 비목표 (MVP 기준)

- 자체 텍스트 에디터 엔진 — Monaco를 쓴다.
- 디버거.
- 공식 프로토콜 어댑터(Agent SDK, app-server)로 대화를 구조화하는 채팅 UI — PTY가 기본이다. 확장 지점만 남긴다.
- 모바일 앱, 릴레이, 클라우드 VM.
- 플러그인 마켓.

## 4. 각 ADE에서 가져오는 것

| 출처 | 가져오는 것 | 설계 문서 |
|---|---|---|
| Herdr | 에이전트 상태 사이드바와 TUI의 조작감, PTY를 소유하는 Rust 데몬 + 얇은 클라이언트, detach/attach, 5단계 상태 머신과 계층 전파, 화면 규칙(TOML) + `explain`, 에이전트가 쓰는 제어 CLI(spawn/send/wait) | [01](01-architecture.md), [02](02-agent-runtime.md) |
| Orca | 훅 기반 상태 감지, "완료 후 미확인" 상태, 알림 벨 → pane 점프, worktree 부트스트랩(include 복사·공유 디렉터리 symlink), 줄 코멘트 일괄 전송, CI 실패 재전송 | [02](02-agent-runtime.md), [03](03-workspace.md), [04](04-review.md) |
| T3 Code | 턴 단위 diff 범위, 턴별 체크포인트(숨은 git ref), 상태 저장소와 이벤트 로그 분리, 클라이언트-서버 타입 계약 공유 | [01](01-architecture.md), [04](04-review.md) |
| VS Code | 워크벤치 구조(활동 바·사이드바·편집기 그룹·패널·상태 표시줄), Monaco, 단축키·키 설정 형식, `code .`식 열기 | [07](07-vscode-replacement.md), [08](08-gui.md) |
| Paseo | 레포 루트 설정 파일로 setup/teardown·서비스 정의, **포트 자동 배정**, handoff/loop(verifier) 패턴, Schedule/Heartbeat (후순위) | [03](03-workspace.md), [06](06-roadmap.md) |

## 5. 경쟁 도구의 약점에서 도출한 원칙

1. **데몬은 하나만.** 소켓 경로당 잠금 파일을 두고, 구버전 데몬이 살아 있으면 새 데몬은 뜨지 않는다. (Orca의 데몬 세대 누수 방지)
2. **사용자 설정 파일을 건드리지 않는다.** 에이전트 훅은 실행 시점에 CLI 플래그와 환경변수로만 주입한다. (Orca #9963 방지)
3. **자격 증명을 읽지 않는다.** 토큰 파일 접근 금지, 사용량 조회도 공식 CLI 출력으로만. (Paseo #12595 방지)
4. **로컬 바인딩만.** 데몬은 Unix 소켓(권한 0600)만 연다. TCP는 원격 단계에서 명시적으로 켠다.
5. **텔레메트리·자동 업데이트 없음.**
6. **"완료"는 근거가 있어야 한다.** 상태마다 출처(훅/화면 규칙/추정)와 신뢰도를 기록하고 UI에 표시한다. (Herdr 오판, Paseo #6189 방지)
7. **한국어 입력을 1급 검증 항목으로.** TUI는 와이드 문자 폭과 커서 위치, GUI는 WKWebView에서 Monaco·xterm.js의 조합 처리를 테스트에 포함한다. (Orca IME 버그 방지)
8. **프로토콜 버전 협상.** 클라이언트와 데몬은 접속 시 버전을 교환하고, 맞지 않으면 명확한 안내를 낸다. (Paseo 버전 불일치, T3 V1/V2 단절 방지)

## 6. 문서 구성

| 문서 | 내용 |
|---|---|
| [01-architecture.md](01-architecture.md) | 프로세스 모델, 크레이트 구성, 프로토콜, 저장소 |
| [02-agent-runtime.md](02-agent-runtime.md) | PTY·터미널 에뮬레이션, 상태 감지 엔진, 에이전트 프로필, 세션 복원 |
| [03-workspace.md](03-workspace.md) | 워크스페이스·worktree, `hfc.toml`, 포트·환경 격리, 서비스 |
| [04-review.md](04-review.md) | diff 범위, 줄 코멘트, 체크포인트, 에디터 연결 |
| [05-tui.md](05-tui.md) | Herdr식 TUI — 화면 구성, 모드, 단축키, 한국어 입력 |
| [06-roadmap.md](06-roadmap.md) | 마일스톤, 확장 지점, 열린 질문 |
| [07-vscode-replacement.md](07-vscode-replacement.md) | VS Code 기능 대응, `hfc open`, 창 라우팅, Finder 통합, TUI 에디터 pane |
| [08-gui.md](08-gui.md) | Tauri GUI 워크벤치 — 화면 구성, 창 모델, 단축키, Monaco·LSP·xterm.js, 한국어 입력 |
