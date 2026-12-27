#!/bin/sh
# tin with a pretend phone: shows a read, an approved write, a declined write and a refused payment.
# With an argument (./run.sh ask) you answer the prompts; without one, "run" then "no" are typed for you.
set -eu
cd "$(dirname "$0")"
dir=$(mktemp -d)
umask 077
python3 -c 'import secrets; print(secrets.token_hex(32))' > "$dir/token"
python3 -c 'import secrets; print(secrets.token_hex(32))' > "$dir/key"
sed "s|DIR|$dir|" policy.toml > "$dir/policy.toml"
export PRETEND_LOG="$dir/phone.log" PATH="$PWD/bin:$PATH"
: > "$PRETEND_LOG"
tin=../../target/debug/tin
answer() { exec python3 approve.py --token-file "$dir/token" --key-file "$dir/key" --callback http://127.0.0.1:7382/approvals/decision; }
if [ $# -gt 0 ]; then answer < /dev/tty & else printf 'run\nno\n' | answer & fi
server=$!
trap 'kill $server 2>/dev/null; rm -r "$dir"' EXIT
sleep 1
python3 agent.py "$tin" serve --stdio --platform android --policy "$dir/policy.toml" 2> "$dir/tin.log"
