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
mod tbw_prompt;
mod timeutil;
use std::path::Path;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
fn load(path: &Path) -> Result<config::Config> {
    if path.exists() {
        config::Config::load(path)
    } else {
        Ok(Default::default())
    }
}
fn run(args: &[String]) -> Result<()> {
    let default = Path::new("/etc/perennis/config.toml");
    let (cmd, arg, path) = match args {
        [cmd] => (cmd.as_str(), None, default),
        [cmd, opt, file] if opt == "--config" => (cmd.as_str(), None, Path::new(file)),
        // Only tbw-prompt takes a positional drive argument; other
        // commands must not silently swallow one.
        [cmd, arg] if cmd == "tbw-prompt" => (cmd.as_str(), Some(arg.as_str()), default),
        [cmd, arg, opt, file] if cmd == "tbw-prompt" && opt == "--config" => {
            (cmd.as_str(), Some(arg.as_str()), Path::new(file))
        }
        _ => {
            return Err(
                "usage: perennis collectord|serve|status|drives|estimate|tbw-prompt <drive>|--version [--config FILE]"
                    .into(),
            )
        }
    };
    match cmd {
        "--version" => {
            println!("perennis {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "collectord" => collector::run(path),
        "serve" => server::run(path),
        "status" | "drives" | "estimate" => db::cli(cmd, &load(path)?),
        "tbw-prompt" => {
            let key = arg.ok_or("tbw-prompt needs a device name or serial")?;
            let c = load(path)?;
            let conn = db::reader(&c)?;
            let (model, capacity) = db::find_drive(&conn, key)?;
            println!(
                "{}",
                tbw_prompt::render(&c.settings.language, &model, capacity)
            );
            Ok(())
        }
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
