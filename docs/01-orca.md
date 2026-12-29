# Orca 분석

> 조사 기준일 2026-12-10. 확인하지 못한 내용은 "미확인"으로 표시했다.
> 대상은 **stablyai/orca** (orca.dev)이다. 동명 프로젝트 `orca-cli/orca`(Go CLI), `VirtusLab/orca`(Scala 워크플로 도구), `echoVic/orca-agent`(코딩 에이전트 자체)는 제외했다.

## 1. 개요

| 항목 | 내용 |
|---|---|
| 개발 | Lovecast Inc. d/b/a Stably AI (YC, 샌프란시스코) |
| 라이선스 | MIT |
| 형태 | Electron 데스크톱 중심 + 모바일(iOS/Android) + 웹 클라이언트 + 헤드리스 서버(`orca serve`) + Orca CLI |
| 기술 스택 | Electron 45, React 19, TypeScript, electron-vite, Zustand, Tailwind 4, Monaco, xterm.js 6, **node-pty**, ssh2, `@anthropic-ai/claude-agent-sdk`. 일부 Rust/Swift/Kotlin 네이티브 헬퍼. pnpm 모노레포 |
| 플랫폼 | macOS(Apple Silicon/Intel), Windows, Linux(AppImage, AUR), iOS, Android. 원격: SSH 호스트, Remote Orca Server, 워크스페이스별 Cloud VM(실험) |
| 지원 에이전트 | README 기준 34종 (Claude Code, Codex, Grok, Cursor, Copilot, OpenCode, Amp, Antigravity, Pi, Goose, Cline, Droid, Kiro, Qwen Code, Devin 등) + "any CLI agent" |
| 가격 | 무료. 본인 구독·본인 머신 사용. Enterprise는 문의 (유료 기능 미확인) |
| 버전 | 데스크톱 v1.4.304 (2026-12-10). 하루 여러 번 릴리스 |
| 활동성 | 별 약 171k, 포크 11k, 커밋 약 30k, 열린 이슈 약 7.4k, 열린 PR 약 5.2k. 저장소 생성 2026-03-17 |

## 2. 핵심 아키텍처

- **터미널 모드(기본) = PTY 래핑**: 각 에이전트는 node-pty 위의 실제 CLI로 돌고 xterm.js로 그린다. PTY는 버전이 붙은 별도 터미널 데몬(`daemon-vNN`)이 소유해 UI와 분리된다. kitty keyboard protocol 지원.
- **상태 감지 = 훅**: 작업 중 / 입력 대기 / 완료 / 완료 후 미확인 4상태. Orca가 각 에이전트 설정 파일에 관리용 훅을 설치한다 (세부 구현 미확인).
- **Chat UI 모드 = ACP 구조화 세션**: Orca가 프로세스와 세션 ID를 관리하고 트래픽을 journal에 남겨 재개·복구한다. 같은 탭에서 터미널 ↔ 채팅을 `Cmd+Shift+J`로 전환.
- **실행 위치 선택**: 로컬 / SSH(원격에 관리형 서버 자동 설치, UI·diff는 노트북) / Remote Orca Server(서버가 프로젝트·worktree·터미널·에이전트 소유, 데스크톱·웹·모바일은 클라이언트).
- **병렬 격리 = worktree-native**: 작업마다 `git worktree add`, 브랜치명은 워크스페이스명·연결 이슈에서 생성. gitignore 파일 처리 3종
  - `orca.yaml`의 `worktree.sharedDirectories` → `node_modules` 등 심볼릭 링크
  - `.worktreeinclude` → `.env` 등 복사
  - 사용자별 Shared Paths → APFS clone
  - setup/archive 스크립트 지원. **포트·DB는 격리하지 않음.**
- **상태 저장**: userData 디렉터리(프로젝트·워크스페이스·설정·SSH 타깃·암호화된 계정 세션), 채팅은 journal, 봇 메모리는 `SOUL.md`/`MEMORY.md`. 저장 엔진 미확인.

## 3. 주요 기능

