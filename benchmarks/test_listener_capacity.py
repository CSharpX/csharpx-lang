"""Check the scheduled HTTP workload, event accounting and budgets without sockets."""

import asyncio
from contextlib import asynccontextmanager, redirect_stderr, redirect_stdout
import errno
from io import StringIO
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import AsyncMock, patch

import listener_capacity as bench


def settings(**overrides):
    return SimpleNamespace(**dict(dict(clients=8, timeout=1, p99_ms=10, max_error=0.01,
                                       lag_ms=5), **overrides))


def measured(*rows):
    return {"duration_ns": bench.NS, "rows": rows, "peak_clients": 3}


def success(ms):
    return [0, 100, 200, ms * 1_000_000, "ok", 200, False]


class TestMeasurement(unittest.TestCase):
    def test_fixtures_have_an_independent_body_oracle(self):
        cases = bench.fixtures("json", "keep-alive")
        self.assertEqual(len({row[2] for row in cases}), 32)
        for request, media, expected in cases:
            headers, body = request.split(b"\r\n\r\n")
            self.assertIn(b"Connection: keep-alive\r\n", headers)
            self.assertIn(f"Content-Length: {len(body)}".encode(), headers)
            self.assertEqual(media, b"application/json")
            values = json.loads(body)
            self.assertEqual(len(values), 64)
            self.assertEqual(json.loads(expected), {"count": 64, "sum": sum(values)})

    def test_nearest_rank_and_pooled_rows(self):
        self.assertEqual(bench.percentiles([])["p99_ms"], None)
        a = measured(*(success(i) for i in range(1, 100)))
        b = measured(success(500))
        result = bench.summarize([a, b])
        self.assertEqual(result["scheduled"], {"p50_ms": 50, "p95_ms": 95, "p99_ms": 99})
        self.assertEqual(result["goodput_qps"], 50)
        self.assertEqual(result["wire"]["p99_ms"], 98.9998)
        self.assertEqual(result["dispatch_lag"]["p99_ms"], 0.0001)

    def test_planned_denominator_keeps_each_failure_and_includes_dispatch_delay(self):
        rows = [[0, None, None, None, "unsent", None, False],
                [0, 1, None, 2, "timeout", None, False],
                [0, 1, None, 2, "refused", None, False],
                [0, 1, 2, 3, "overload", 503, False],
                [0, 9_000_000, 9_500_000, 10_000_000, "ok", 200, True]]
        result = bench.summarize([measured(*rows)])
        self.assertEqual(result["error_fraction"], 0.8)
        self.assertEqual(result["goodput_qps"], 1)
        self.assertEqual(result["scheduled"]["p99_ms"], 10)
        self.assertEqual(result["wire"]["p99_ms"], 0.5)
        self.assertEqual(result["reused_successes"], 1)
        self.assertEqual(sum(result["counts"].values()), len(rows))
        self.assertEqual(bench.classification(result, settings()), "inconclusive")

    def test_budget_edges_and_inconclusive_runs(self):
        values = [success(10)] * 99 + [[0, 1, None, 1000, "timeout", None, False]]
        summary = bench.summarize([measured(*values)])
        self.assertEqual(bench.classification(summary, settings()), "within_budget")
        self.assertEqual(bench.classification(summary, settings(p99_ms=9)), "outside_budget")
        self.assertEqual(bench.classification(summary, settings(max_error=0)), "outside_budget")
        self.assertEqual(bench.classification(summary, settings(), False), "inconclusive")
        for reason in ("client_limit", "unsent", "status", "mismatch"):
            values[-1][4] = reason
            result = bench.summarize([measured(*values)])
            expected = "invalid" if reason in ("mismatch", "status") else "inconclusive"
            self.assertEqual(bench.classification(result, settings()), expected)
        delayed = bench.summarize([measured([0, 8_000_000, 8_000_000, 9_000_000, "ok", 200, False])])
        self.assertEqual(bench.classification(delayed, settings()), "inconclusive")

    def test_profiles_and_parameter_guards(self):
        with TemporaryDirectory() as temp, redirect_stderr(StringIO()):
            path = Path(temp) / "run.json"
            out = ["--output", str(path)]
            config = bench.arguments(out)
            self.assertEqual(config.slots, [1, 2, 4, 8, 16])
            self.assertEqual((config.warmup, config.seconds, config.rounds), (15, 60, 3))
            self.assertEqual(bench.arguments(out + ["--quick", "--slots", "2,8"]).slots, [2, 8])
            for option in (["--rates", "0"], ["--slots", "1,1"], ["--slots", "32"],
                           ["--max-error", "nan"], ["--clients", "0"], ["--timeout", "inf"],
                           ["--modes", "http"], ["--workloads", "bad"], ["--seconds", "0"]):
                with self.assertRaises(SystemExit):
                    bench.arguments(out + option)
            path.touch()
            with self.assertRaises(SystemExit):
                bench.arguments(out)


