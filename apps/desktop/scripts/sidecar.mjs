// hfc CLI를 릴리스로 빌드해 Tauri 사이드카 위치(src-tauri/binaries/hfc-<target>)로 복사한다
import { execSync } from 'node:child_process'
import { copyFileSync, mkdirSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
const root = resolve(here, '../../..')
const host = execSync('rustc -vV').toString().match(/host: (\S+)/)[1]
// tauri build --target <triple>이면 사이드카도 그 타깃으로 빌드한다 (ARM64 PC에서 x64판을 만들 때)
const triple = process.env.TAURI_ENV_TARGET_TRIPLE || host
const cross = triple !== host
execSync(`cargo build -p hfc --release${cross ? ` --target ${triple}` : ''}`, { cwd: root, stdio: 'inherit' })
const out = resolve(here, '../src-tauri/binaries')
mkdirSync(out, { recursive: true })
// Windows 실행 파일은 .exe가 붙는다
const exe = process.platform === 'win32' ? '.exe' : ''
copyFileSync(resolve(root, `target/${cross ? `${triple}/` : ''}release/hfc${exe}`), resolve(out, `hfc-${triple}${exe}`))
console.log(`sidecar: hfc-${triple}`)
