# Security

Shipru runs programs written by a model, on issues that anyone may have worded, with your code and your sign-ins nearby. This is what it does about that, and what it can't do.

## Reporting a weakness

Please [report it privately](https://github.com/nousergon/shipru/security/advisories/new), not in a public issue. Only the newest release gets fixes.

## What it protects

| Danger | What Shipru does |
| --- | --- |
| A stranger's issue starts work | Only an issue, or a pull request to review, that somebody with write access labelled is taken. In Linear, which knows nothing of that access, it is the people you name in the settings. If anybody else changes its words after that, it has to be labelled again. A commit pushed to such a pull request is reviewed at its own name, and merges nothing |
| An agent reads your files or keys | It sees one fresh copy of the code, its own throwaway home and its tools. The rest of your home is closed to it |
| An agent sends something out | It reaches its model's address and nothing else. Checks reach nothing, and on Linux have a network of their own |
| A key gets into a change or a review | A draft or a finding that holds a value the agent was given never gets to GitHub: its sign-in, its keys, and each value in your `env` of 16 characters or more. What a failed check printed shows those as `***` |
| Code in the change runs outside the sandbox | Git hooks and settings from a draft are never used. What installs packages runs on your default branch, before the draft is there |
| A draft changes your CI | GitHub runs a changed workflow with your secrets as soon as it is pushed, so a draft that touches one is refused. If you set `workflows = true`, it is pushed only after a review, and a person merges it |
| A draft changes what is installed | Its check runs with the packages of your default branch, and a person has to merge it. GitHub's own checks install what it asks for, as they run its tests: give them no secrets |
| A draft changes who may merge | Everything in `.github`, `CODEOWNERS`, `shipru.toml` and whatever you name in `hold` waits for a person |
| Something unreviewed is merged | The check, the review and the merge each name one commit, and it must be the last one. The App writes the verdict, so nobody else's counts. Where a branch has a merge queue GitHub can't ask for that verdict, and only Shipru's own steps stand behind it |
| A runaway bill | Each agent can have a limit for 24 hours. A crash loop can't spend past it |

## What it does not

- **A reviewer can be wrong,** or be talked into something by words in the code. Start with `level = "propose"`, where you merge.
- **The sandbox is the operating system's own.** A hole in the kernel is a hole in it. Shipru is no virtual machine.
- **An agent can repeat what it can read** to its own model. Don't keep secrets in the code.
- **On Ubuntu and on a Mac,** checks can't have a network of their own until you allow it. With `local_servers = true` they reach every server on the machine.
- **On Linux before 6.12,** a check can also reach a server that listens on a socket file outside `/run`, if you may.
- **Whoever can write to its folder or settings** controls it, as with any program of yours.
