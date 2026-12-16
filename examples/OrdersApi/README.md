# OrdersApi

This native HTTPS service reserves and cancels stock. A transaction
inserts an order and conditionally debits the stock row. Replaying an ID
with the same quantity returns its stored state. Concurrent cancellations
lock the order and credit the stock exactly once.

## Try the isolated test

From the source checkout, install PostgreSQL server tools (including
`initdb`, `pg_ctl` and `psql`), OpenSSL 3 and Python 3. Run as a regular user.

```sh
cargo build --release --locked
python3 -B tools/verify_orders_api.py --compiler target/release/csxx
python3 -B tools/verify_orders_service.py --compiler target/release/csxx
```

Use `--bindir PATH` for an unlisted PostgreSQL bin directory. The test creates
a disposable password-protected cluster, temporary TLS identity and token.
It checks responses and redacted logs, races 16 requests, forces a rollback
and reopens the service. See [endurance tests](../../docs/backend-stability.md#ordersapi-endurance).

## Run your own instance

Use a dedicated disposable [PostgreSQL database](../../docs/postgres.md)
with permission to create two tables, `csxx_stock` and `csxx_orders`.
Configure libpq with `PGHOST`, `PGPORT`, `PGUSER`, `PGDATABASE` and
`PGPASSFILE`. Configure the [TLS provider](../../docs/http-server.md#https).
Supply a PEM chain covering IP address `127.0.0.1` and its matching
unencrypted private key. Protect both the key and token files.

```sh
umask 077
openssl rand -hex 32 > orders.token
csxx run examples/OrdersApi --release -- chain.pem key.pem orders.token 8092
```

From another terminal, send a request with the CA certificate that issued
the server identity. The credential travels through standard input.

```sh
printf 'Authorization: Bearer %s\n' "$(cat orders.token)" |
  curl --cacert ca.pem -H @- -H 'Content-Type: application/json' \
  -X PUT --data '{"quantity":4}' https://127.0.0.1:8092/orders/7
```

| Operation | Result |
| --- | --- |
| `GET /stock` | Available units, initially 64 |
| `PUT /orders/{id}` | 201 on creation, 200 on replay, 409 on changed quantity or insufficient stock |
| `GET /orders/{id}` | 200 with the order, 404 if missing |
| `DELETE /orders/{id}` | 204 on cancellation or repeat, 404 if missing |

Use canonical positive 64-bit decimal IDs and a single integer quantity
from 1 to 64. Send the token on every request. [Middleware](../../docs/middleware.md)
rejects unauthorized requests and bodies over 256 bytes. The listener
caps bodies at 4 KiB before dispatch. Access logs go to standard error.

The process uses asynchronous PostgreSQL commands and up to eight leases.
Waiting for a lease suspends the caller. A timeout or database fault can
yield 503. Read the stored state before retrying an uncertain commit.

The shared-token command stays on loopback. See [service operations](../../docs/service-operations.md)
for the `--jwt` command, per-route permissions, rate limits, explicit
HTTPS interfaces, certificate replacement, `/metrics` and graceful shutdown.
Use test data. The sample has no schema migration engine.
