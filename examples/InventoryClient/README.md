# InventoryClient

Send one request to [InventoryApi](../InventoryApi/README.md) on IPv4
loopback using the native [HTTP client](../../docs/http-async.md).
The server owns the SQLite file.

In a checkout or extracted SDK, start the service in one terminal. Pick a
fresh database path so the example starts with 64 units. The server exits
after the eight requests below.

```sh
csxx run examples/InventoryApi --release -- inventory-demo.db 8091 8
```

In a second terminal, check stock, reserve three units under ID 7 and
repeat the same request. Stock falls to 61 just once.

```sh
csxx run examples/InventoryClient --release -- 8091
csxx run examples/InventoryClient --release -- 8091 7 3
csxx run examples/InventoryClient --release -- 8091 7 3
csxx run examples/InventoryClient --release -- 8091 7
csxx run examples/InventoryClient --release -- 8091
```

Cancel the reservation, read the saved record and check stock again.

```sh
csxx run examples/InventoryClient --release -- 8091 7 --cancel
csxx run examples/InventoryClient --release -- 8091 7
csxx run examples/InventoryClient --release -- 8091
```

```text
Cancelled reservation 7.
{"id":7,"quantity":3,"state":"cancelled"}
{"available":64}
```

## Command line

`InventoryClient PORT [id [quantity|--cancel]]` accepts a port from 1
through 65535, a positive decimal 64-bit ID without leading zeros and a
quantity from 1 through 64.

| Arguments after the port | Request | Result |
| --- | --- | --- |
| None | `GET /stock` | Available units |
| `id` | `GET /reservations/{id}` | Saved reservation |
| `id quantity` | `PUT /reservations/{id}` | New or previously saved reservation |
| `id --cancel` | `DELETE /reservations/{id}` | Cancellation confirmation |

Retry a reservation with the same ID and quantity to read its current
state. A cancelled ID stays cancelled. Use a fresh ID to reserve again.
Changing the quantity for an existing ID or requesting more units than
remain returns HTTP 409. An unknown ID on read or cancellation returns
HTTP 404.

Success writes the response JSON or cancellation confirmation to standard
output. HTTP errors write the status and body to standard error. The
client exits with 0 on success, 1 on a request failure or 2 on invalid
arguments.
