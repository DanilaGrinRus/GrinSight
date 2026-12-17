"""Loopback-only OrkoSwap fixture. No external connections and no wallet keys."""

import argparse
from decimal import Decimal, InvalidOperation
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import re
import time
from urllib.parse import urlsplit


TOKEN = "synthetic-session-only"
MARKET = "GRIN-BTC"
MAX_BODY = 64 * 1024
DECIMAL = re.compile(r"[0-9]{1,18}(?:\.[0-9]{1,12})?")
# Synthetic values only. Even the EVM networks have separate destinations.
USDT_NETWORKS = {
    "polygon": ("Polygon", "5", "0x" + "a" * 40),
    "ethereum": ("Ethereum (ERC20)", "10", "0x" + "b" * 40),
    "avalanche": ("Avalanche C-Chain", "5", "0x" + "c" * 40),
    "bsc": ("BNB Smart Chain (BEP20)", "5", "0x" + "d" * 40),
    "solana": ("Solana (SPL)", "5", "s" * 44),
    "tron": ("TRON (TRC20)", "20", "T" + "t" * 33),
}


def decimal(value):
    if not isinstance(value, str) or DECIMAL.fullmatch(value) is None:
        raise ValueError
    return Decimal(value)


def plain(value):
    """A decimal as the exchange writes it: digits and a point, never an exponent."""
    return format(value, "f")


