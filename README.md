# Praxis

Praxis runs any coding agent on your GitHub issues. One agent writes the change, another can review it, and your own checks decide what lands.

**Status: being built. It can't work on issues yet.** What exists is the ledger, the record that every part writes to, and the loop, which so far runs only against a fake GitHub and fake agents.

## What will make it different

- **Any model.** Claude Code, Codex, a model behind a router, or one on your own machine.
- **Safe to leave running.** An agent reaches its own copy of the code and its model, and nothing else. A reviewer can't edit what it approves.
- **Nothing gets lost.** Every step of every issue is one row in one file that only grows, and the rows must add up.

## Use

Needs [rustup](https://rustup.rs), `make` and a C compiler. The first `cargo` command installs the Rust version named in `rust-toolchain.toml`.

| Command                                  | What it does                                                    |
| ---------------------------------------- | --------------------------------------------------------------- |
| `cargo run -- verify --ledger praxis.db` | Prove that no item was lost, and count the items in each stage  |
| `make check`                             | Format, lint, types and tests. CI runs the same command.        |
| `make fix`                               | Fix format and simple lint findings                             |
