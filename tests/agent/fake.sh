#!/bin/sh
# Speaks just enough of the Agent Client Protocol. $ACT is what it does when prompted, and $SAY its answer.
reply() { printf '{"jsonrpc":"2.0","id":%s,%s}\n' "$id" "$1"; }
update() { printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":%s}}\n' "$1"; }

exec 3>&1

while read -r line; do
  id=$(printf '%s' "$line" | sed -n -e 's/.*"id":\("[^"]*"\).*/\1/p' -e 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case $line in
  *'"method":"initialize"'*)
    reply '"result":{"protocolVersion":1,"agentInfo":{"name":"fake","version":"1.0"}}' ;;
  *'"method":"session/new"'*)
    [ -z "$REFUSE" ] || { reply '"error":{"code":-32000,"message":"Sign in first"}'; continue; }
    reply '"result":{"sessionId":"s"}' ;;
  *'"method":"session/prompt"'*)
    [ -z "$UNPAID" ] || { reply "\"error\":$UNPAID"; continue; }
    printf '%s' "$line" > "$HOME/prompt"
    eval "$ACT" >&2
    update '{"sessionUpdate":"usage_update","used":10,"size":100,"cost":{"amount":0.25,"currency":"USD"}}'
    update "{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"$SAY\"}}"
    reply '"result":{"stopReason":"end_turn","usage":{"inputTokens":10,"cachedReadTokens":80,"outputTokens":10,"totalTokens":100}}' ;;
  esac
done
