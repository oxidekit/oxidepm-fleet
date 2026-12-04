# Fleet dashboard

Run `fleet web` to start the read-only dashboard at
`http://127.0.0.1:9620/`. Use `--listen 127.0.0.1:PORT` to select a
different port. A private `FLEET_HOME/web.toml` can set
`listen = "127.0.0.1:9620"` as a saved default. The listener prints the bound URL. Every other IP address
is refused. Host headers must name `127.0.0.1` or `localhost` with the
listener port. Port 80 also accepts those names without a port.

Fleet creates `FLEET_HOME/web.key` with mode `0600`. In a browser, sign in
as `fleet` and use the contents of that file as the password. API clients
can send the same key using the Bearer scheme in the `Authorization`
header. Keep the key in the private file and supply it through headers. The dashboard and
all resources require authentication. Responses use a restrictive content
security policy and browser cache controls. The browser loads styles from
embedded Fleet assets.

The dashboard at `/` and the JSON snapshot at `/api/dashboard` show
recent router decisions, quota and presence, holds, gate assessments and
verdicts, recorded merge proposals, and local mailbox threads. Router
decisions, gates and proposals each show up to 64 records. Updates are
visible on a fresh request. Use the Fleet CLI for state changes and
acknowledgments. Select a mailbox thread to open its timeline.
[Mailbox threads](threads.md)

Optional inputs are private regular files in `FLEET_HOME`, owned by the
current user with mode `0600`. Each may be up to 256 KiB.

| File | Contents |
| --- | --- |
| `web-recorded.json` | A JSON object with optional `questions` and `hosts` arrays. Each question has `id`, `text` and Unix seconds in `asked_at`. Each host has `name` and `observed_at` in Unix seconds or null. Host observations become stale after five minutes. A missing or future timestamp shows unknown. |
| `web-train.json` | A recorded `fleet train plan` JSON result containing `free_slots`, `queue` and `batches`. Areas held by applying lanes appear as area locks. |
| `morning-report.txt` | A recorded UTF-8 report. The dashboard links to it when present and displays it as plain text. |

The API returns version 1 JSON. `GET` and `HEAD` are supported on every
route. A missing or invalid key returns 401, an unrecognized Host returns
403, and other methods return 405 with an `Allow` header. Missing inputs
show empty panels or an unavailable report. Invalid private data returns
503 without disclosing file contents. The Fleet store opens read-only.
The listener reads recorded files and store rows only.

owner-seen check pending (question D)
