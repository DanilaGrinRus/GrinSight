import http.client
import json
from pathlib import Path
import runpy
import threading
import unittest


fixture = runpy.run_path(str(Path(__file__).with_name("__main__.py")))
Exchange = fixture["Exchange"]
MARKET = fixture["MARKET"]
AUTH = {"Authorization": "Bearer " + fixture["TOKEN"]}


class TestFixture(unittest.TestCase):
    def start(self, scenario):
        server = Exchange(0, scenario)
        server_thread = threading.Thread(target=server.serve_forever)
        server_thread.start()
        self.addCleanup(server_thread.join)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        return server.server_port

    def fetch(self, port, method, endpoint, value=None, authenticated=True):
        client = http.client.HTTPConnection("127.0.0.1", port, timeout=3)
        try:
            headers = dict(AUTH) if authenticated else {}
            body = json.dumps(value) if value is not None else None
            client.request(method, endpoint, body, headers)
            response = client.getresponse()
            return response.status, response.getheader("Retry-After"), json.loads(response.read())
        finally:
            client.close()

    def test_partial_fill_and_cancel(self):
        port = self.start("partial")
        fields = {"market": MARKET, "side": "buy", "price": "0.00000019", "qty": "8"}
        status, _, placed = self.fetch(port, "POST", "/orders", fields)
        self.assertEqual(200, status)
        self.assertEqual("4", placed["resting_qty"])
        self.assertEqual("4", placed["trades"][0]["qty"])
        _, _, page = self.fetch(port, "GET", "/orders")
        self.assertEqual("4", page["orders"][0]["qty_remaining"])
        status, _, _ = self.fetch(port, "DELETE", f"/orders/{placed['id']}")
        self.assertEqual(200, status)
        _, _, page = self.fetch(port, "GET", "/orders")
        self.assertEqual([], page["orders"])

    def test_lost_answer_does_not_mean_absent_order(self):
        port = self.start("lost-order-response")
        fields = {"market": MARKET, "side": "sell", "price": "0.00000019", "qty": "8.000000017"}
        with self.assertRaises(http.client.RemoteDisconnected):
            self.fetch(port, "POST", "/orders", fields)
        _, _, page = self.fetch(port, "GET", "/orders")
        self.assertEqual("8.000000017", page["orders"][0]["original_qty"])
        self.assertEqual(1, len(page["orders"]))

    def test_expired_offer_and_invalid_payload(self):
        port = self.start("expired")
        status, _, _ = self.fetch(port, "POST", "/grin/withdraw/start", {"amount": 2, "totp": "123456"})
        self.assertEqual(400, status)
        _, _, offer = self.fetch(port, "POST", "/grin/withdraw/start", {"amount": "2", "totp": "123456"})
        status, _, reply = self.fetch(port, "POST", "/grin/withdraw/finish", {
            "finish_key": offer["finish_key"], "slatepack": "fixture-only",
        })
        self.assertEqual(409, status)
        self.assertEqual({"ok": False}, reply)

    def test_status_does_not_leak_account_on_unauthorized_call(self):
        port = self.start("normal")
        status, _, reply = self.fetch(port, "GET", "/balances", authenticated=False)
        self.assertEqual(401, status)
        self.assertEqual({"error": "missing or invalid session"}, reply)

    def test_deposit_address_requires_session_and_explicit_usdt_network(self):
        port = self.start("normal")
        endpoint = "/deposit-address/USDT?network=polygon"
        status, _, reply = self.fetch(port, "GET", endpoint, authenticated=False)
        self.assertEqual(401, status)
        self.assertNotIn("address", reply)
        status, _, result = self.fetch(port, "GET", endpoint)
        self.assertEqual(200, status)
        self.assertEqual("polygon", result["network"])
        self.assertEqual("0x" + "a" * 40, result["address"])
        for path in ("/deposit-address/USDT", endpoint + "&network=ethereum", "/balances?network=polygon"):
            status, _, reply = self.fetch(port, "GET", path)
            self.assertIn(status, (400, 404))
            self.assertNotIn("address", reply)

    def test_failure_scenarios(self):
        port = self.start("rate-limit")
        status, delay, _ = self.fetch(port, "GET", "/status", authenticated=False)
        self.assertEqual((429, "9"), (status, delay))
        port = self.start("wrong-amount")
        _, _, wrong = self.fetch(port, "POST", "/grin/deposit", {"slatepack": "fixture-only"})
        self.assertEqual("3", wrong["amount"])
        port = self.start("malformed")
        status, _, wrong_shape = self.fetch(port, "GET", "/status", authenticated=False)
        self.assertEqual(200, status)
        self.assertIsInstance(wrong_shape, list)


if __name__ == "__main__":
    unittest.main()
