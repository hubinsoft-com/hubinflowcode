# 4개 ADE 비교와 통합 방향

> 조사 기준일 2026-12-10. 도구별 상세는 [01-orca](01-orca.md), [02-t3code](02-t3code.md), [03-herdr](03-herdr.md), [04-paseo](04-paseo.md) 참고.

## 1. 한눈에 보기

| | Orca | T3 Code | Herdr | Paseo |
|---|---|---|---|---|
| 정체성 | 기능 최다 "에이전트 IDE" | 프로토콜 기반 "에이전트 컨트롤 플레인" | 터미널 소유 "에이전트용 tmux" | 셀프호스트 데몬 "에이전트 오케스트레이터" |
| 개발 주체 | Stably AI (YC) | T3 Tools (Theo) | Can Celik (시드 600만 달러) | 1인 (Mo Boudra) |
| 라이선스 | MIT | MIT (상표 제외) | Apache-2.0 | Apache-2.0 |
| 주 형태 | Electron 데스크톱 | Electron·웹·모바일 | Rust TUI (+ 데스크톱 앱) | Electron·네이티브 모바일·웹·CLI |
| 스택 | TS/React/node-pty/xterm.js | TS/Effect/React/Node SQLite | Rust | TS/Expo/Electron (+ Elixir 릴레이) |
| 에이전트 연결 | **PTY 래핑** (+ ACP 채팅 모드) | **프로토콜/SDK 어댑터** (app-server, Agent SDK, ACP) | **PTY 소유** + 화면 규칙·OSC 7501 | **CLI 래핑** + ACP |
| 지원 에이전트 수 | 34종 + 임의 CLI | 10종 이상 + ACP | 22종 감지 | 10종 + ACP 약 38종 |
| 상태 감지 | 에이전트 설정에 훅 설치 | 프로토콜 이벤트 | 화면 규칙 / 자가 보고 | 데몬 관리 |
| 병렬 격리 | worktree + symlink·include·APFS clone | worktree (+ 다중 레포) | worktree 명령 (자동 아님) | worktree + **포트 자동 배정·서비스** |
| 상태 저장 | userData + journal | **이벤트 소싱 SQLite** | 서버 메모리 + 레이아웃 복원 | `~/.paseo` 파일 |
| Diff/리뷰 | ◎ 줄 코멘트 일괄 전송, 3-way, 이미지 비교 | ◎ 턴 단위 diff, 줄 코멘트 칩 | ✕ 없음 | ○ Changes 뷰, 리뷰 에이전트 권장 |
| 체크포인트/되돌리기 | 미확인 | ◎ 턴별 git ref | ✕ | 미확인 |
| Git/PR | ◎ PR·CI 재전송, 이슈 트래커 연동 | ◎ 원클릭 PR, stacked PR, PR Watch | ✕ | ○ 텍스트 생성, checkout-pr |
| 원격·모바일 | ○ SSH / Remote Server / Cloud VM, 모바일 | ◎ 서버 1 + 다중 클라이언트, T3 Connect (비E2E) | ○ SSH 멀티 머신, 모바일 (SSH 직결) | ◎ **E2E 릴레이**, 네이티브 모바일, 폰 승인 |
| 멀티에이전트 | coordinator-worker (실험) | `delegate_task`, 서브에이전트 패널 | 소켓 API (`send`/`wait`) | **MCP + handoff/advisor/committee/loop** |
| 자동화 | Bots (Slack·Linear·Sentry 등) | Workflows(Labs), PR Watch | 없음 | **Schedule / Heartbeat / Hub** |
| 내장 브라우저 | ◎ + Design Mode | ○ | ✕ | ○ (데스크톱만) |
| 확장성 | 플러그인 | MCP 연결 | 플러그인 마켓 2,000+, 모드 | **플러그인 API 가장 넓음** (UI·훅·RPC) |
| 텔레메트리 | 기본 켜짐 | — | TUI 없음 / 앱 기본 켜짐 | 없음 |
| 성숙도 | v1.4, 이슈 7.4k | v0.1 베타, 이슈 1.8k | v0.9, 이슈 546 | v0.20, 이슈+PR 2.1k |
| 가장 큰 약점 | 자원·데몬 누수·**한국어 IME** | 베타 품질·마이그레이션 단절 | 리뷰/diff 부재·감지 오판 | 1인 유지보수·권한 버그·토큰 정책 리스크 |

