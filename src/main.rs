//! Speak, and it types. The commands; daemon.rs does the work.
mod catalog;
mod daemon;
mod desktop;
mod dictation;
mod settings;
mod updates;

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

const HELP: &str = "\
Speak, and it types into the window you're in. Everything stays on your computer.

  hyprsaytype toggle               start dictating, or stop
  hyprsaytype start | stop
  hyprsaytype copy                 copy the last text
  hyprsaytype language [name]      show or change the language, downloading it if needed
  hyprsaytype language auto        find out by itself, among your languages
  hyprsaytype automatic en tr      choose which ones those are, of the ones you have
  hyprsaytype languages [--json]   all of them, * for the ones you have
  hyprsaytype remove <name>        take a language off your list
  hyprsaytype update               get newer versions of your languages, if there are any
  hyprsaytype back <name>          return to the version before the update
  hyprsaytype updates on|off       whether it looks for them, once a day
  hyprsaytype status [--follow]    what it's doing, as JSON; --follow keeps going
  hyprsaytype quit                 end the background part

Words to write differently: ~/.config/hyprsaytype/corrections.txt
";

/// Connects to the background part, and starts it if it isn't there.
fn connect(start: bool) -> Result<UnixStream, String> {
    if let Ok(s) = UnixStream::connect(daemon::socket()) {
        return Ok(s);
    }
    if !start {
        return Err("It isn't running".into());
    }
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    // Its own process group, so closing a terminal doesn't end it
    let nothing = Stdio::null;
    Command::new(me).arg("daemon").stdin(nothing()).stdout(nothing()).stderr(nothing()).process_group(0).spawn().map_err(|e| e.to_string())?;
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(20));
        if let Ok(s) = UnixStream::connect(daemon::socket()) {
            return Ok(s);
        }
    }
    Err("The background part doesn't start".into())
}

fn run(arguments: &[&str]) -> Result<(), String> {
    let (command, with) = match arguments {
        [] | ["help" | "--help" | "-h", ..] => {
            print!("{HELP}");
            return Ok(());
        }
        ["--version" | "-V"] => {
            println!("hyprsaytype {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        ["daemon"] => return daemon::run(),
        ["status", "--follow"] => ("follow", &[][..]),
        ["languages", "--json"] => ("languages", &[][..]),
        [command, with @ ..] => (*command, with),
    };
    let variables: Value = desktop::VARIABLES.iter().filter_map(|n| Some((n.to_string(), json!(std::env::var(n).ok()?)))).collect::<serde_json::Map<_, _>>().into();
    let mut stream = connect(command != "quit")?;
    writeln!(stream, "{}", json!({ "do": command, "with": with, "desktop": variables })).map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(stream).lines().map_while(Result::ok);
    if command == "follow" {
        let mut out = std::io::stdout().lock();
        // Ends when nobody reads it any more
        for line in lines.by_ref() {
            if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
                break;
            }
        }
        return Ok(());
    }
    let answer: Value = lines.next().and_then(|l| serde_json::from_str(&l).ok()).unwrap_or_default();
    if let Some(e) = answer["error"].as_str() {
        return Err(e.into());
    }
    match &answer["ok"] {
        Value::Null => {}
        Value::Array(all) if arguments.len() == 1 => {
            for l in all {
                let mark = if l["installed"] == true { "*" } else { " " };
                println!("{mark} {:<17} {:<28} {} MB", l["code"].as_str().unwrap_or_default(), l["name"].as_str().unwrap_or_default(), l["megabytes"]);
            }
        }
        Value::String(s) => println!("{s}"),
        other => println!("{other}"),
    }
    Ok(())
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments.iter().map(String::as_str).collect::<Vec<_>>()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
