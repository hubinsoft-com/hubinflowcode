# T3 Code 분석

> 조사 기준일 2026-12-10. 확인하지 못한 내용은 "미확인"으로 표시했다.

## 1. 개요

| 항목 | 내용 |
|---|---|
| 개발 | T3 Tools, Inc. (Theo, Julius). 저장소 `pingdotgg/t3code` |
| 라이선스 | 소스는 MIT. "T3" 이름·로고·상표는 제외 (포크는 자체 브랜딩 필요) |
| 형태 | 데스크톱(Electron), 웹(app.t3.codes 또는 로컬 웹 UI), 모바일(iOS/Android), CLI(`t3`, `npx t3@latest`). 모두 **서버 하나에 붙는 클라이언트** |
| 기술 스택 | TypeScript 모노레포(pnpm, Vite) + Effect(Effect RPC, Effect Schema). 웹 React + shadcn 계열, 데스크톱 Electron, 모바일 React Native, 서버 Node + `node:sqlite`. 일부 Rust(`native/`) |
| 플랫폼 | macOS, Windows(WSL 포함), Linux(AppImage, .deb, Arch, Nix), iOS, Android, 웹. Intel Mac용 단독 `t3` 바이너리 없음 |
| 지원 에이전트 | Claude Code, Codex, OpenCode, Grok Build, Google Antigravity, Kiro, Pi, Muse Code, fx, ACP 호환 에이전트 전반 (일부 문서에 Cursor). 로컬 모델 미지원 |
| 가격 | 무료. 기존 Claude/ChatGPT 구독·API 키 사용. 원격 릴레이 T3 Connect는 호스트 3대까지 무료, T3 Chat 유료 연동 시 Pro 10대·Premier 100대 |
| 버전 | stable v0.1.15, nightly v0.1.16-nightly.20261210. 아직 0.x, 앱 이름 "T3 Code (Beta)" |
| 활동성 | 별 약 95.2k, 포크 16.2k, 열린 이슈 약 1.8k, main 커밋 17,939. 나이틀리가 하루 여러 번 (회당 54~118건 변경) |

출시 시점은 미확인 (2026-03-13에 v0.0.11 알파 리뷰가 있어 2026년 초 공개로 추정).

## 2. 핵심 아키텍처

- **서버-클라이언트**: `apps/server`가 에이전트 프로세스·터미널·Git·체크포인트·상태·파일을 모두 소유한다. 웹/데스크톱/모바일은 인증된 RPC로 조종만 한다. 데스크톱 앱은 서버를 내장한다. 어느 클라이언트에서도 같은 스레드가 보인다.
- **통신**: 인증된 `/ws` WebSocket 하나 위의 Effect RPC. 타입 계약은 `packages/contracts`.
- **에이전트 실행 — PTY가 아니라 프로토콜/SDK 어댑터** (`packages/provider-*`)
  - Codex: `codex app-server` (stdio JSON-RPC)
  - Claude Code: Claude Agent SDK
  - Antigravity, Grok Build: ACP / OpenCode, Cursor: 각 SDK / Pi, fx, Muse, Kiro: 각 CLI
  - 어댑터는 실제 지원 기능(fork, rollback, steering, subagent 등)만 선언한다. 미지원 권한 모드를 자동응답으로 흉내 내지 않는다.
  - 에이전트별 방식은 공식 문서엔 ACP 언급만 있고 나머지는 2차 출처 근거 (일부 미확인).
- **상태 저장 — 이벤트 소싱**: 이벤트·프로젝션·outbox를 한 트랜잭션으로 커밋, 부수효과는 커밋 후 워커가 실행. `~/.t3/userdata/statev2.sqlite`.
- **병렬 격리**: 스레드마다 현재 체크아웃 또는 새 git worktree 선택. 다중 저장소 프로젝트는 저장소마다 같은 브랜치의 worktree 생성. 포트·로컬 DB·Docker 이름은 공유됨. 정리 기능, macOS APFS copy-on-write(Labs).
- **체크포인트**: 턴마다 숨은 Git ref(`refs/t3/...`)로 스냅샷. "Edit from here"로 대화+파일 되돌리기 (파일 복원은 격리 worktree에서만).
- **원격**: LAN, Tailscale, SSH, T3 Connect(Cloudflare 릴레이). 코드·프롬프트는 호스트에서 모델 제공사로 직행.

## 3. 주요 기능

