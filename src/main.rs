// ============================================================
// main
// ============================================================
mod collector;
mod config;
mod control;
mod db;
mod diskstats;
mod estimate;
mod fio;
mod pages;
mod procio;
mod sata_models;
mod server;
mod smart;
mod timeutil;
use std::path::Path;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
fn run(args: &[String]) -> Result<()> {
    let (cmd, path) =
        match args {
            [cmd] => (cmd.as_str(), Path::new("/etc/perennis/config.toml")),
            [cmd, opt, file] if opt == "--config" => (cmd.as_str(), Path::new(file)),
            _ => return Err(
                "usage: perennis collectord|serve|status|drives|estimate|--version [--config FILE]"
                    .into(),
            ),
        };
    match cmd {
        "--version" => {
            println!("perennis {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "collectord" => collector::run(path),
        "serve" => server::run(path),
        "status" | "drives" | "estimate" => db::cli(
            cmd,
            &if path.exists() {
                config::Config::load(path)?
            } else {
                Default::default()
            },
        ),
        _ => Err("unknown command".into()),
    }
}
fn main() {
    if let Err(e) = run(&std::env::args().skip(1).collect::<Vec<_>>()) {
        eprintln!("perennis: {e}");
        std::process::exit(1)
    }
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn dispatch() {
    assert!(run(&["--version".into()]).is_ok());
    assert!(run(&["bogus".into()]).is_err())
}
