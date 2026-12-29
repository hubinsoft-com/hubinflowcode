# Paseo 분석

> 조사 기준일 2026-12-10. 확인하지 못한 내용은 "미확인"으로 표시했다.
> 로컬에 설치된 Paseo 스킬(`~/.claude/skills/paseo*`)도 함께 참고했다.

## 1. 개요

| 항목 | 내용 |
|---|---|
| 개발 | Mohamed "Mo" Boudra (`boudra`) 1인 유지보수. 투자 없이 스폰서십 + Paseo Hub 수익으로 운영 |
| 라이선스 | Apache-2.0 (MIT → AGPL-3.0 → Apache-2.0, 2026-08-27 재라이선싱 #2982). 미러·리뷰에는 아직 AGPL로 적힌 곳이 있음 |
| 형태 | Electron 데스크톱, 네이티브 모바일(Expo/React Native, WebView 아님), 웹(app.paseo.sh 또는 데몬이 직접 서빙), CLI(`@getpaseo/cli`), 헤드리스 데몬, Docker 이미지, TypeScript SDK(`@getpaseo/client`). TUI는 미확인 |
| 기술 스택 | TypeScript 모노레포 — `packages/server`(데몬·WebSocket API·MCP 서버), `app`(Expo), `desktop`(Electron), `cli`, `relay`. 분산 릴레이 `paseo-relay`는 Elixir. Nix flake 제공 |
| 플랫폼 | macOS, Windows, Linux(AppImage/.deb/.rpm), iOS 16.4+, Android, 웹 |
| 지원 에이전트 | 네이티브 10종 (Claude Code, Codex, Copilot, OpenCode, Pi, Oh My Pi, Antigravity, Muse Code, fx, Hoplite) + ACP 카탈로그 약 38종 (Cursor, Gemini CLI, Amp, Cline, goose, Kiro, Qwen Code, Junie, Droid 등). 모두 1st-party CLI 래핑, 기존 구독 사용 |
| 가격 | 앱·데몬·릴레이 무료. Paseo Hub만 유료 (셀프호스트 무료 / 호스티드 Free 1석·월 50회 / Pro 좌석당 월 15달러) |
| 버전 | v0.20.3 (2026-12-09). 12/3~12/9에만 8개 릴리스 |
| 활동성 | 별 27.7k, 포크 3.4k, 커밋 7,537, 열린 이슈+PR 약 2,087. 저장소 생성 2025-10-13. App Store 4.9 (130건) |

## 2. 핵심 아키텍처

- **데몬/클라이언트**: 데몬이 에이전트 프로세스·워크스페이스·터미널을 모두 소유. 데스크톱·모바일·웹·CLI는 WebSocket 클라이언트. 데스크톱은 로컬 데몬을 내장해 자동 실행하면서 원격 데몬 여러 대에도 동시 연결(멀티 호스트). 기본 `127.0.0.1:6767`, CLI 전용 Unix 소켓 모드.
- **에이전트 실행**: 데몬 호스트의 1st-party CLI를 "터미널에서 직접 실행하는 것과 똑같이" 실행. 추론 API 직접 호출 없음 → 각 CLI의 설정·스킬·MCP 서버를 그대로 사용. 권한 모드·모델·thinking 옵션은 **Agent profile**로 묶어 저장.
- **원격 접속**
  - **릴레이**(권장, 신규 설치 기본 꺼짐): 데몬이 아웃바운드 연결 → 포트 개방 불필요. QR/링크 페어링, URL fragment에 데몬 공개키. **Noise NK(X25519, ChaCha20-Poly1305) E2E 암호화**로 릴레이는 내용을 못 봄.
  - **직접 연결**: LAN, Tailscale/VPN, 리버스 프록시 + 비밀번호(bcrypt).
- **병렬 격리**
  - 워크스페이스 생성 시 `local`(공유) / `worktree`(새 worktree+브랜치) / 기존 worktree 재사용 선택. worktree 모드는 branch-off, checkout-branch, checkout-pr.
  - 기본 위치 `~/.paseo/worktrees/`.
  - 레포 루트 `paseo.json`으로 setup/teardown 훅, 스크립트, 장기 실행 서비스 정의. 서비스에 **`$PASEO_PORT` 자동 배정**, 리버스 프록시·Cloudflare/Tailscale 터널 연결 → 포트 충돌 문제를 정면으로 해결.
  - `.worktreeinclude`로 `.env` 등 복사.
- **상태 저장**: `~/.paseo`에 `config.json`, `agents/`, `daemon.log`, `daemon-keypair.json`. 재시작 후 세션 복원 (App Store 리뷰 언급). 플러그인 타임라인 행은 메모리에만 존재.

## 3. 주요 기능

- **Projects → Workspaces → Sessions(탭)** 계층. 워크스페이스 안에 에이전트·터미널·브라우저·파일·diff 탭. 에이전트 없는 워크스페이스도 가능. 아카이브 시 teardown 실행 후 Paseo가 만든 worktree만 삭제.
- **Workspace scripts**: `paseo.json`의 스크립트·서비스를 supervised로 실행, 포트·프록시 URL·헬스·종료 코드 표시. UI·CLI(`paseo script start/stop`)·MCP 어디서나 같은 생명주기.
- **Schedules**: cron마다 **새 에이전트 + 새 워크스페이스** 생성·실행. 생성/조회/수정/일시정지/재개/즉시 실행/로그/삭제. 기본 "Archive on finish", timezone·maxRuns·expiresIn.
- **Heartbeats**: cron마다 **기존 에이전트(현재 대화)** 에 프롬프트 재전송. PR·빌드 감시, 상태 점검용.
- **멀티에이전트 오케스트레이션 (MCP)**
  - 에이전트가 `create_agent`, `send_agent_prompt`로 다른 에이전트를 만들고 지시·결과 수신.
  - 공급자 혼합 (Claude로 계획 → Codex로 구현), 다른 호스트로 위임.
  - 자식은 컴포저 옆 "Subagents track"에 표시, 종료 시 부모에게 자동 알림(`notifyOnFinish`) → 폴링 불필요.
- **오케스트레이션 스킬** (`npx skills add getpaseo/paseo`)
  - `paseo-handoff`: 전체 맥락을 자기완결형 브리핑으로 새 에이전트에 넘김 (필요 시 worktree).
  - `paseo-advisor`: 다른 공급자 에이전트에게 편집 없이 second opinion.
  - `paseo-committee`: 대비되는 고추론 에이전트 2개가 병렬로 근본원인 분석·계획, 수렴까지 논거 교환 (편집 금지).
  - `paseo-loop`: worker + verifier 반복. `--verify-check`(셸) / `--verify`(판정 프롬프트) 종료 조건, max-iterations·max-time 상한.
- **MCP 서버**: 데몬이 실행하는 에이전트에 도구 카탈로그 자동 제공 — agents(create/send/status/cancel/archive/kill/update/activity/set_mode), workspaces, scripts, terminals(capture_terminal, send_terminal_keys), schedules, heartbeats, profiles, providers, permissions(`respond_to_permission`), browser(기본 꺼짐). 공급자별 도구 끄기 가능 (보안 경계는 아님).
- **플러그인** (신뢰 기반, 샌드박스 없음, 데몬 단위, 전역 `pluginsEnabled`)
  - 클라이언트: 사이드바 화면, 워크스페이스 패널, Command Center(⌘K) 항목, 슬래시 커맨드, 컴포저 pill, 첨부 소스(예: Linear 이슈), 타임라인 변환기·렌더러, 테마, 단축키, `<AgentChat>`/`<HtmlFrame>` 임베드.
  - 서버: Zod 계약 RPC, 라이프사이클 훅(`server.on`, 11종), before 훅(`server.before`)으로 에이전트 설정·환경변수·MCP 주입·worktree 위치 변경·권한 자동 응답.
  - npm/GitHub 설치, 리뷰 레지스트리, 커뮤니티 플러그인 863개.
- **기타**: 내장 브라우저(데스크톱 전용) + 에이전트용 브라우저 자동화, 음성 모드(로컬 STT/TTS), 브랜치명·커밋·PR 텍스트 자동 생성, 공급자 사용량·쿼터 표시, TypeScript SDK.
- **Paseo Hub**: GitHub·Linear·Slack·Discord 이벤트, 웹훅, 스케줄로 사용자 데몬에서 에이전트 실행. `.paseo/triggers/*.yml`.

## 4. UX 특징

- **워크플로우**: New workspace(격리 방식 + 기준 ref) → 에이전트 실행 → 같은 워크스페이스에서 터미널·브라우저로 테스트 → Changes에서 diff 검토 → 수정 요청 → 커밋/PR → 아카이브.
- **레이아웃**: 대화·에디터·터미널·diff·브라우저 분할 패널. Command Center(⌘K)에서 모델·프로필·파일·테마 하위 목록. Ctrl+Tab 워크스페이스 스위처(Arc 스타일, v0.20.0). 사이드바에 Git 상태·PR 배지.
- **Diff/리뷰**: 워크스페이스별 Changes·Files, PR을 checkout-pr 워크스페이스로 열기. 리뷰는 같은 워크스페이스에 "편집 금지" 리뷰 에이전트를 추가로 띄우는 방식 권장. 전용 머지 UI는 미확인.
- **알림**: 완료·오류·권한 필요 시 모바일 푸시, 폰에서 바로 approve/deny. 에이전트 간에는 finish 알림.

## 5. 장점

1. **진짜 멀티디바이스** — 데몬 하나에 데스크톱·네이티브 모바일·웹·CLI, 폰에서 권한 승인. App Store 4.9, 경쟁사 리뷰도 "원격 조종·승인은 동급 최강" 인정.
2. **공급자 중립** — 네이티브 10종 + ACP 약 38종, 1st-party CLI 래핑으로 기존 구독 사용.
3. **가장 성숙한 worktree·서비스 관리** — setup/teardown, 포트 자동 배정, 서비스 디스커버리 환경변수, 터널, PR 체크아웃.
4. **넓은 자동화 표면** — MCP·CLI·SDK·스케줄·하트비트·루프·Hub가 같은 소유권 의미론 공유 → 에이전트가 에이전트를 지휘.
5. **보안·프라이버시** — 텔레메트리 없음, 계정 불필요, Noise 기반 E2E 릴레이, 에이전트의 자기 권한 승인 차단(v0.20.0).
6. **확장성** — UI·훅·RPC·테마를 아우르는 넓은 플러그인 API, 데스크톱·모바일 공통.
7. **Apache-2.0** — 기업 도입·포크가 쉬움.

## 6. 단점 / 한계

1. **1인 유지보수 + 이슈 적체** — 열린 이슈·PR 약 2,087. 저자도 "급하면 Discord로".
2. **빠른 릴리스 → 회귀·버전 불일치** — paseo-help 스킬도 "앱·데몬 버전 차이가 버그의 큰 원인"이라 명시. 데몬 프리즈 회귀(#7760), Changes diff 뷰가 데스크톱을 멈춤(#4476), Nix 빌드 크래시(#7673).
3. **권한 처리 버그** — Claude가 선택 모드와 무관하게 `dangerously-skip-permissions`로 실행(#3363, 오픈), MCP elicitation 자동 거부(#3941).
4. **Anthropic 정책 리스크(#12595, 2026-12-08, 오픈)** — 내장 Claude 사용량 소스가 Claude Code OAuth 토큰을 Keychain/`~/.claude/.credentials.json`에서 읽어 Anthropic API를 직접 호출한다는 지적. FAQ의 "토큰을 추출하지 않는다"와 Anthropic 약관에 충돌 가능. **Claude 구독 사용자는 반드시 확인 필요.**
5. **플랫폼별 문제** — Windows 6767 포트 EACCES(#1552)·업데이트 후 재실행 실패(#11512), macOS 기업 EDR이 데몬 종료(#11468), iOS 백그라운드 푸시 누락(#2622), Android 고정폭 폰트(#7294), 숨은 터미널 배터리 소모(#468).
6. **오케스트레이션 신뢰성** — 백그라운드 서브에이전트가 돌고 있는데 스케줄이 성공 처리·아카이브(#6189), 공급자 프로세스 누적(#4450). 루프·스케줄의 "완료 주장" 기본 미검증 지적 (현재는 verifier 옵션 있음).
7. **비용·디버깅 함정** — 기본 Claude 모델이 Opus라 "hi" 한 번에 0.29달러(2026-07 리뷰), `run`마다 새 워크스페이스, 장애 위치(공급자/데몬/클라이언트/릴레이) 파악 어려움.
8. **기타** — 플러그인 샌드박스 없음, MCP 도구 제한은 보안 경계 아님, 내장 브라우저 데스크톱 전용, 독립 장문 리뷰 부족, Reddit 사용자 토론 미확인.

## 7. 한 줄 요약

에이전트 CLI를 감싸는 셀프호스트 데몬을 중심에 두고, 네이티브 모바일을 포함한 모든 클라이언트와 MCP/CLI/SDK로 여러 공급자의 에이전트를 worktree 격리 환경에서 병렬로 돌리며 에이전트끼리 지휘하게 하는 Apache-2.0 공급자 중립 ADE.

## 8. 새 ADE에 가져올 것

- **데몬 중심 + E2E 암호화 릴레이** (Noise NK) — 포트 개방 없는 안전한 원격·모바일.
- **`paseo.json`식 워크스페이스 정의** — setup/teardown, supervised 서비스, **포트 자동 배정**, 터널.
- **Schedule(새 에이전트) vs Heartbeat(기존 에이전트)** 구분.
- **MCP로 ADE 자체를 에이전트에게 노출** — create/send/wait + `notifyOnFinish`.
- **handoff / advisor / committee / loop(verifier)** 패턴을 1급 기능으로.
- **Agent profile** (권한·모델·thinking 묶음).
- before 훅 기반 플러그인 (설정·환경·MCP·권한 변형).
- 피할 것: 앱·데몬 버전 불일치, 권한 모드가 무시되는 버그, 자격 증명 파일 직접 읽기, 완료 주장 무검증.

## 출처

**로컬 스킬** — `~/.claude/skills/{paseo, paseo-help, paseo-plugin, paseo-loop, paseo-handoff, paseo-committee, paseo-advisor}/SKILL.md`

**공식** — https://paseo.sh · https://paseo.sh/llms.txt · https://paseo.sh/docs/{why, security, workspaces, worktrees, parallel-development, schedules, orchestration, skills, mcp, supported-providers}.md · https://paseo.sh/hub · https://paseo.sh/docs/hub/hosted.md

**GitHub** — https://github.com/getpaseo/paseo · /releases/tag/v0.20.0 · 이슈 #2982, #12595, #3363, #4476, #6189, #2622, #11468, #1552

**커뮤니티/리뷰** — https://news.ycombinator.com/item?id=47530027 · https://dev.to/agentiknet/saying-hi-to-this-agent-daemon-cost-029-a-rivals-hands-on-paseo-review-e7i · https://apps.apple.com/app/id6758887924 · https://aiindigo.com/blog/paseo-deep-dive-technical-review (신뢰도 미확인) · https://slashdot.org/software/p/Paseo.sh/
