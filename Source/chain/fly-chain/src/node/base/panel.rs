//! What the GSZKR tab shows of the point in force.
use crate::node::Node;
use fly_chain_headers::{hash_bytes, Net};
use grin_util::ToHex;
use serde_json::json;

impl Node {
    pub(in crate::node) fn point_panel(&self) -> String {
        let point = self.active_boundary();
        json!({
            "mode": "local",
            "main": self.chain.net() == Net::Main,
            "tor": self.route.is_tor(),
            "height": point.map(|point| point.header().height),
            "hash": point.map(|point| hash_bytes(point.header()).to_hex()),
            "source": if point.is_some() { "local" } else { "none" },
            "serving": false,
            "received": 0,
            "sent": 0,
            "phase": "idle",
            "point": self.gpu_point.report(&self.chain, crate::node::clock_ms() / 1000),
            "archive": self.kernel_status().archive_height,
            "tip": self.chain.tip().height,
        }).to_string()
    }
}