class Exchange(HTTPServer):
    def __init__(self, port, scenario):
        super().__init__(("127.0.0.1", port), Handler)
        self.scenario = scenario
        self.requests = []
        self.orders = {}
        self.trades = []
        self.next_order = 1
        self.offer = None
        self.session_live = True
        self.btc_paused = True
        self.deposit_handler = None
        self.withdraw_offer_handler = None
        self.withdraw_finish_handler = None


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def setup(self):
        super().setup()
        self.connection.settimeout(3)

    def log_message(self, *_args):
        pass

    def reply(self, status, value, headers=None):
        raw = json.dumps(value, separators=(",", ":")).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.send_header("Connection", "close")
        for name, value in (headers or {}).items():
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(raw)
        self.close_connection = True

    def payload(self):
        length = int(self.headers.get("Content-Length", "0"))
        if not 0 < length <= MAX_BODY or self.headers.get("Transfer-Encoding"):
            raise ValueError
        raw = self.rfile.read(length)
        payload = json.loads(raw)
        if len(raw) != length or not isinstance(payload, dict):
            raise ValueError
        return payload

    def do_GET(self):
        self.handle_api("GET")

    def do_POST(self):
        self.handle_api("POST")

    def do_DELETE(self):
        self.handle_api("DELETE")

    def handle_api(self, method):
        target = urlsplit(self.path)
        network_query = (method == "GET" and target.path == "/deposit-address/USDT"
                         and target.query in {f"network={net}" for net in USDT_NETWORKS})
        if target.scheme or target.netloc or target.fragment or (target.query and not network_query):
            self.reply(400, {"error": "invalid endpoint"})
            return
        path = target.path + ("?" + target.query if network_query else "")
        self.server.requests.append((method, path))
        if self.server.scenario == "rate-limit":
            self.reply(429, {}, {"Retry-After": "9"})
            return
        if self.server.scenario == "malformed":
            self.reply(200, ["unexpected", "response"])
            return

        now = int(time.time())
        public = {
            "/markets": {"markets": [{
                "name": MARKET, "base": "GRIN", "quote": "BTC",
                "best_bid": "0.00000019", "best_ask": "0.00000020",
                "last_price": "0.00000020",
            }]},
            "/status": {"kill_switch": self.server.scenario == "paused", "assets": {
                "GRIN": {"deposits": "ok", "withdrawals": "ok"},
                "BTC": {"deposits": "paused" if self.server.btc_paused else "ok", "withdrawals": "ok"},
                "XMR": {"deposits": "ok", "withdrawals": "ok"},
                "WOW": {"deposits": "ok", "withdrawals": "ok"},
                "USDT-ETH": {"deposits": "ok", "withdrawals": "ok", "networks": {
                    net: {"deposits": "ok", "withdrawals": "ok", "label": label}
                    for net, (label, _, _) in USDT_NETWORKS.items()
                }},
            }},
            "/fees": {"min_deposit": {"GRIN": "1", "BTC": "0.0001", "XMR": "0.01", "WOW": "1", "USDT-ETH": "5"},
                      "usdt_networks": [
                          {"network": net, "label": label, "deposits": "ok", "min_deposit": minimum}
                          for net, (label, minimum, _) in USDT_NETWORKS.items()
                      ],
                      "min_withdrawal": {"GRIN": "1"},
                      "withdraw_fixed": {"GRIN": "0.02", "BTC": None},
                      "withdraw_percent": {"GRIN": "0.3", "BTC": "0.3"},
                      "zero_fee_trading": self.server.scenario == "zero-fee"},
            "/reserves/data": {"generated_ms": now * 1000, "assets": [
                {"asset": "GRIN", "held": "12", "owed": "10", "status": "covered"},
            ]},
            f"/markets/{MARKET}/book": {"best_bid": "0.00000019", "best_ask": "0.00000020"},
            f"/markets/{MARKET}/depth": {
                "bids": [{"price": "0.00000019", "qty": "500"}],
                "asks": [{"price": "0.00000020", "qty": "400"}],
            },
            f"/markets/{MARKET}/trades": {"trades": [
                {"id": 1, "qty": "8", "price": "0.00000020", "side": "sell", "time": now - 60},
            ]},
        }
        if method == "GET" and path in public:
            self.reply(200, public[path])
            return
        try:
            if method == "POST" and path == "/login":
                fields = self.payload()
                if (fields.get("username"), fields.get("password"), fields.get("totp")) != (
                    "synthetic", "fixture", "123456",
                ):
                    self.reply(401, {})
                else:
                    self.server.session_live = True
                    self.reply(200, {"token": TOKEN, "totp_enabled": True})
                return
            if self.headers.get("Authorization") != f"Bearer {TOKEN}" or not self.server.session_live:
                self.reply(401, {"error": "missing or invalid session"})
                return
            self.authenticated(method, path, now)
        except (ValueError, InvalidOperation, TypeError):
            self.reply(400, {"error": "invalid fixture payload"})
        except RuntimeError:
            self.reply(500, {"error": "synthetic wallet refused the operation"})

    def authenticated(self, method, path, now):
        if method == "POST" and path == "/logout":
            self.server.session_live = False
            self.reply(200, {"ok": True})
        elif method == "GET" and path == "/balances":
            self.reply(200, {"balances": [
                {"asset": "GRIN", "available": "10", "locked": "2"},
                {"asset": "BTC", "available": "0.0005", "locked": "0"},
            ]})
        elif method == "GET" and path == "/deposit-address/BTC" and not self.server.btc_paused:
            self.reply(200, {"asset": "BTC", "address": getattr(self.server, "btc_address", "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4")})
        elif method == "GET" and path in ("/deposit-address/XMR", "/deposit-address/WOW"):
            if getattr(self.server, "address_error", False):
                self.reply(503, {})
                return
            time.sleep(getattr(self.server, "address_delay", 0))
            asset = path.rsplit("/", 1)[1]
            self.reply(200, {"asset": asset, "address": "4" + "x" * 94 if asset == "XMR" else "W" + "w" * 96})
        elif method == "GET" and path.startswith("/deposit-address/USDT?network="):
            net = path.split("=", 1)[1]
            label, _, address = USDT_NETWORKS[net]
            self.reply(200, {"asset": "USDT", "network": net, "network_label": label, "address": address})
        elif method == "GET" and path == "/withdrawals":
            offer = self.server.offer
            public = {key: offer[key] for key in ("slate_id", "amount", "time_ms", "slatepack")} if offer else None
            self.reply(200, {"withdrawals": [], "offers": [public] if public else []})
        elif method == "GET" and path == "/orders":
            self.reply(200, {"complete": True, "checked_at": now, "orders": list(self.server.orders.values())})
        elif method == "GET" and path == "/trades/mine":
            self.reply(200, {"complete": True, "from": 0, "through": now, "trades": self.server.trades})
        elif method == "POST" and path == "/orders":
            self.place_order(self.payload(), now)
        elif method == "DELETE" and re.fullmatch(r"/orders/[1-9][0-9]*", path):
            order_id = int(path.rsplit("/", 1)[1])
            order = self.server.orders.pop(order_id, None)
            self.reply(200 if order else 404, {})
        elif method == "POST" and path == "/grin/deposit":
            fields = self.payload()
            if set(fields) != {"slatepack"} or not fields.get("slatepack"):
                raise ValueError
            if self.server.deposit_handler is None:
                amount, slatepack = "2", "BEGINSLATEPACK. synthetic ENDSLATEPACK."
            else:
                amount, slatepack = self.server.deposit_handler(fields["slatepack"])
            if self.server.scenario == "wrong-amount":
                amount = str(decimal(amount) + 1)
            self.reply(200, {"amount": amount, "slatepack": slatepack})
        elif method == "POST" and path == "/grin/withdraw/start":
            self.start_withdrawal(self.payload(), now)
        elif method == "POST" and path in ("/grin/withdraw/finish", "/grin/withdraw/cancel"):
            fields = self.payload()
            offer = self.server.offer
            if path.endswith("/cancel") and fields == {}:
                self.server.offer = None
                self.send_response(204)
                self.send_header("Connection", "close")
                self.end_headers()
                self.close_connection = True
                return
            accepted = offer is not None and fields.get("finish_key") == offer["finish_key"]
            accepted = accepted and bool(fields.get("slatepack")) and now < offer["expires_at"]
            if accepted:
                if self.server.withdraw_finish_handler is not None:
                    self.server.withdraw_finish_handler(fields["slatepack"])
                self.server.offer = None
                self.reply(200, {"withdrawal_id": 1, "status": "requested", "fee": offer["fee"], "receive": offer["receive"]})
            else:
                self.reply(409, {"ok": False})
        elif method == "POST" and path == "/withdrawals":
            fields = self.payload()
            if (not fields.get("address") or fields.get("totp") != "123456"
                    or decimal(fields.get("amount")) <= 0):
                raise ValueError
            self.reply(200, {"status": "waiting_operator"})
        else:
            self.reply(404, {})

    def start_withdrawal(self, fields, now):
        requested = decimal(fields.get("amount"))
        if requested <= 0 or fields.get("totp") != "123456":
            raise ValueError
        fee = "0.027" if self.server.scenario == "higher-withdrawal-fee" else "0.02"
        receive = str(requested - Decimal(fee))
        if self.server.withdraw_offer_handler is None:
            slate_id = "2e601064-cd99-45fa-b594-aa2ed20300dd"
            slatepack = "BEGINSLATEPACK. synthetic ENDSLATEPACK."
        else:
            slate_id, slatepack = self.server.withdraw_offer_handler(receive)
        offer = {
            "slate_id": slate_id,
            "amount": str(requested + (1 if self.server.scenario == "wrong-amount" else 0)),
            "fee": fee,
            "receive": receive,
            "expires_at": now - 1 if self.server.scenario == "expired" else now + 600,
            "expires_in_seconds": 0 if self.server.scenario == "expired" else 600,
            "slatepack": slatepack,
            "time_ms": now * 1000,
            "finish_key": "synthetic-withdrawal-key",
        }
        self.server.offer = offer
        self.reply(200, offer)

    def place_order(self, fields, now):
        side = fields.get("side")
        price = decimal(fields.get("price"))
        qty = decimal(fields.get("qty"))
        if fields.get("market") != MARKET or side not in ("buy", "sell") or price <= 0 or qty <= 0:
            raise ValueError
        order_id = self.server.next_order
        self.server.next_order += 1
        order = {"id": order_id, "market": MARKET, "side": side, "price": plain(price),
                 "original_qty": plain(qty), "time": now}
        trades = []
        remaining = qty
        if self.server.scenario == "partial":
            fill = qty / 2
            remaining -= fill
            trade = {"id": order_id + 1000, "market": MARKET, "side": side,
                     "price": plain(price), "qty": plain(fill), "time": now}
            self.server.trades.append(trade)
            trades.append(trade)
        self.server.orders[order_id] = {**order, "qty_remaining": plain(remaining)}
        if self.server.scenario == "lost-order-response":
            self.close_connection = True
            return
        if self.server.scenario == "partial-receipt":
            self.reply(200, {**order, "trades": None})
            return
        self.reply(200, {**order, "trades": trades, "resting_qty": plain(remaining)})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--scenario", choices=(
        "normal", "partial", "expired", "rate-limit", "wrong-amount",
        "malformed", "lost-order-response", "paused", "zero-fee", "higher-withdrawal-fee",
    ), default="normal")
    args = parser.parse_args()
    with Exchange(args.port, args.scenario) as server:
        print(server.server_port, flush=True)
        server.serve_forever()


if __name__ == "__main__":
    main()
