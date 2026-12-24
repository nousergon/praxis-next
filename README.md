# Praxis

Praxis runs any coding agent on your GitHub issues. One agent writes the change, another can review it, and your own checks decide what lands.

**Status: being built.** It works on an issue from a file, in a folder on your machine. Its GitHub side is written, but has not yet carried a real issue.

## What will make it different

- **Any model.** Claude Code, Codex, a model behind a router, or one on your own machine.
- **Safe to leave running.** An agent reaches its own copy of the code and its model, and nothing else. A reviewer can't edit what it approves.
- **Nothing gets lost.** Every step of every issue is one row in one file that only grows, and the rows must add up.

## Try it on your own code

This needs no GitHub account and changes nothing but one new branch. You need Linux or macOS, [rustup](https://rustup.rs), a C compiler, and one agent. For Codex, run `npm install -g @agentclientprotocol/codex-acp`. Praxis finds it on its own. For Claude Code, run `npm install -g @agentclientprotocol/claude-agent-acp`, then `claude setup-token`, and put what that prints in the variable `CLAUDE_CODE_OAUTH_TOKEN`.

1. `cargo install --git https://github.com/nousergon/praxis-next praxis`
2. Copy [`praxis.example.toml`](praxis.example.toml) to `praxis.toml`, and name your repository, its check and your agents.
3. Write an issue in `issue.md`. The first line is the title, and a section named `Acceptance` says when it is done.
4. `praxis try issue.md --code path/to/your/repository`

You get a branch that passed your check, with the review printed above it, or the reason there is none.

## Run it on GitHub

1. `praxis app` makes a GitHub App of your own with one click, and keeps its key on your machine. Put the two lines it prints into `praxis.toml`, and choose the repositories.
2. `praxis doctor` checks everything, and says how to fix what isn't right.
3. Label an issue `ready`, and start `praxis run`. It opens a reviewed pull request. With `level = "land"` it also asks GitHub to merge. Each repository can have its own level.

## Commands

| Command         | What it does                                                                    |
| --------------- | ------------------------------------------------------------------------------- |
| `praxis try`    | Work on one issue from a file, without GitHub                                   |
| `praxis doctor` | Check that everything is there and safe, and say how to fix what isn't |
| `praxis app` | Make the GitHub App that Praxis works as, with one click in your browser |
| `praxis scan`   | List the labelled issues, and what is wrong with those that can't be worked on  |
| `praxis run`    | Work on labelled issues until stopped                                           |
| `praxis status` | Say whether it is running and what it is doing. It fails if it is stuck, so a monitor can use it |
| `praxis metrics` | Show what was done, how well and at what cost. `--json` is for other programs |
| `praxis compare` | Let your models solve tasks you solved before, and grade them with your own tests |
| `praxis verify` | Prove that no item was lost, and count the items in each stage                  |

To work on Praxis itself, `make check` runs what CI runs and `make fix` repairs format and simple findings.
