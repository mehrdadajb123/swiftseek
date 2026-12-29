# swiftseek

`swiftseek` is a small, dependency-free Rust command-line tool for searching
literal text in files. It was independently implemented as a compact
demonstration inspired by the file-search use case of
[ripgrep](https://github.com/BurntSushi/ripgrep), a widely used GitHub project.
It does not reuse ripgrep's source code and is not a drop-in replacement.

## Features

- Searches files concurrently using available CPU cores by default.
- Supports ASCII case-insensitive matching, hidden-file inclusion, per-file
  counts, and matching-file-only output.
- Skips `.git` directories and symbolic links to avoid traversing repository
  internals or following symlink loops.
- Uses only the Rust standard library.

## Build and run

```sh
cargo build --release
cargo run --release -- needle ./src
```

```text
swiftseek [OPTIONS] <PATTERN> [PATH...]
```

Pass one or more files or directories; if no path is supplied, the current
directory is searched. `--threads N` changes the worker count. Hidden entries
encountered during directory traversal are skipped unless `--hidden` is
specified. Matching is literal rather than regex; `--ignore-case` folds ASCII
letters only. `.gitignore` rules are not currently parsed. Files are searched
as bytes and matching output is rendered lossily if it contains invalid UTF-8.

Exit codes are `0` when a match is found, `1` when there are no matches, and `2`
for invalid arguments or I/O errors.

## Development

```sh
cargo test
cargo clippy -- -D warnings
```
