"""Plays the agent: starts tin, asks for four things and prints what came back."""
import json, os, subprocess, sys

tin = subprocess.Popen(sys.argv[1:], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)


def ask(method, params):
    tin.stdin.write(json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}) + "\n")
    tin.stdin.flush()
    return json.loads(tin.stdout.readline())["result"]


ask("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "example", "version": "1"}})
for tool, arguments in [
    ("system__battery", {}),
    ("urbandroid_sleep__createAlarm", {"hour": 7, "minute": 30}),
    ("system__tap", {"x": 540, "y": 1200}),
    ("ftband_mono__topUpPhone", {"phoneNumber": "+380000000000", "amount": 100.0}),
]:
    r = ask("tools/call", {"name": tool, "arguments": arguments})
    print(f"\nagent: {tool}\n  {'refused' if r.get('isError') else 'done'}: {r['content'][0]['text']}", flush=True)
tin.stdin.close()
tin.wait()
print("\nwhat reached the phone:")
print(open(os.environ["PRETEND_LOG"]).read(), end="")
