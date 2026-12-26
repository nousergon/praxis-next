# Shipru

*Šipru* is Akkadian for a task, and for the message sent to report it. Say SHIP-roo.

Shipru runs any coding agent on your GitHub issues. One agent writes the change, another can review it, and your own checks decide what lands.

**Status: new.** We run it on our own repositories, and since December 26, 2026 it merges changes there by itself. Start with `level = "propose"`, where it opens reviewed pull requests and you merge them.

## What makes it different

- **Any model.** Claude Code, Codex, a model behind a router, or one on your own machine.
- **Safe to leave running.** An agent reaches its own copy of the code and its model, and nothing else. A reviewer can't edit what it approves. [What it protects, and what it doesn't](SECURITY.md).
- **Nothing gets lost.** Every step of every issue is one row in one file that only grows, and the rows must add up.

## Try it on your own code

This changes nothing but one new branch, and nothing on GitHub. You need Linux or macOS, and one agent. For Codex, run `npm install -g @agentclientprotocol/codex-acp`. Shipru finds it on its own. For Claude Code, run `npm install -g @agentclientprotocol/claude-agent-acp`, then `claude setup-token`, and put what that prints in the variable `CLAUDE_CODE_OAUTH_TOKEN`.

1. `curl -LsSf https://github.com/nousergon/shipru/releases/latest/download/shipru-installer.sh | sh` puts one file in `~/.local/bin`. With Rust, `cargo install --git https://github.com/nousergon/shipru shipru` does it too.
2. `shipru init` in your repository. It finds your agents, your tests and what they need, and writes `shipru.toml`. [`shipru.example.toml`](shipru.example.toml) explains every setting. For a model that you pay by the token, `shipru init --router openrouter` or `deepinfra` lists them with their prices, and `--model` takes one. Each review comes from another family of models than the one that wrote the change, if you have two.
3. `shipru doctor` and `shipru check` prove that all of it works here, and say how to fix what doesn't.
4. Write an issue in `issue.md`. The first line is the title, and a section named `Acceptance` says when it is done.
5. `shipru try issue.md`

You get a branch that passed your check, with the review printed above it, or the reason there is none.

## Run it on GitHub

1. Sign in with GitHub's own `gh auth login`, or put a token in `GITHUB_TOKEN`.
2. Label an issue `ready`, and start `shipru run`. It opens a reviewed pull request, and you merge it, or ask for changes there. If you may write to the repository, it writes what you ask of its newest commit, as long as the issue has a try left.

With `review_label` set, that label on anyone else's pull request asks for one review, which comes as a comment, or through a program of yours (`verdict_command`).

To let it merge too, `shipru app` makes a GitHub App of your own with one click, and keeps its key on your machine. Put the two lines it prints into `shipru.toml`, choose the repositories, and set `level = "land"`. `shipru doctor` then prints one command for an administrator. It adds the rule that GitHub merges nothing of Shipru's without its review, and leaves everyone else's changes alone. A branch with a merge queue needs no such rule, because GitHub can't ask for the review there: Shipru puts only what passed into the queue. From then on Shipru asks GitHub to merge what passed. Each repository can have its own level. An issue that GitHub shows as blocked by another waits until that one is closed.

Your issues can be in Linear too: see `[linear]` in [shipru.example.toml](shipru.example.toml).

## Commands

| Command         | What it does                                                                    |
| --------------- | ------------------------------------------------------------------------------- |
| `shipru init` | Write the first settings for the repository you are in |
| `shipru try`    | Work on one issue from a file, without GitHub                                   |
| `shipru doctor` | Check that everything is there and safe, and say how to fix what isn't |
| `shipru check` | Run each repository's own check in the sandbox, on its newest code, before any issue depends on it |
| `shipru app` | Make the GitHub App that Shipru works as, with one click in your browser |
| `shipru scan`   | List the labelled issues, and what is wrong with those that can't be worked on  |
| `shipru run`    | Work on labelled issues until stopped                                           |
| `shipru status` | Say whether it is running and what it is doing. It fails if it is stuck, so a monitor can use it |
| `shipru log` | Show everything that happened to one issue |
| `shipru pause` | Begin no new issue, but finish those that were begun. `shipru resume` ends it |
| `shipru metrics` | Show what was done, how well and at what cost. `--json` is for other programs, and `--prometheus` for Prometheus and Grafana |
| `shipru dashboard` | All of that on a page in your browser. Only who has the address it prints can open it |
| `shipru compare` | Let your models solve tasks you solved before, and grade them with your own tests |
| `shipru verify` | Prove that no item was lost, and count the items in each stage                  |

To work on Shipru itself, `make check` runs what CI runs and `make fix` repairs format and simple findings.
