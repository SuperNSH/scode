#!/bin/sh
# Deaf ACP agent for the pgid tests (M17, second half): answers initialize and session/new,
# then never reads stdin again. Its own sleeper argument lets a test count its processes
# without colliding with tests/deaf_agent.sh.
IFS= read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
IFS= read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"deaf"}}'
trap '' INT
sleep 1002.5177