◎ 강점 / ○ 있음 / ✕ 없음

## 2. 각 도구의 "베낄 만한 한 가지"

| 도구 | 핵심 강점 | 가져올 것 |
|---|---|---|
| **Orca** | 리뷰 루프와 기능 폭 | Annotate AI Diff(줄 코멘트 일괄 전송), CI 실패 재전송, PTY ↔ 채팅 모드 전환, worktree 부트스트랩 3종, 알림 벨 → pane 점프 |
| **T3 Code** | 구조 설계 | 프로토콜 어댑터 + capability 선언, 이벤트 소싱 상태, 턴 단위 diff·체크포인트, Queue/Steer 입력, PR Watch |
| **Herdr** | 가벼움과 상태 가시성 | 5단계 상태 머신 + 상위 계층 전파, 자가 보고 프로토콜(OSC) + 화면 규칙 보조, PTY 소유 데몬과 detach, OpenRPC 제어 API, 키보드 중심 조작 |
| **Paseo** | 오케스트레이션과 원격 | 데몬 + E2E 릴레이, `paseo.json` 서비스·포트 자동 배정, Schedule/Heartbeat, MCP로 ADE 노출, handoff/advisor/committee/loop 패턴, Agent profile |

## 3. 공통으로 드러난 문제 (새 ADE가 기회로 삼을 지점)

1. **worktree는 파일만 격리한다** — 포트·DB·Docker 충돌은 Paseo만 부분적으로 해결 (포트 배정). 컨테이너/DB 격리는 아무도 안 함.
2. **권한·보안 기본값이 느슨하다** — T3 기본 Full access, Orca 0.0.0.0 바인딩·공지 없는 훅 설치, Paseo 권한 모드 무시 버그, T3 Connect 비E2E. "안전한 기본값"이 차별점이 될 수 있다.
3. **자격 증명/정책 리스크** — Orca의 OAuth 복제 지적, Paseo의 Claude 토큰 직접 읽기 지적. 공식 CLI·SDK 경로만 쓰는 원칙이 필요하다.
4. **빠른 릴리스 → 회귀·버전 불일치·프로세스 누수** — Orca 데몬 세대 누수, Paseo 앱/데몬 버전 차이, T3 V1/V2 단절. 클라이언트-데몬 프로토콜 버전 협상과 프로세스 수거가 필수다.
5. **"완료"를 믿을 수 없다** — 화면 기반 감지 오판(Herdr), 서브에이전트 실행 중 성공 처리(Paseo). 상태는 자가 보고/프로토콜 이벤트로, 완료는 검증(verifier)으로.
6. **모델 전환 시 컨텍스트 손실** — T3에서 명시적 한계. handoff 브리핑(Paseo식)이 현실적 대안.
7. **한국어 입력** — Orca에 IME 버그가 다수 열려 있다. 한국어 사용자로서 직접 만드는 ADE라면 xterm.js/입력창 IME를 처음부터 검증 항목에 넣어야 한다.
8. **IDE 기능 공백** — LSP 없음(Orca), 멀티 윈도우 불가(Orca), 계정의 프로젝트별 고정 불가(Orca). 모두 사용자 요청 상위권.

## 4. 통합 ADE 방향 초안

> 아래는 조사 결과에서 도출한 출발점이다. 확정 전 결정이 필요한 항목은 5절에 정리했다.

### 4.1 아키텍처 골격

```
┌──────────── 클라이언트 (데스크톱 / 웹 / 모바일 / CLI / TUI) ────────────┐
│   얇은 클라이언트: 렌더링·입력만. 버전 협상 후 접속                         │
└───────────────▲──────────────────────────────────────────────────────────┘
                │ WebSocket RPC (타입 계약 공유, OpenRPC 스키마 export)
                │ 로컬: Unix 소켓 / 원격: E2E 릴레이(Noise) 또는 Tailscale
┌───────────────┴──────────── 데몬 (단일 진실 공급원) ─────────────────────┐
│  이벤트 소싱 저장소 (SQLite: events + projections + outbox)              │
│  Agent Adapter 계층                                                     │
│    ├ Protocol 어댑터: Codex app-server, Claude Agent SDK, ACP           │
│    └ PTY 어댑터: 임의 CLI (화면 규칙 + OSC 자가 보고로 상태 판정)          │
│  Workspace 매니저: worktree + paseo.json류 서비스·포트 배정·부트스트랩      │
│  Orchestrator: create/send/wait, notifyOnFinish, loop+verifier, 스케줄   │
│  MCP 서버: 위 기능을 에이전트에게 노출                                      │
│  Git/PR 서비스: 체크포인트, diff 범위, PR Watch                            │
└──────────────────────────────────────────────────────────────────────────┘
```

