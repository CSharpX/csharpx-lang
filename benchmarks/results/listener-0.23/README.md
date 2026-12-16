# Scheduled loopback results for the 0.23 preview

This short run compares the existing poll backend before and after the
listener changes. Each SDK built the same [CapacityApi](../../../examples/CapacityApi)
sources with `--release`. One compute worker ran on an Apple M5 Pro, 24 GiB,
macOS 26.6.2 arm64 and Apple Clang 21. The load generator and service shared
the host. We completed the 0.22 sweep before starting 0.23. Order, local
scheduling and warm caches can affect these measurements.

Each row has a 0.2 s warmup, a 1 s measured phase and a separate 0.25 s
recovery check at 100 requests/s. Every expected response was checked.
The two workloads are `GET /fixed` and `POST /sum` with 64 integers.
Use the [method and limitations](../../../docs/listener-capacity.md) to
interpret the results. P99 measures scheduled start through completion
for successful replies. The rate column is offered requests per second.
The slots column is the application limit, with one additional exchange
available for control traffic or a 503 response.

These **exploratory** samples cannot establish a maximum sustainable rate,
a general speedup or grounds to replace the platform backend. Each cell
shows verified requests/s, P99 in ms, and the count of HTTP 503 responses.
A dagger marks a failed client calibration or excessive dispatch lag.
An asterisk marks a group outside the 20 ms P99 or 0.1% error budget.
A single rejection in 250 arrivals exceeds this error budget.

| Workload | Connection | Rate | Slots | 0.22 QPS / P99 / 503 | 0.23 QPS / P99 / 503 |
| --- | --- | ---: | ---: | ---: | ---: |
| fixed | close | 250 | 1 | 250.0 / 1.734 / 0 | 250.0 / 1.911 / 0 |
| fixed | close | 250 | 2 | 250.0 / 2.759 / 0 | 250.0 / 2.090 / 0 |
| fixed | close | 250 | 4 | 250.0 / 1.794 / 0 | 250.0 / 2.200 / 0 |
| fixed | close | 250 | 8 | 250.0 / 1.856 / 0 | 250.0 / 2.146 / 0 |
| fixed | close | 250 | 16 | 250.0 / 2.275 / 0 | 250.0 / 2.229 / 0 |
| fixed | close | 1250 | 1 | 1250.0 / 0.965 / 0 | 1247.0 / 0.616 / 3∗ |
| fixed | close | 1250 | 2 | 1249.0 / 0.849 / 1 | 1249.0 / 1.693 / 1 |
| fixed | close | 1250 | 4 | 1250.0 / 1.037 / 0 | 1250.0 / 3.757 / 0 |
| fixed | close | 1250 | 8 | 1250.0 / 0.806 / 0 | 1250.0 / 0.710 / 0 |
| fixed | close | 1250 | 16 | 1250.0 / 0.740 / 0 | 1250.0 / 1.263 / 0 |
| fixed | keep-alive | 250 | 1 | 250.0 / 1.305 / 0 | 250.0 / 1.747 / 0 |
| fixed | keep-alive | 250 | 2 | 250.0 / 1.428 / 0 | 250.0 / 2.925 / 0 |
| fixed | keep-alive | 250 | 4 | 250.0 / 1.305 / 0 | 250.0 / 2.954 / 0 |
| fixed | keep-alive | 250 | 8 | 250.0 / 1.362 / 0 | 250.0 / 1.353 / 0 |
| fixed | keep-alive | 250 | 16 | 250.0 / 1.692 / 0 | 250.0 / 1.248 / 0 |
| fixed | keep-alive | 1250 | 1 | 1249.0 / 0.741 / 1† | 1248.0 / 0.654 / 2∗ |
| fixed | keep-alive | 1250 | 2 | 1248.7 / 1.039 / 1† | 1249.0 / 1.039 / 1 |
| fixed | keep-alive | 1250 | 4 | 1250.0 / 1.286 / 0† | 1250.0 / 1.171 / 0 |
| fixed | keep-alive | 1250 | 8 | 1250.0 / 0.633 / 0† | 1250.0 / 1.012 / 0 |
| fixed | keep-alive | 1250 | 16 | 1250.0 / 0.625 / 0† | 1250.0 / 0.908 / 0 |
| json | close | 250 | 1 | 250.0 / 2.066 / 0 | 250.0 / 2.400 / 0 |
| json | close | 250 | 2 | 250.0 / 2.181 / 0 | 250.0 / 1.940 / 0 |
| json | close | 250 | 4 | 250.0 / 2.555 / 0 | 250.0 / 2.654 / 0 |
| json | close | 250 | 8 | 250.0 / 1.712 / 0 | 250.0 / 2.410 / 0 |
| json | close | 250 | 16 | 250.0 / 1.891 / 0 | 250.0 / 2.119 / 0 |
| json | close | 1250 | 1 | 1246.0 / 0.889 / 4∗ | 1240.0 / 2.613 / 10∗ |
| json | close | 1250 | 2 | 1248.0 / 0.864 / 2∗ | 1249.0 / 1.377 / 1 |
| json | close | 1250 | 4 | 1249.0 / 1.156 / 1 | 1250.0 / 1.554 / 0 |
| json | close | 1250 | 8 | 1250.0 / 1.272 / 0 | 1250.0 / 1.135 / 0 |
| json | close | 1250 | 16 | 1250.0 / 0.740 / 0 | 1250.0 / 0.749 / 0 |
| json | keep-alive | 250 | 1 | 250.0 / 1.508 / 0 | 250.0 / 1.548 / 0 |
| json | keep-alive | 250 | 2 | 250.0 / 1.322 / 0 | 250.0 / 1.298 / 0 |
| json | keep-alive | 250 | 4 | 250.0 / 1.305 / 0 | 250.0 / 2.293 / 0 |
| json | keep-alive | 250 | 8 | 250.0 / 1.512 / 0 | 250.0 / 1.591 / 0 |
| json | keep-alive | 250 | 16 | 250.0 / 1.461 / 0 | 250.0 / 1.362 / 0 |
| json | keep-alive | 1250 | 1 | 1248.0 / 0.725 / 2∗ | 1244.0 / 1.620 / 6∗ |
| json | keep-alive | 1250 | 2 | 1250.0 / 0.744 / 0 | 1250.0 / 0.921 / 0 |
| json | keep-alive | 1250 | 4 | 1250.0 / 0.724 / 0 | 1250.0 / 0.811 / 0 |
| json | keep-alive | 1250 | 8 | 1250.0 / 0.695 / 0 | 1250.0 / 0.721 / 0 |
| json | keep-alive | 1250 | 16 | 1250.0 / 0.940 / 0 | 1250.0 / 0.770 / 0 |

