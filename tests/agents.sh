#!/bin/sh
# Starts the real agents in the real sandbox, with a sign-in that is made up. Each must get as far as being told
# so by its model's own server. Anything else means an update of the agent, or of the system, broke the way there.
set -eu
praxis=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
npm install --silent --prefix "$work/agents" @agentclientprotocol/claude-agent-acp @agentclientprotocol/codex-acp
mkdir -p "$work/home/.codex" "$work/code"
echo '{"auth_mode":"apikey","OPENAI_API_KEY":"made-up"}' > "$work/home/.codex/auth.json"
git -C "$work/code" init -q
git -C "$work/code" -c user.name=test -c user.email=test@example.com commit -q --allow-empty -m start
printf 'Say hello\n\n## Acceptance\n\nThere is a file.\n' > "$work/issue.md"

failed=0
for agent in claude codex; do
    cat > "$work/$agent.toml" << END
folder = "$work/$agent"
[[repo]]
name = "o/r"
check = "true"
[agents.$agent]
family = "its own"
env = ["ANTHROPIC_API_KEY"]
[roles]
write = ["$agent"]
review = ["$agent"]
review_by = "any"
[limits]
write_minutes = 1
END
    HOME=$work/home ANTHROPIC_API_KEY=made-up PATH=$work/agents/node_modules/.bin:$PATH \
        "$praxis" --config "$work/$agent.toml" try "$work/issue.md" --code "$work/code" > "$work/said" 2>&1 || true
    if grep -q '"fault":"Ours(Credential)"' "$work/said"; then
        echo "$agent: reached its model"
    else
        echo "$agent: did not reach its model"
        cat "$work/said"
        failed=1
    fi
done
exit $failed
