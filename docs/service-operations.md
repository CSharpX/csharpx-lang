# Operating the OrdersApi service

[OrdersApi](../examples/OrdersApi/README.md) builds directly to a native
executable. Use a disposable database for evaluation. Existing installations
can keep the loopback token-file command. The following mode adds per-route
permissions, rate limiting, metrics and operator controls.

## Start with a private endpoint

Configure [libpq](postgres.md) and [OpenSSL 3](http-server.md#https).
Use a separate RSA **public** key for tokens. Keep the signing key at the
issuer. Use a restricted directory outside the repository for credentials
and control files. Run the executable under a dedicated account.

```sh
csxx build examples/OrdersApi --release
examples/OrdersApi/bin/Release/OrdersApi chain.pem key.pem \
  --jwt issuer-public.pem https://issuer.example orders \
  --port 8092 --rate 300 --control /path/to/private/orders
```

Use `OrdersApi.exe` on Windows and choose a local control path there.
The defaults are `127.0.0.1`, an OS-assigned port, 300 requests per
one-second window and no file controls. Wait for the listening message
after schema initialization. Consume both output streams continuously.

| Request | Required scope |
| --- | --- |
| `GET /stock`, `GET /orders/{id}` | `orders.read` |
| `PUT /orders/{id}`, `DELETE /orders/{id}` | `orders.write` |
| `GET /metrics` | `metrics.read` |

See the [accepted JWT profile](middleware.md#signed-tokens-and-permissions).
The rate budget includes rejected and monitoring requests. It is shared
across the process's single router. One client can use the whole budget.
The sample grants access by operation, with no record-level ownership check.

### Listen beyond loopback

Only the HTTPS overload accepts an explicit IPv4 address. `--bind ADDRESS`
selects a local interface. `0.0.0.0` selects **all IPv4 interfaces**. Choose
a certificate covering the actual name or address used by clients. DNS names
and IPv6 are unsupported bind arguments. The listener does not manage DNS,
ingress policy or firewalls. Keep evaluation isolated. CI exercises live
traffic on loopback and tests the wildcard and peer policy in memory.
Direct public binding, production load balancing and live traffic require
independent validation.

### Verify a read-only deployment

Run from a source checkout on a disposable host with the prerequisites
above. The default check uses loopback only, as does CI.

```sh
python3 -B tools/verify_public_orders.py --compiler target/release/csxx
```

The manual `Read-only HTTPS trial` workflow runs this opt-in check on a
fresh Linux host. It has no push or pull-request trigger.

On a disposable Linux test host with OpenSSH, add `--public` to opt in to a
temporary public HTTPS hostname. This publishes a separate six-request
[stock service](../tests/native/public_stock.csxx) with only `GET /stock`.
It reuses the OrdersApi PostgreSQL initialization and query against fresh
synthetic data. The relay terminates client TLS and sees the test traffic.
The client verifies the public certificate. An anonymous OpenSSH connection
forwards requests from the HTTPS edge to one HTTP loopback port. The driver
pins the [relay host key](https://localhost.run/docs/security), disables
agent forwarding and sends no client credentials. No management route,
order data or writes are part of the check. The private CI path instead
terminates TLS at the native listener with a temporary certificate.

The driver sends one request and five concurrent requests. It requires
six HTTP 200 replies with the expected inventory and six matching origin
log entries, closes the relay and removes the database. The relay has a
100-second watchdog. Public DNS, relay connectivity and certificate trust
are prerequisites. This only checks temporary ingress. Exercise the full
JWT service, writes, rotation and drain separately on loopback with
`python3 -B tools/verify_orders_service.py --compiler target/release/csxx`.

### Rotate the TLS identity

Stage a complete PEM chain and matching unencrypted PEM key. Replace the
two startup files before publishing a new, nonempty generation string to
`PATH.reload` by atomic rename in the same directory. The owner checks the
latest generation every 250 ms while it can make progress. A successful swap
logs `tls.reloaded`. New handshakes use the replacement. Established
sessions retain their existing identity. A load or key mismatch logs
`tls.reload_failed` and retains the active context. Repair the files and
publish a different generation for a retry. Check trust, expiry and names
from a fresh client. This command does not rotate the JWT verification key.
Restart with the new public key when changing issuers.

### Drain and stop

Create `PATH.stop` in the same protected directory or signal the executable
with SIGINT or SIGTERM on Unix, or console Ctrl+C or Ctrl+Break on Windows.
Remove a stale stop file before a restart. The server emits `server.draining`,
ends idle and unfinished reads, stops accepting work and lets decoded
requests finish. After 20 further 250 ms ticks the owner requests cancellation
of outstanding database operations. This is a cooperative grace period.
A stalled owner, database cleanup or a pending response can extend shutdown.
A forced process kill skips the drain. Reconcile uncertain writes by order ID
before retrying. The final `server.stopped` record includes the last metrics
after the pool has been cleared.

## Interpret the metrics

`GET /metrics` returns a JSON snapshot in the owner loop, including the
current scrape. Counters reset when the server restarts.

| Field | Meaning |
| --- | --- |
| `requests` | Fully decoded requests handed to routing |
| `completed`, `write_failures` | Finished response writes and failed writes |
| `in_flight` | Handlers and response writes still active |
| `accept_failures` | Failed reads or accepts outside draining, including idle slot timeouts |
| `server_errors` | Completed responses with a 5xx status |
| `unauthorized`, `forbidden`, `rate_limited` | Authentication, permission and budget rejections |
| `buffered_bytes` | Listener buffer accounting, excluding TLS and process memory |
| `draining` | 1 during shutdown, otherwise 0 |

At a stable observation point `requests = completed + write_failures + in_flight`.
Empty accept slots time out after 15 seconds, even with no connected client.
Do not treat `accept_failures` as a count of failed client requests.
Correlate changes with redacted [request logs](middleware.md#json-events).
Track database sessions, process memory, open handles, client-side latency
and errors separately. There is no metrics exporter or alert service.
The sample permits 32 concurrent listener slots and eight database leases.
Pool acquisition and statement timeouts are five seconds each, with a
1.5 second database lock timeout. A failed or canceled database operation
can produce 503. A successful write to the socket cannot prove client receipt.

## Reproduce the integration test

From a source checkout with the [test prerequisites](../examples/OrdersApi/README.md)
run the following commands.

```sh
cargo build --locked --release
python3 -B tools/verify_orders_service.py --compiler target/release/csxx
```

The driver uses a temporary PostgreSQL cluster, generated credentials,
one compute worker and forced GC. It holds a real inventory row lock,
checks monitoring progress, requests a drain, releases the lock and verifies
the committed order, stock balance, session cleanup and log counts. It also
checks permission failures, the rate window, TLS replacement and retention
of the old identity after a failed reload. Run [endurance tests](backend-stability.md#ordersapi-endurance)
separately. A passing integration test alone cannot qualify a release.