- **멀티 에이전트 한 UI**: 스레드 도중 모델 전환, 에이전트 간 작업 위임(`delegate_task`), 서브에이전트 사이드 패널.
- **Composer**
  - 실행 중 메시지를 Queue(다음 턴) 또는 Steer(진행 중 턴에 끼워 넣기).
  - `/` 명령, `$` 스킬, `@모델` 참조.
  - `/goal`: 목표 조건 충족까지 턴 반복 (Codex, Claude, OpenCode).
  - 첨부 메시지당 100개, 로컬/Tailscale이면 파일당 최대 2 GiB. 음성 받아쓰기.
- **권한 4단계**: Supervised / Auto-accept edits / Auto / Full access (새 스레드 기본값 Full access). git push 훅 실행 시 매번 확인. 관리자 정책으로 모드 제한.
- **Git 연동**
  - 스레드별 브랜치·worktree, 원클릭 commit/push/PR (제목·본문 AI 생성).
  - Draft / stacked / amend PR, 스택 전체 merge·rebase (GitHub만). "Publish Repository".
  - Issues·PR 페이지. **PR Watch**: 2분마다 PR을 확인해 CI 실패·리뷰·충돌 시 에이전트를 깨움.
- Diff 패널, 내장 터미널, 파일 브라우저/편집기, 내장 브라우저, 시뮬레이터/에뮬레이터 화면, HTML 렌더링, 스냅샷.
- **Workflows(Labs)**: TypeScript로 쓰는 장기 파이프라인. 트리거(스케줄, 웹훅, Issue/PR 생성), 사람 승인 `ask` 단계, 단계별 체크포인트. 단발 예약 작업 별도.
- 사용량 대시보드(API 요금 기준 추정 비용), 에이전트별 다중 계정(`CLAUDE_CONFIG_DIR` 분리).
- 외부 에이전트 MCP 연결, 1Password 연동, 백그라운드 서비스 모드, 프로젝트 설정 `t3.json`.

## 4. UX 특징

- **레이아웃**: 왼쪽 사이드바(프로젝트·스레드; Pin / Snooze / Settle / Archive, 7일 미사용 시 자동 Settle) · 가운데 대화 · 오른쪽 패널(터미널, 파일, Diff, 브라우저, 디바이스). 입력창 아래 바에서 모델·effort·권한·작업공간·브랜치 선택.
- **워크플로우**: 책상에서 시작하고 휴대폰에서 승인·이어가기. 모바일은 리모컨이라 호스트가 켜져 있어야 함.
- **단축키** (`mod` = Cmd/Ctrl)
  - `mod+Enter` 전송, `mod+Alt+Enter` 백그라운드 스레드 시작
  - `mod+shift+m/e/a/x/g` 모델 / effort / 권한 / 작업공간 / 브랜치
  - `mod+1~9` 스레드 이동, `mod+[` `mod+]` 뒤/앞, `mod+alt+n` 새 스레드, `mod+shift+c` PR URL 복사, `mod+f` 찾기
  - `Cmd+K` 명령 팔레트, `Cmd+U` 사용량 대시보드
  - `~/.t3/userdata/keybindings.json`, VS Code식 `when` 조건
- **Diff/리뷰** (가장 정교한 부분)
  - 범위 4종: 이번 턴 / 미커밋 / 브랜치 전체 / 최근 커밋 100개 중 선택. "이번 턴"은 pull·rebase로 들어온 무관 파일을 제외.
  - unified/split, 색약 팔레트.
  - **diff 줄에 코멘트 → 입력창에 칩으로 붙음 → 여러 개를 모아 에이전트에게 한 번에 전송.**
  - PR 리뷰 코멘트는 제출 전까지 로컬 보관.
- **알림**: T3 Connect 사용 시 푸시, iOS Live Activities, Android 16+ Live Updates. 턴 종료 시 PR/변경 패널 자동 열기 옵션.

## 5. 장점

1. **구독 그대로 + 무료 + MIT** — Claude/ChatGPT 구독을 TOS 범위 안에서 사용, 추가 요금 없음.
2. **에이전트 무관 일관 UX** — 10개 이상 에이전트를 같은 스레드·승인·diff·git 흐름으로 다룸. 리뷰어들이 가장 많이 꼽는 가치.
3. **원격·모바일** — 서버 하나에 웹·데스크톱·휴대폰 동시 접속. "가장 강력한 기능"(RetroDeck).
4. **매끄러운 git 루프** — 프롬프트 → diff → 커밋 → PR이 터미널보다 부드럽고, 턴별 체크포인트로 되돌리기.
5. **프로토콜 기반이라 기능 손실 적음** — steering, subagent, rollback, 승인이 그대로 살아 있음.
6. **Linux 지원** — 공식 Codex 앱과 달리 Linux 지원.
7. **개발 속도** — 성능 회귀를 버그로 취급하는 정책 문서화.

