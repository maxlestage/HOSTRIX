#!/usr/bin/python3
"""An alert of HOSTRIX to a ntfy server.

One line of JSON comes in, one line goes out for each thing asked. There is no
network here: HOSTRIX makes the request, and adds the token, never seen here.
"""

import json
import sys

PRIORITY = {"info": 3, "warning": 4, "critical": 5}


def say(message):
    print(json.dumps(message), flush=True)


def main():
    call = json.loads(sys.stdin.readline())
    if call["op"] == "trial":
        # When it is installed: it only says that it runs.
        return say({"op": "done"})
    told = call["notification"]
    about = f" ({told['app']})" if told["app"] else ""
    say({
        "op": "https",
        "method": "POST",
        "host": "$server",
        "path": "/",
        "headers": {"content-type": "application/json"},
        "body": json.dumps({
            "topic": call["settings"]["topic"],
            "title": f"{told['server']}: {told['title']}{about}",
            "message": told["message"],
            "priority": PRIORITY.get(told["severity"], 3),
        }),
    })
    answer = json.loads(sys.stdin.readline())
    if answer.get("status") == 200:
        return say({"op": "done"})
    why = answer.get("error", {}).get("message") or f"ntfy answered {answer.get('status')}"
    say({"op": "failed", "message": why})


main()
