#!/usr/bin/env python3
"""Offline mock of both upstream APIs, for development and agent smoke tests.

Serves synthetic data on 127.0.0.1:8899 covering every pipeline branch:
  POST /chat/...    chat-completion endpoint (per-desk analyst briefs)
                      - RATES / TECH:  clean JSON briefs (TECH highest confidence)
                      - ENERGY:        JSON wrapped in a ```json fence
                      - GEOPOLITICS:   HTTP 500 (exercises retry -> failure card)
                      - DIGITAL:       {"qualifies": false} no-trade reply
  GET  /quotes/<sym> Yahoo-style chart endpoint (masthead tape)
                      - GC=F returns 404 (exercises graceful tape drop)

Usage:
  python3 examples/mock_api.py &
  PERPLEXITY_API_KEY=test \
  NEWS_API_BASE_URL=http://127.0.0.1:8899/chat \
  NEWS_QUOTE_BASE_URL=http://127.0.0.1:8899/quotes \
  NEWS_RETRIES=0 NEWS_OUTPUT_JSON=edition.json cargo run

All data below is synthetic. It exists to exercise code paths, not to look real.
"""
import json
import re
from http.server import BaseHTTPRequestHandler, HTTPServer
from urllib.parse import unquote, urlparse

# Per-desk variation: confidence (TECH highest -> becomes the lead),
# duplicate ticker DEMO on RATES+TECH -> correlated-risk note.
DESK_CFG = {
    "RATES & MACRO": {"conf": 62, "ticker": "DEMO"},
    "ENERGY & COMMODITIES": {"conf": 48, "ticker": "CRUD"},
    "TECHNOLOGY & SEMICONDUCTORS": {"conf": 71, "ticker": "DEMO"},
}

# symbol -> (last, prev_close); GC=F intentionally 404s to test graceful drop.
QUOTES = {
    "^GSPC": (6234.56, 6206.71),
    "^IXIC": (20512.33, 20601.20),
    "^DJI": (44828.53, 44484.42),
    "^TNX": (4.34, 4.28),
    "^VIX": (22.50, 20.10),
    "CL=F": (67.00, 65.45),
    "BTC-USD": (109250.10, 110002.55),
}


def brief_for(section):
    cfg = DESK_CFG[section]
    return {
        "qualifies": True,
        "headline": f"{section.title()} Jolt Ripples Through <Supply> Chains & Curves",
        "dateline": "NEW YORK, Jul 4 — 2:15 PM ET",
        "ticker": cfg["ticker"],
        "asset_name": f"{section.title()} Bellwether Corp",
        "intervention": "Short",
        "window": "3-5 sessions",
        "story": ("Test lede on the event. Yields jumped, Projected Change: +2.5%. "
                  "First hop: funding costs rise. Second hop (inferred): rate-sensitive "
                  "names de-rate. This is synthetic preview copy, not real market data."),
        "entry": "break below $842 (last $848, as of 2:15 PM ET)",
        "targets": "T1 $815 / T2 $790",
        "stop": "close > $860",
        "invalidation": "event postponed",
        "time_stop": "EOD Day 3 if no momentum",
        "confidence": cfg["conf"],
        "thesis_tag": "rate shock hits duration",
        "sources": [{"title": "Example Wire", "url": "https://example.com/a"}],
    }


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _send_json(self, obj, code=200):
        out = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(out)))
        self.end_headers()
        self.wfile.write(out)

    def do_GET(self):
        # Yahoo-style chart endpoint: /quotes/<symbol>?interval=1d&range=1d
        path = unquote(urlparse(self.path).path)
        sym = path.rsplit("/", 1)[-1]
        if sym not in QUOTES:
            self._send_json({"chart": {"result": None}}, code=404)
            return
        last, prev = QUOTES[sym]
        self._send_json({"chart": {"result": [{"meta": {
            "regularMarketPrice": last, "chartPreviousClose": prev}}]}})

    def do_POST(self):
        n = int(self.headers.get("Content-Length", 0))
        body = json.loads(self.rfile.read(n) or b"{}")
        user = body["messages"][-1]["content"]
        m = re.search(r"Beat: ([A-Z &]+)\.", user)
        section = (m.group(1) if m else "MARKETS").strip()

        if "GEOPOLITICS" in section:            # -> failure branch (HTTP 500, retried)
            self._send_json({"error": "simulated upstream outage"}, code=500)
            return
        if "DIGITAL" in section:                # -> no-trade branch
            content = json.dumps({"qualifies": False,
                                  "note": "Nothing on this beat cleared the 2-hop bar today.",
                                  "sources": []})
        elif "ENERGY" in section:               # -> fenced JSON, tests extractor
            content = "Here is my analysis:\n```json\n" + json.dumps(brief_for(section)) + "\n```"
        else:                                   # -> clean published brief
            content = json.dumps(brief_for(section))

        self._send_json({"choices": [{"message": {"role": "assistant", "content": content}}],
                         "citations": ["https://example.com/cite1"]})


if __name__ == "__main__":
    print("mock API listening on http://127.0.0.1:8899 (chat: POST /chat, quotes: GET /quotes/<sym>)")
    HTTPServer(("127.0.0.1", 8899), Handler).serve_forever()