- worktree별 멀티 에이전트 병렬 실행. 같은 작업을 Claude와 Codex에 동시에 맡겨 비교.
- Chat UI ↔ 원본 CLI 터미널 전환 (컨텍스트 유지).
- **Orchestration(실험)**: coordinator가 Run/Task를 만들고 `orca orchestration worker-start --agent codex`로 worker 실행. inbox 메시지(`worker_done`, `ask`, `escalation`), 의존성 그래프, decision gate, 중첩 깊이 기본 4.
- **Orca Bots**: Slack, Linear, GitHub, Gmail, Google Calendar, Sentry, Vercel, Notion, webhook에서 작업을 받아 테스트된 PR로 반환. 스케줄·트리거, Markdown 메모리.
- **리뷰**
  - staged·unstaged·untracked 통합 diff, 이미지 비교(side-by-side / swipe / onion-skin), 3-way 충돌 해결.
  - **Annotate AI Diff**: 줄별 코멘트를 모아 에이전트에 일괄 전송.
- **Git/GitHub**: 커밋 메시지·PR 초안 생성, PR·이슈·Actions 체크를 worktree에 연결, 실패 체크·리뷰 코멘트를 에이전트에 재전송. GitHub·Linear·Jira·GitLab 항목에서 바로 워크스페이스 시작.
- worktree별 **내장 Chromium 브라우저**, **Design Mode**(요소 클릭 → HTML·스타일·셀렉터 복사), 모바일 에뮬레이터.
- **Orca CLI**: 에이전트가 worktree 생성, worker 실행, 브라우저·데스크톱 앱 조작, 자동화 예약을 직접 수행.
- 사용량 추적 + 다중 계정 (한도 도달 시 자동 전환), 플러그인(테마·에디터·언어·패널), 음성 받아쓰기, Computer Use, Monaco 에디터, 빠른 열기, 화면 분할.

## 4. UX 특징

