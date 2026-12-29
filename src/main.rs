use std::collections::VecDeque;
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

#[derive(Debug)]
struct Options {
    pattern: Vec<u8>,
    paths: Vec<PathBuf>,
    ignore_case: bool,
    include_hidden: bool,
    count: bool,
    files_with_matches: bool,
    threads: usize,
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("swiftseek: {error}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<bool, String> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args
        .iter()
        .take_while(|arg| arg.as_str() != "--")
        .any(|arg| arg == "-h" || arg == "--help")
    {
        println!("{}", usage());
        return Ok(true);
    }
    let options = parse_args(args.into_iter())?;
    let files = collect_files(&options.paths, options.include_hidden)?;
    let worker_count = options.threads.min(files.len()).max(1);
    let queue = Arc::new(Mutex::new(VecDeque::from(files)));
    let (sender, receiver) = mpsc::channel();
    let options = Arc::new(options);

    let mut workers = Vec::with_capacity(worker_count);
    for _ in 0..worker_count {
        let queue = Arc::clone(&queue);
        let sender = sender.clone();
        let options = Arc::clone(&options);
        workers.push(thread::spawn(move || {
            loop {
                let path = match queue.lock() {
                    Ok(mut queue) => queue.pop_front(),
                    Err(_) => {
                        let _ = sender.send(Err("worker queue lock was poisoned".to_owned()));
                        return;
                    }
                };
                let Some(path) = path else {
                    return;
                };
                if sender.send(search_file(&path, &options)).is_err() {
                    return;
                }
            }
        }));
    }
    drop(sender);

    let mut output = Vec::new();
    let mut found = false;
    for result in receiver {
        let record = result?;
        if let Some(record) = record {
            found = true;
            output.push(record);
        }
    }
    for worker in workers {
        worker
            .join()
            .map_err(|_| "a search worker panicked".to_owned())?;
    }

    output.sort();
    for record in output {
        println!("{record}");
    }
    Ok(found)
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut args = args.peekable();
    let mut ignore_case = false;
    let mut include_hidden = false;
    let mut count = false;
    let mut files_with_matches = false;
    let mut threads = thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1);
    let mut positional = Vec::new();
    let mut parsing_options = true;

    while let Some(arg) = args.next() {
        if parsing_options && arg == "--" {
            parsing_options = false;
            continue;
        }
        if parsing_options {
            match arg.as_str() {
                "-h" | "--help" => return Err(usage().to_owned()),
                "-i" | "--ignore-case" => ignore_case = true,
                "--hidden" => include_hidden = true,
                "--count" => count = true,
                "-l" | "--files-with-matches" => files_with_matches = true,
                "--threads" => {
                    let value = args
                        .next()
                        .ok_or_else(|| "--threads requires a positive integer".to_owned())?;
                    threads = value
                        .parse()
                        .map_err(|_| "--threads requires a positive integer".to_owned())?;
                    if threads == 0 {
                        return Err("--threads must be greater than zero".to_owned());
                    }
                }
                _ if arg.starts_with('-') => {
                    return Err(format!("unknown option: {arg}\n\n{}", usage()));
                }
                _ => positional.push(arg),
            }
        } else {
            positional.push(arg);
        }
    }

    if count && files_with_matches {
        return Err("--count and --files-with-matches cannot be combined".to_owned());
    }
    if positional.is_empty() {
        return Err(usage().to_owned());
    }
    let pattern = positional.remove(0).into_bytes();
    if pattern.is_empty() {
        return Err("the search pattern must not be empty".to_owned());
    }
    let paths = if positional.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        positional.into_iter().map(PathBuf::from).collect()
    };

    Ok(Options {
        pattern: if ignore_case {
            pattern
                .into_iter()
                .map(|byte| byte.to_ascii_lowercase())
                .collect()
        } else {
            pattern
        },
        paths,
        ignore_case,
        include_hidden,
        count,
        files_with_matches,
        threads,
    })
}

