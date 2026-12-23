# template-rust

The starting point for a new Rust repository: no unsafe code, no warnings, one check command, one CI job.

## Start a repository from it

Use the command in [template-typescript](https://github.com/nousergon/template-typescript#start-a-repository-from-it), which also sets what GitHub does not copy: description, topics, labels, merge rules and required checks. Its last line becomes:

```
setup template-rust NAME 'What it does, in one sentence' '["rust","TOPIC"]' )
```

Then put its name in `Cargo.toml`, run `cargo build`, and replace this file, `ARCHITECTURE.md` and `src/main.rs`.

## Use

Needs [rustup](https://rustup.rs) and `make`. The first `cargo` command installs the Rust version named in `rust-toolchain.toml`.

| Command      | What it does                                             |
| ------------ | -------------------------------------------------------- |
| `cargo run`  | Run the program                                          |
| `make check` | Format, lint, types and tests. CI runs the same command. |
| `make fix`   | Fix format and simple lint findings                      |

## What is not here

- Release files are added when a program needs them. The standard tool is [dist](https://github.com/axodotdev/cargo-dist).
- License checks on dependencies, with [cargo-deny](https://github.com/EmbarkStudios/cargo-deny), are added with the first release. GitHub's alerts cover known vulnerabilities until then.
