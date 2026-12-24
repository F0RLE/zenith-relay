// Standalone child process with the pgBackRest listing and raw read shapes.
use std::{env, fs, io::Write, path::Path, process::ExitCode};

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let [cfg, repo, stanza, console, stderr, log, tail @ ..] = args.as_slice() else {
        return ExitCode::FAILURE;
    };
    if [*repo, *stanza, *console, *stderr, *log]
        != [
            "--repo=3",
            "--stanza=fixture",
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
        ["--output=json", "info"] => "info.json",
        [
            "--output=json",
            "repo-ls",
            "backup/fixture/20261122-110000F/backup.manifest",
        ] => "manifest.json",
        ["--output=json", "repo-ls", path]
            if fs::read_to_string(root.join("wal-args")).ok().as_deref() == Some(*path) =>
        {
            "wal.json"
        }
        ["--raw", "repo-get", path] => {
            let object = if *path == "backup/fixture/20261122-110000F/backup.manifest" {
                "manifest.raw"
            } else if fs::read_to_string(root.join("wal-path")).ok().as_deref() == Some(path) {
                "wal.raw"
            } else {
                return ExitCode::FAILURE;
            };
            let Ok(data) = fs::read(root.join(object)) else {
                return ExitCode::FAILURE;
            };
            std::io::stdout().write_all(&data).unwrap();
            return ExitCode::SUCCESS;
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
