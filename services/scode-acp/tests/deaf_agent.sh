#!/bin/sh
# Deaf ACP agent for the M17 test: answers initialize and session/new, then ignores SIGINT and
# never reads stdin again, so the service's prompt write blocks on the full pipe.
IFS= read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{}}}'
IFS= read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"deaf"}}'
trap '' INT
sleep 1000.7319
