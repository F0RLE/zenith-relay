// Standalone child process with the pinned pgBackRest JSON command shapes.
use std::{env, fs, path::Path, process::ExitCode};

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let [cfg, repo, stanza, output, console, stderr, log, tail @ ..] = args.as_slice() else {
        return ExitCode::FAILURE;
    };
    if [*repo, *stanza, *output, *console, *stderr, *log]
        != [
            "--repo=3",
            "--stanza=fixture",
            "--output=json",
            "--log-level-console=off",
            "--log-level-stderr=off",
            "--log-level-file=off",
        ]
        || env::var_os("ZENITH_RELAY_HOSTED_CONFIG").is_some()
    {
        return ExitCode::FAILURE;
    }
    let Some(root) = cfg
        .strip_prefix("--config=")
        .and_then(|path| Path::new(path).parent())
    else {
        return ExitCode::FAILURE;
    };
    let file = match tail {
        ["--detail-level=full", "info"] => "info.json",
        ["repo-ls", "backup/fixture/20261122-110000F/backup.manifest"] => "manifest.json",
        [filter, "repo-ls", path]
            if fs::read_to_string(root.join("wal-args")).ok().as_deref()
                == Some(&format!("{filter}\n{path}")) =>
        {
            "wal.json"
        }
        _ => return ExitCode::FAILURE,
    };
    eprintln!("fixture-private-repository-detail");
    match fs::read_to_string(root.join(file)) {
        Ok(value) => {
            print!("{value}");
            ExitCode::SUCCESS
        }
        Err(_) => ExitCode::FAILURE,
    }
}
