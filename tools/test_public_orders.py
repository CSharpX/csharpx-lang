"""Check registration parsing and the opt-in boundary without contacting a relay."""
import json
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
import unittest
from unittest.mock import patch

import verify_public_orders as probe


def registration(address):
    return json.dumps({"type": "run.localhost.tunnel.registered", "data": {"address": address}})


class Registration(unittest.TestCase):
    def test_only_registered_hostname_is_used(self):
        for text in ("https://admin.localhost.run", '{"message":"https://example.app.lhr.life"}',
                     "null", "[]", '{"type":"other"}'):
            self.assertIsNone(probe.assigned_domain(text))
        for domain in ("stock.app.lhr.life", "stock-2.lhr.life"):
            self.assertEqual(probe.assigned_domain(registration(domain)), domain)

    def test_reject_malformed_or_unrelated_host(self):
        for domain in ("localhost", "127.0.0.1", "https://stock.app.lhr.life", "stock.lhr.life:443",
                       "stock.app.lhr.life.example.org", "stock.lhr.life/", "a.b.app.lhr.life",
                       "stock.lhr.life\n", None, 7):
            with self.assertRaises(ValueError):
                probe.assigned_domain(registration(domain))

    def test_default_uses_no_relay(self):
        with patch("sys.argv", ["probe", "--compiler", "csxx"]), patch.object(probe, "run") as run:
            with redirect_stdout(StringIO()):
                probe.main()
        run.assert_called_once()
        args, folder, relay = run.call_args.args
        self.assertIsInstance(folder, Path)
        self.assertFalse(args.public)
        self.assertIsNone(relay)


if __name__ == "__main__":
    unittest.main()