- **레이아웃 3단**: 왼쪽 사이드바(프로젝트·worktree·세션·활동 표시) / 가운데 터미널·파일 탭 / 오른쪽 파일 탐색기·Markdown. 에이전트·터미널·브라우저·diff 모두 분할 가능.
- **워크플로우**: worktree 생성(이름 + 기준 ref, 백그라운드 생성) → 에이전트 실행·상태 칩 확인 → diff에 줄 코멘트 → 에이전트에 전송 → commit/push/PR → CI 실패 재전송 → 워크스페이스 삭제 또는 Sleep.
- **단축키** (macOS, 모두 재지정 가능)
  - `Cmd-T` 터미널 탭, `Cmd-W` 닫기, `Cmd-\` 오른쪽 분할, `Cmd-Shift-\` 아래 분할
  - `Cmd-Alt-T` 에이전트 탭, `Cmd+Option+A` 플로팅 터미널, `Cmd-F` 스크롤백 검색
  - `Cmd+Shift+J` 채팅 ↔ 터미널, `Cmd+Shift+A` 리뷰 노트, diff에서 `c` 코멘트·`F7`/`Shift+F7` 변경 이동
  - `Cmd+Shift+Backspace` 워크스페이스 삭제, `Ctrl+Tab` 최근 탭
- **알림**: 작업 중 → 대기 전환을 "완료"로 판단. 시스템 알림·소리, worktree 칩, 헤더 벨(전체 미확인 목록 → 클릭 시 해당 pane 이동), macOS Dock 배지, 모바일 푸시, 워크스페이스별 음소거, 카테고리별 소리.

## 5. 장점

1. **에이전트 무관 + 원본 그대로** — 30종 이상과 임의 CLI를 PTY로 래핑하므로 각 에이전트 고유 기능을 잃지 않는다.
2. **무료·MIT** — 본인 구독으로 추가 비용 없음.
3. **크로스플랫폼 + 원격 + 모바일** — Remote Server 구조로 노트북이 잠들어도 계속 돌고, 휴대폰으로 응답.
4. **완성된 리뷰 루프** — 줄 코멘트 일괄 전송, CI 실패·PR 코멘트 재전송 내장.
5. **기능 범위가 가장 넓음** — 내장 브라우저·Design Mode·봇·오케스트레이션·Cloud VM까지.
6. **커뮤니티 규모** — 9개월 만에 별 171k, 방치 위험 낮음.

## 6. 단점 / 한계

1. **성능·자원** — 높은 RAM/CPU(#10928), 갑작스런 느려짐(#6795, 댓글 55), 프리즈(#16038), 스크롤 끊김(#6144, #16137).
2. **데몬 누수(#9138)** — 업데이트마다 이전 세대 터미널 데몬이 남아 보이지 않는 Claude Code·MCP 프로세스가 쌓임.
3. **한국어 IME 버그 다수** — Windows 음절 누락(#41915), macOS 채팅 입력 조합 취소(#50201), Space 시 마지막 음절 깨짐(#49363), 조합 글자 위치 오류(#38889, #40211), 포커스 변경 시 자모 손실(#55067), 한글 중복·사라짐(#15192, 댓글 28).
4. **보안·투명성 우려** — #9963: 공지 없는 훅 설치, OAuth 자격 증명 복제, 데몬 0.0.0.0 바인딩, 권한 우회 플래그 실행 지적 (일부 "의도된 설계"로 닫힘). #11641 미설치 에이전트 훅 디렉터리 생성, #31895 브라우저 sidecar 전 인터페이스 수신. PostHog 텔레메트리 기본 켜짐(`DO_NOT_TRACK=1`로 끔).
5. **IDE 기능 약함** — Monaco에 LSP 없음(#3035, #961, #14872, #5247), 임베디드 VS Code 요청(#7754), Vim/Emacs 키맵 요청(#9699).
6. **멀티 윈도우 불가** — #6074 (반응 137, 최다 요청).
7. **계정 고정 불가** — 프로젝트/worktree별 Claude 계정 고정 요청 다수(#23227, #11557, #9496, #47020).
8. **커스텀 에이전트 프리셋 추가 불가** — 내장 에이전트 명령만 변경 가능(#2284).
9. **격리 한계** — 포트·DB·외부 서비스 미격리, Docker 샌드박스는 요청 단계(#13665).
10. **과도한 릴리스 주기 / 이슈 트래커 과부하** — 버전 고정 권고, 열린 이슈 7.4k·PR 5.2k.
11. HN·Reddit 실사용 후기는 미확인.

## 7. 한 줄 요약

30종 이상 CLI 에이전트를 PTY 그대로 worktree별로 병렬 실행하는 무료 MIT 크로스플랫폼 ADE. 원격 서버·모바일·봇·coordinator-worker 오케스트레이션까지 한 앱에 묶었다.

## 8. 새 ADE에 가져올 것

- **PTY 모드 ↔ 구조화(ACP) 모드 전환** — 에이전트 원본 기능과 구조화된 UI를 둘 다 제공.
- **worktree 부트스트랩 3종** (공유 디렉터리 symlink, `.worktreeinclude` 복사, APFS clone) + setup/archive 스크립트.
- **Annotate AI Diff**, 3-way 충돌 해결, CI 실패 재전송.
- **알림 설계**: 헤더 벨 미확인 목록 → 클릭 시 해당 pane 점프, Dock 배지, 워크스페이스별 음소거.
- **coordinator-worker 오케스트레이션**의 inbox 메시지 타입(`worker_done` / `ask` / `escalation`)과 decision gate.
- 다중 계정 + 한도 도달 시 자동 전환 (여기에 프로젝트별 고정까지 추가).
- 피할 것: 데몬 세대 누수, 한국어 IME 미검증, 공지 없는 설정 파일 변경·0.0.0.0 바인딩, 텔레메트리 기본 켜짐, 단일 윈도우 제약.

## 출처

- https://github.com/stablyai/orca · https://github.com/stablyai/orca/blob/main/docs/development.md
- https://orca.dev · /enterprise · /docs/model/worktrees · /docs/terminal · /docs/notifications · /docs/review/diff-viewer · /docs/review/annotate-ai-diff · /docs/cli/orchestration · /docs/ways-to-run · /docs/settings
- https://www.greptile.com/grepository/stablyai/orca/docs/agent-protocol-client-sessions
- https://www.ycombinator.com/companies/stably-ai-orca
- https://betterstack.com/community/guides/ai/orca-ai/ · https://vibecodinghub.org/blog/orca-review
- https://superset.sh/compare/orca-vs-conductor (경쟁사 자료)
- https://aitoolly.com/ai-news/article/2026-10-20-stablyai-unveils-orca-a-unified-multi-agent-platform-for-coordinating-coding-agents-across-multiple
- 이슈: https://github.com/stablyai/orca/issues/{6074, 9138, 9963, 10928, 6795, 2284, 11641, 31895, 41915, 50201, 49363, 38889, 15192, 7754, 3035}
