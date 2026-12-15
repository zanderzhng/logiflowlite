pub mod archive;
pub mod autostart;
pub mod bridge;
pub mod clipboard;
pub mod cluster;
pub mod config;
pub mod cursor;
pub mod hid;
pub mod logging;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CursorSample {
    pub x: f64,
    pub y: f64,
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
    pub control_down: bool,
}

pub fn at_edge(edge: Edge, sample: CursorSample) -> bool {
    match edge {
        Edge::Left => sample.x <= sample.left + 1.0,
        Edge::Right => sample.x >= sample.right - 2.0,
        Edge::Top => sample.y <= sample.top + 1.0,
        Edge::Bottom => sample.y >= sample.bottom - 2.0,
    }
}

pub fn relative_along(edge: Edge, sample: CursorSample) -> f64 {
    let value = match edge {
        Edge::Left | Edge::Right => (sample.y - sample.top) / (sample.bottom - sample.top),
        Edge::Top | Edge::Bottom => (sample.x - sample.left) / (sample.right - sample.left),
    };
    value.clamp(0.0, 1.0)
}

pub fn opposite(edge: Edge) -> Edge {
    match edge {
        Edge::Left => Edge::Right,
        Edge::Right => Edge::Left,
        Edge::Top => Edge::Bottom,
        Edge::Bottom => Edge::Top,
    }
}

pub fn map_range(value: f64, from: [f64; 2], to: [f64; 2], reverse: bool) -> f64 {
    let normalized = ((value - from[0]) / (from[1] - from[0])).clamp(0.0, 1.0);
    let normalized = if reverse {
        1.0 - normalized
    } else {
        normalized
    };
    to[0] + normalized * (to[1] - to[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_thresholds_match_original_flow_loop() {
        let base = CursorSample {
            x: 1.0,
            y: 50.0,
            left: 0.0,
            right: 100.0,
            top: 0.0,
            bottom: 100.0,
            control_down: false,
        };
        assert!(at_edge(Edge::Left, base));
        assert!(!at_edge(Edge::Right, base));
        assert!(at_edge(Edge::Right, CursorSample { x: 98.0, ..base }));
        assert!(at_edge(Edge::Top, CursorSample { y: 1.0, ..base }));
        assert!(at_edge(Edge::Bottom, CursorSample { y: 98.0, ..base }));
    }

    #[test]
    fn route_ranges_map_and_reverse() {
        assert_eq!(map_range(0.5, [0.25, 0.75], [0.0, 1.0], false), 0.5);
        assert_eq!(map_range(0.25, [0.25, 0.75], [0.2, 0.8], true), 0.8);
    }
}