## Reproduction

- [0.22 raw report](macos-arm64-0.22.json.gz) with 29,988 successful responses and 12 overload responses in 30,000 scheduled arrivals. The SHA-256 of the decompressed JSON is `5d2b2d48e78b2a181f74140860ef08d81a9d8bdebc049e9e936179a0c3faec73`.
- [0.23 raw report](macos-arm64-0.23.json.gz) with 29,976 successful responses and 24 overload responses in 30,000 scheduled arrivals. The SHA-256 of the decompressed JSON is `c976114cac092be728eebf90ab348c959987f3f86d7cb4282636b4c1d1cb5f0d`.

The reports include calibration, all phase timestamps, the host, compiler,
runner and source digests, exact input hashes, per-process counters and
all error categories. Use fresh report paths from a checkout of the
[measured revision](https://github.com/CSharpX/csharpx-lang/tree/e8b38dfe8b432eef66da2433355cbf64a1c12d20).
Supply paths to the two SDKs built on the same host.

In these archived runs, `recovered` was sampled immediately after requesting
client shutdown. Use the recovery probes to assess response behavior only.
Later runs wait for idle client transports to close and allow an additional
100 ms before sampling the server. The newer client also retires known
closed sockets before issuing a request. The runtime releases input buffers
earlier on the invalid UTF-8 path, which these workloads do not exercise.

```sh
python3 benchmarks/listener_capacity.py --compiler /path/to/0.22/bin/csxx --quick --output target/baseline.json
python3 benchmarks/listener_capacity.py --compiler /path/to/0.23/bin/csxx --quick --output target/candidate.json
```