- **이중 어댑터**: 공식 프로토콜이 있는 에이전트는 T3식 어댑터로 (steering·rollback·승인 보존), 나머지는 Orca/Herdr식 PTY로. 어댑터가 capability를 선언하면 UI가 그에 맞춰 기능을 켜고 끈다.
- **상태 머신**: Herdr의 `working / blocked / done / idle / unknown` + Orca의 "완료 후 미확인". 계층(pane → workspace → project)으로 전파.

### 4.2 기능 우선순위 (MVP → 확장)

| 단계 | 기능 | 출처 |
|---|---|---|
| MVP | 데몬 + 데스크톱 클라이언트, Claude Code·Codex 어댑터 | T3, Paseo |
| MVP | worktree 워크스페이스 + `.worktreeinclude` + setup/teardown | Orca, Paseo |
| MVP | 상태 사이드바 + 알림 벨 → pane 점프 | Herdr, Orca |
| MVP | 턴 단위 diff + 줄 코멘트 일괄 전송 | T3, Orca |
| MVP | 한국어 IME 검증 | Orca의 교훈 |
| 2단계 | 턴별 체크포인트·되돌리기 (용량 관리·끄기 옵션 포함) | T3 |
| 2단계 | 서비스 정의·포트 자동 배정 | Paseo |
| 2단계 | MCP 오케스트레이션 + handoff / advisor / loop(verifier) | Paseo, Herdr |
| 2단계 | PR 생성·PR Watch·CI 실패 재전송 | T3, Orca |
| 3단계 | E2E 릴레이 + 모바일 승인 | Paseo |
| 3단계 | Schedule / Heartbeat, 외부 트리거(Linear·Slack) | Paseo, Orca |
| 3단계 | PTY 어댑터로 임의 CLI 확장, 플러그인 API | Orca, Herdr, Paseo |

### 4.3 기본값 원칙 (경쟁 도구의 약점에서 도출)

- 권한 기본값은 Supervised. Full access는 워크스페이스 단위로 명시적으로만.
- 데몬은 `127.0.0.1`/Unix 소켓만. 원격은 E2E 릴레이 또는 사용자가 켠 Tailscale.
- 텔레메트리·자동 업데이트 기본 꺼짐.
- 에이전트 설정 파일을 수정해야 하면 사용자에게 diff를 보여 주고 동의를 받는다.
- 자격 증명은 공식 CLI/SDK 경로로만 사용, 토큰 파일 직접 읽기 금지.
- 클라이언트-데몬 프로토콜 버전 협상, 데몬 업그레이드 시 이전 세대 프로세스 수거.

## 5. 결정이 필요한 질문

1. **형태** — 데스크톱 GUI(Electron/Tauri) 중심인가, Herdr처럼 TUI 중심인가, 둘 다인가?
2. **스택** — 데몬을 TypeScript(T3·Paseo·Orca 생태계, SDK 재사용 쉬움)로 할지 Rust(Herdr, 가볍고 PTY 성능)로 할지.
3. **지원 에이전트 범위** — 처음엔 Claude Code·Codex 2종만 프로토콜 어댑터로 깊게 갈지, PTY로 넓게 갈지.
4. **원격·모바일 필요 여부** — 필요하면 처음부터 데몬/클라이언트 분리와 E2E 릴레이를 설계에 넣어야 한다.
5. **"기존 ADE가 불편한 점"** — 지금 쓰는 도구(로컬에 Paseo 스킬이 설치돼 있음)에서 구체적으로 무엇이 불편한지가 우선순위를 가장 크게 바꾼다.