class TestSchedule(unittest.IsolatedAsyncioTestCase):
    async def test_known_eof_retires_before_assignment_but_a_failed_write_is_not_retried(self):
        clients = bench.Clients(1, "fixed", "keep-alive")
        closed, sent = [], []
        stale, ready = asyncio.StreamReader(), asyncio.StreamReader()
        stale.feed_eof()
        ready.feed_data(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n"
                        b"Content-Type: text/plain\r\nConnection: keep-alive\r\n\r\nok")
        writer = SimpleNamespace(is_closing=lambda: False, write=sent.append, drain=AsyncMock(),
                                 close=lambda: closed.append("used"))
        clients.idle.extend([(ready, writer), (stale, SimpleNamespace(close=lambda: closed.append("eof")))])
        with patch.object(asyncio, "open_connection", new=AsyncMock()) as connect:
            for outcome in ("ok", "transport"):
                row = [0, None, None, None, "unsent", None, False]
                await clients.request(row, 0, bench.perf_counter_ns(), 1)
                self.assertEqual(row[4:], [outcome, 200 if outcome == "ok" else None, True])
                writer.drain.side_effect = ConnectionResetError()
            connect.assert_not_awaited()
        self.assertEqual((clients.retired, len(sent), closed), (1, 2, ["eof", "used"]))

    async def test_idle_connections_are_drained_even_after_a_reset(self):
        clients = bench.Clients(1, "fixed", "keep-alive")
        writers = [SimpleNamespace(close=lambda: None, wait_closed=AsyncMock()) for _ in range(2)]
        writers[0].wait_closed.side_effect = ConnectionResetError()
        clients.idle.extend((None, writer) for writer in writers)
        await clients.close()
        self.assertEqual(clients.idle, [])
        for writer in writers:
            writer.wait_closed.assert_awaited_once()

    async def test_inflight_cap_preserves_all_planned_arrivals_and_drain(self):
        async def fake(row, index, epoch, timeout):
            row[:] = success(50)

        # The clock jumps forward before the second arrival. All overdue
        # calls stay on their original schedule, even with just one client.
        with patch.object(bench, "perf_counter_ns", side_effect=[0] + [60_000_000] * 5):
            phase = await bench.arrivals(SimpleNamespace(request=fake), 100, 0.04, settings(clients=1))
        self.assertEqual(phase["duration_ns"], 50_000_000)
        self.assertEqual([r[0] for r in phase["rows"]], [0, 10_000_000, 20_000_000, 30_000_000])
        self.assertEqual([r[4] for r in phase["rows"]], ["ok", "unsent", "unsent", "unsent"])
        self.assertEqual(phase["peak_clients"], 1)
        self.assertEqual(bench.summarize([phase])["goodput_qps"], 20)

    async def test_failed_task_cannot_disappear_from_completed_set(self):
        async def fake(row, index, epoch, timeout):
            if index == 0:
                raise RuntimeError("observed")
            row[4] = "timeout"

        with self.assertRaisesRegex(RuntimeError, "observed"):
            await bench.arrivals(SimpleNamespace(request=fake), 100, 0.02, settings())

    async def test_capacity_requires_coverage_calibration_reuse_and_recovery(self):
        @asynccontextmanager
        async def serve(*_):
            yield 1, 1

        def create(amount, ms, reused):
            row = success(ms)
            row[6] = reused
            sample = measured(*([row] * amount))
            return dict(sample, summary=bench.summarize([sample]))

        async def classify(count=10000, control=True, reused=True, recovery=2, lag=0):
            options = settings(rounds=3, seconds=60, warmup=15, recovery=3, smoke=False)
            controls = {("fixed", "keep-alive", 500): {"passed": control}}
            replies = [create(1, 1, True), create(count, 2, reused), create(10, recovery, reused)]
            replies[2]["summary"]["dispatch_lag"]["p99_ms"] = lag
            with patch.object(bench, "serve", serve), patch.object(bench, "resources", return_value={}), \
                    patch.object(bench, "phase", AsyncMock(side_effect=replies * 3)), redirect_stdout(StringIO()):
                group = await bench.group("app", {}, controls, "fixed", "keep-alive", 8, 500, options)
            return group["qualified"], group["verdict"]

        self.assertEqual(await classify(), (True, "within_budget"))
        self.assertEqual(await classify(count=9999), (False, "within_budget"))
        self.assertEqual(await classify(control=False), (True, "inconclusive"))
        self.assertEqual(await classify(reused=False), (True, "inconclusive"))
        self.assertEqual(await classify(recovery=11), (True, "outside_budget"))
        self.assertEqual(await classify(lag=10), (True, "inconclusive"))

    async def test_transport_failure_classes(self):
        for error, result in [(ConnectionRefusedError(), "refused"), (asyncio.TimeoutError(), "timeout"),
                              (OSError(errno.EMFILE, "client limit"), "client_limit"),
                              (ConnectionResetError(), "transport")]:
            row = [0, None, None, None, "unsent", None, False]
            with patch.object(asyncio, "open_connection", new=AsyncMock(side_effect=error)):
                await bench.Clients(1, "fixed", "close").request(row, 0, bench.perf_counter_ns(), 1)
            self.assertEqual(row[4], result)
            self.assertIsNone(row[2])
            self.assertGreaterEqual(row[3], row[1])

    async def test_exact_status_headers_body_and_reuse(self):
        async def check(wire, mode="close"):
            stream = asyncio.StreamReader()
            stream.feed_data(wire)
            stream.feed_eof()
            return await bench.response(stream, b"text/plain", b"ok", mode)

        ok = (b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n"
              b"Content-Type: text/plain\r\nConnection: close\r\n\r\nok")
        self.assertEqual(await check(ok), ("ok", 200))
        self.assertEqual(await check(ok, "keep-alive"), ("mismatch", 200))
        self.assertEqual(await check(ok + b"x"), ("mismatch", 200))
        self.assertEqual(await check(ok.replace(b"ok", b"xx")), ("mismatch", 200))
        self.assertEqual(await check(ok.replace(b"200", b"400")), ("status", 400))
        busy = ok.replace(b"200", b"503").replace(b": 2", b": 4").replace(b"ok", b"busy")
        self.assertEqual(await check(busy, "keep-alive"), ("overload", 503))
        self.assertEqual(await check(busy.replace(b"busy", b"oops")), ("mismatch", 503))
        with self.assertRaises(ValueError):
            await check(ok.replace(b"Length: 2", b"Length: 2\r\nContent-Length: 2"))
        with self.assertRaises(asyncio.IncompleteReadError):
            await check(ok[:-1])


if __name__ == "__main__":
    unittest.main()
