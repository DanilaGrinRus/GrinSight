import unittest

import bridges

PRINT = "2B280B23E1107BB62ABFC40DDCC8824814F80A72"


class Tidy(unittest.TestCase):
    def test_dead_fronts_go_and_a_line_without_any_is_dropped(self):
        line = f"snowflake 192.0.2.3:80 {PRINT} url=https://a.example/ fronts=good.example,bad.example ice=stun:b.example:3478"
        self.assertEqual(bridges.tidy(line, lambda front: front == "good.example"), line.replace(",bad.example", ""))
        self.assertIsNone(bridges.tidy(line, lambda front: False))

    def test_only_known_kinds_and_whole_lines_are_taken(self):
        given = {
            "obfs4": [f"obfs4 192.0.2.1:443 {PRINT} cert=x iat-mode=0", "obfs4 192.0.2.1:443", 7],
            "meek": ["meek_lite 192.0.2.20:80 url=https://c.example front=d.example"],
            "webtunnel": [f"webtunnel 192.0.2.4:443 {PRINT} url=https://e.example"],
        }
        found = bridges.settings(given, lambda front: True)
        self.assertEqual([one["bridges"]["type"] for one in found], ["obfs4", "meek"])
        self.assertEqual(found[1]["bridges"]["bridge_strings"], ["meek_lite 192.0.2.20:80 255EE68D31F265C768A43907EB00449D674F0FD2 url=https://c.example front=d.example"])
        self.assertEqual(len(found[0]["bridges"]["bridge_strings"]), 1)


if __name__ == "__main__":
    unittest.main()
