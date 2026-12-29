// hfc 단일 실행 파일: daemon / tui / CLI / hook 진입점
mod cli;
#[cfg(unix)]
mod finder;
mod hook;
mod loop_cmd;
mod mcp;
mod open;

use clap::Parser;

fn main() -> anyhow::Result<()> {
    let args = cli::Cli::parse();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    rt.block_on(cli::run(args))
}
