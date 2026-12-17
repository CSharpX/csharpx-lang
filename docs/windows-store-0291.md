# StoreApi on a Windows 11 persistent volume

This development experiment isolates the optional wait policy. The
default still starts considering a delay at 12 slow commits out of 16.
The experiment requires 16 consecutive slow commits to enter that state.
Both stop below 12. See [the writer rules](../examples/StoreApi/README.md#experimental-wait-policy)
and the [reproduction instructions](../benchmarks/store-arrivals/wait-policy/README.md).

## Host and comparison

The December 18, 2026 run used Windows 11 Pro for Workstations, build
26300 x64, an Intel Core Ultra X7 358H with 16 logical processors and
31.5 GiB of visible memory. SQLite files and their journals lived on a
fixed NTFS volume on a YMTC PC411-1TB-D NVMe SSD, with 512-byte logical
and 4,096-byte physical sectors. The boot volume shares the device.
The load generator, server and reports ran on that same computer.
The HTTP listener used loopback. Other host activity was uncontrolled.

The service loaded Windows SQLite 3.53.4. The Python 3.12.10 verifier
used SQLite 3.49.1. Both arms used the x64 native compiler from
[CI 49973251607](https://github.com/CSharpX/csharpx-lang/actions/runs/49973251607),
version `0.29.0-alpha.1`, LLVM-MinGW Clang 23.1.7 and release optimization.
These timings measure an application change with a fixed compiler. They
predate the channel GC accounting change in this development cycle.

* A runs the checkout's StoreApi with the default wait rule. B compiles
  a separate copy with only the final wait argument set to `true`.
  No timed invocation uses the passive checkpoint or writer probe.
* Both arms require WAL and at least FULL synchronization on each open,
  including after recovery. Both limit groups to 16, use savepoints and
  reply after commit. No extra retries, clients or backlog were added.
* The historical [0.29 application](https://github.com/CSharpX/csharpx-lang/tree/1f771df/examples/StoreApi)
  relied on the system synchronization setting. A includes the new
  explicit check. This experiment cannot quantify its cost or the
  performance difference from the historical binary.

## Mixed reads and writes

Each client count ran 12 alternating pairs and two separate SQL profiles
per arm. Four workers served 32 slots for eight clients and 64 slots for
32 clients. Every timed request sequence used POST, PUT, GET and
DELETE. Times below are pooled nearest ranks in milliseconds, computed
from individual requests. The [guard](../benchmarks/store_crud_gate.py)
compares each of the eight ranks against a maximum 10% increase.

| Clients | Method | Requests per arm | A P99 | B P99 | A P99.9 | B P99.9 |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 8 | GET | 12,288 | 1.0401 | 0.9980 | 1.4303 | 1.3275 |
| 8 | Writes | 36,864 | 6.3699 | 6.3266 | 10.0591 | 10.3370 |
| 32 | GET | 36,864 | 2.1513 | 2.1116 | 3.3818 | 3.4571 |
| 32 | Writes | 110,592 | 7.9710 | 8.0980 | 11.3397 | 11.6946 |

All eight comparisons met the budget. The largest increase was 3.13%
for write P99.9 at 32 clients. There is no consistent improvement across
these ranks. Repeating the experiment on another host or time period
may change the direction.

## Recovery and resources

Both policies passed interrupted-client, injected write failure, reply
ownership, ID, revision, sequence and integrity checks with one and four
workers under normal and stress GC. A separate paced run used policy A,
eight clients, four workers and 32 slots for 120 seconds per GC mode.
It checked 79,200 responses per mode including 30,000 successful writes.
The latency columns here are histogram upper bounds in milliseconds.

| GC | All P99 | All P99.9 | Write P99 | Write P99.9 | Sampled peak RSS | Maximum handle growth | Late waves |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Normal | 9.387 | 17 | 11 | 22 | 13.59 MiB | 3 | 1 |
| Stress | 13 | 20 | 14 | 25 | 8.22 MiB | 3 | 5 |

Both processes restarted with the expected surviving row and sequence.
The sampled WAL peak was 4,124,152 bytes in both modes, below the 32 MiB
budget. No measured request exceeded 100 ms. Pacing can stretch when a
wave runs late. This test cannot establish fixed-rate capacity, long-term
memory stability or physical power-loss recovery.

## Evidence identifiers

SHA-256 digests identify the original private files for later replay.
They do not authenticate the hardware or substitute for a fresh run.

| File | SHA-256 |
| --- | --- |
| Compiler | `d3268e6a4d0df73a13466becda2991025d038d2d3f2b92177679cbcd423e70d2` |
| Trial harness | `d758adacdf724e5f5a21ec8db23a967ddee4ef97292eb5a661a08c845e4c6228` |
| Paired CRUD, 8 clients | `8630cc959ad8de8599f4070d28ca00d57e2c88d73eba093f4cb6020e3f186165` |
| Paired CRUD, 32 clients | `556dd3181b620715d60f5957081bb76705d80387eb2a05e91d4cd81780fc7113` |
| Paced run, A | `9219a95fb1bea956ab9384140d874fa43a65befb3aef9df8c67e04f5866898b0` |