fn collect_files(paths: &[PathBuf], include_hidden: bool) -> Result<Vec<PathBuf>, String> {
    let mut pending = VecDeque::from(paths.to_vec());
    let mut files = Vec::new();

    while let Some(path) = pending.pop_front() {
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| format!("cannot access {}: {error}", path.display()))?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_file() {
            files.push(path);
            continue;
        }
        if !metadata.is_dir() {
            continue;
        }

        let entries = fs::read_dir(&path)
            .map_err(|error| format!("cannot read directory {}: {error}", path.display()))?;
        let mut children = Vec::new();
        for entry in entries {
            let entry = entry
                .map_err(|error| format!("cannot read an entry in {}: {error}", path.display()))?;
            let name = entry.file_name();
            if name == ".git" || (!include_hidden && name.to_string_lossy().starts_with('.')) {
                continue;
            }
            children.push(entry.path());
        }
        children.sort();
        pending.extend(children);
    }

    files.sort();
    Ok(files)
}

fn search_file(path: &Path, options: &Options) -> Result<Option<String>, String> {
    let file =
        File::open(path).map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut line_number = 0usize;
    let mut matches = 0usize;
    let mut matching_lines = Vec::new();

    loop {
        line.clear();
        let bytes_read = reader
            .read_until(b'\n', &mut line)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if bytes_read == 0 {
            break;
        }
        line_number += 1;
        let matched = contains(&line, &options.pattern, options.ignore_case);
        if matched {
            matches += 1;
            if !options.count && !options.files_with_matches {
                while matches_line_ending(&line) {
                    line.pop();
                }
                matching_lines.push(format!(
                    "{}:{}:{}",
                    path.display(),
                    line_number,
                    String::from_utf8_lossy(&line)
                ));
            }
        }
    }

    if matches == 0 {
        return Ok(None);
    }
    if options.files_with_matches {
        Ok(Some(path.display().to_string()))
    } else if options.count {
        Ok(Some(format!("{}:{matches}", path.display())))
    } else {
        Ok(Some(matching_lines.join("\n")))
    }
}

fn contains(haystack: &[u8], needle: &[u8], ignore_case: bool) -> bool {
    if needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|window| {
        if ignore_case {
            window
                .iter()
                .zip(needle)
                .all(|(left, right)| left.eq_ignore_ascii_case(right))
        } else {
            window == needle
        }
    })
}

fn matches_line_ending(line: &[u8]) -> bool {
    matches!(line.last(), Some(b'\n' | b'\r'))
}

fn usage() -> &'static str {
    "Usage: swiftseek [OPTIONS] <PATTERN> [PATH...]\n\
     \n\
     Options:\n\
       -i, --ignore-case       Match ASCII letters without case sensitivity\n\
           --hidden            Include hidden files and directories\n\
           --threads <N>       Use N search workers (default: available CPUs)\n\
           --count             Print matching line counts per file\n\
       -l, --files-with-matches\n\
                               Print only names of matching files\n\
       -h, --help              Show this help"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_literal_substrings() {
        assert!(contains(b"swiftseek", b"seek", false));
        assert!(!contains(b"swiftseek", b"SEEK", false));
    }

    #[test]
    fn ascii_case_insensitive_search() {
        assert!(contains(b"SwiftSeek", b"swiftseek", true));
        assert!(!contains("Ä".as_bytes(), "ä".as_bytes(), true));
    }

    #[test]
    fn rejects_conflicting_output_modes() {
        let args = ["--count", "--files-with-matches", "needle"]
            .into_iter()
            .map(str::to_owned);
        assert!(parse_args(args).is_err());
    }

    #[test]
    fn rejects_zero_workers() {
        let args = ["--threads", "0", "needle"].into_iter().map(str::to_owned);
        assert!(parse_args(args).is_err());
    }
}
