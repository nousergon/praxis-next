# Architecture

One row per module. A new module adds its row.

| Module                            | The one thing it owns                                                              |
| --------------------------------- | ---------------------------------------------------------------------------------- |
| `crates/shipru-core`              | The rules, with no files, network or clock                                         |
| `crates/shipru-core/src/item.rs`  | The stages, and what an item becomes after an event                                |
| `crates/shipru-core/src/event.rs` | Everything that can happen to an item, with what the metrics need                  |
| `crates/shipru-core/src/fault.rs` | Whose fault a failure is                                                           |
| `crates/shipru-core/src/spec.rs`  | What an issue's text asks for in a form that needs no model to check |
| `src/alert.rs` | When a person has to hear of something, and how often |
| `src/installed.rs` | Where a program is installed, so its sandbox can read it |
| `src/ledger.rs`, `src/ledger.sql` | The record of events in SQLite: one writer, rows only added, checked when opened   |
| `src/metrics.rs` | Every number Shipru reports, computed from the ledger |
| `src/compare.rs` | Which model is best at a project's code: solved issues, given to each model again and graded by the project's own tests |
| `src/engine.rs`                   | The loop: which step comes next, who does it, and doing it once even after a crash |
| `src/workshop.rs`                 | Where a step happens: a fresh folder, a sandbox around it, an agent or the check in it |
| `src/agent.rs`                    | One session with any agent, over the Agent Client Protocol |
| `src/pi.rs` | What only Pi needs: its settings files and its token count |
| `src/config.rs` | The settings file, and what each known agent needs |
| `src/dashboard.rs`, `.html`, `.js` | A page that shows the metrics, and computes none of its own |
| `src/web.rs` | Answering a browser on this machine |
| `src/init.rs` | The first settings, guessed from a repository and this machine |
| `src/offers.rs` | The routers known by name, and what their models cost |
| `src/report.rs` | Which tests passed, read from the report that a project's check wrote |
| `src/sandbox.rs`                  | What a run may read, write and reach. Everything else is refused |
| `src/github/` | Issues in, pull requests, comments and verdicts out. `http.rs` asks and sorts errors, `linear.rs` takes the issues of Linear, `register.rs` makes the app, `sign_in.rs` gets tokens, `rules.rs` decides whether it is safe to ask for a merge |
| `src/alone.rs` | A small machine of its own for each check on Linux, so tests can start servers and reach nothing else that runs here |
| `src/local.rs` | A folder in place of GitHub, for `shipru try` |
| `src/git.rs`                      | Our copy of the code, and taking a change out of a folder without trusting it |
| `crates/shipru-core/src/verdict.rs` | The form a review must answer in |
| `src/log.rs` | One JSON log line per key step on standard error, each with its run, from every thread |
| `src/main.rs`                     | The command line. Answers go to standard output |
| `agents/` | The versions of the agents that a release was tested with |
| `package.sh`, `pyproject.toml` | What a release holds: the program for Linux in a wheel, and a lock of its installer |

## How an item moves

`ready` → `drafting` → `checking` → `reviewing` → `landing` → `landed`. A failed draft goes back to `ready`. If the code already does what the issue asks and a reviewer agrees, it is `already_done`, and nothing is merged. An item that needs a person is `stopped`, and one whose issue was closed or unlabelled is `withdrawn`. Labelling it again always makes it `ready`, and so does opening a closed one again. Somebody else's pull request with the review label starts at `reviewing`, gets its answer as a comment or through `verdict_command`, and ends as `reviewed`. Two weeks after a change landed, Shipru counts how many of its lines are still there.

Five rules hold in every version:

1. **The stage is computed, never stored alone.** Each row also says where it starts and ends. Opening the ledger computes every item again and refuses to run if a row disagrees.
2. **Only a checked commit lands.** The check, the review and the merge each name a commit, and it must be the last one written.
3. **Shipru's own faults cost the item nothing.** Every failure is ours, the draft's or the issue's, and code can't leave that out.
4. **Intent comes first.** Shipru records what it is about to do on GitHub, does it, then records what became of it. After a crash it looks instead of guessing.
5. **Nothing an agent wrote runs outside the sandbox.** Its git settings and hooks are never used, and a review can't change what it reviews.