## 6. 단점 / 한계

1. **성숙도 낮음** — 0.x 베타, 열린 이슈 약 1.8k(대부분 버그). 2026-03 리뷰 "알파 품질, 주력 비추천, 3.5/5".
2. **V1 → V2 마이그레이션(#14871)** — V1/V2 상호 연결 불가, 옛 체크포인트·diff·도구 이력·실행 세션 미이전, Windows에서 업그레이드 후 스레드가 비어 보임, SSH 401 실패.
3. **성능/자원** — macOS 에너지 과다(#52454), DB 8GB일 때 Windows 약 12초 멈춤(#52369), 서브에이전트 패널 렌더링 부하(#52497).
4. **에이전트별 버그** — Claude 스레드가 백그라운드에서 깨어날 때 히스토리 유실(#52420), Antigravity 이슈 다수, Homebrew 업데이트 후 지워진 Codex 바이너리 실행(#52327).
5. **보안 경계가 아님** — 기본값 Full access, 원격 인증 = 사실상 셸 권한, T3 Connect는 종단간 암호화 아님, 새 기기 승인 기본 꺼짐.
6. **worktree 격리 제한** — 포트·DB·Docker 공유. 체크포인트 ref로 `.git` 2GB 이상 비대화, 체크포인트 끌 방법 없음.
7. **모델 전환 시 컨텍스트 손실** — 이전 추론·도구 호출·첨부가 넘어가지 않음. 제조사 신기능 반영이 각 사 앱보다 늦음.
8. **호스트 의존** — 호스트가 켜져 있어야 함, `t3 update` 재시작 시 세션 끊김, 로컬 모델 미지원.
9. **커뮤니티 비판** — "UI slop", "다른 도구에 스킨만 씌운 것"(Digg). HN/Reddit 직접 토론은 미확인.

## 7. 한 줄 요약

각 제조사의 공식 프로토콜(app-server, SDK, ACP)로 10개 이상 에이전트를 내 구독 그대로 돌리는 무료 MIT "에이전트 컨트롤 플레인". 서버 하나를 데스크톱·웹·휴대폰에서 동시에 조종한다.

## 8. 새 ADE에 가져올 것

- **PTY가 아닌 프로토콜 어댑터 계층** + 어댑터별 capability 선언 (지원하는 기능만 UI에 노출).
- **이벤트 소싱 상태 저장** (이벤트 + 프로젝션 + outbox) — 멀티 클라이언트 동기화와 재연결에 유리.
- **Diff 리뷰 루프**: 턴 단위 diff, 줄 코멘트를 모아 에이전트에게 일괄 전송.
- **턴별 체크포인트 + 되돌리기** — 단, 저장 용량 관리와 끄기 옵션은 필수.
- **Queue / Steer** 입력 모드, `/goal` 반복 실행.
- **PR Watch** (CI 실패·리뷰·충돌 시 에이전트 자동 재가동).
- 피할 것: 기본 Full access, 비암호화 릴레이, 마이그레이션 단절, Electron 자원 과다.

## 출처

- https://github.com/pingdotgg/t3code · /releases · /issues · /issues/14871
- 공식 문서: docs/internals/01_architecture.md, 03_providers.md / docs/user/faq.md, permission-modes.md, keybindings.md, diffs.md, composer.md, source-control.md, workflows.md, providers-claude.md, providers-codex.md (모두 `github.com/pingdotgg/t3code/blob/main/` 하위)
- https://raw.githubusercontent.com/pingdotgg/t3code/main/AGENTS.md
- https://t3.codes
- https://flaviocopes.com/t3-code.md · https://retrodeck.ai/guides/t3-code-review · https://leonardmartinis.com/blog/t3-code-review/
- https://betterstack.com/community/guides/ai/t3-code/ · https://www.mintlify.com/pingdotgg/t3code
- https://www.developersdigest.tech/blog/t3-code-open-source-gui-claude-code-codex-opencode-2026
- https://digg.com/tech/5vvigo44
