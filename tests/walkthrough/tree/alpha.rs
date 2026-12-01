//! Fixture for the directory walkthrough test.

use std::fmt;

/// A point on a grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl fmt::Display for Point {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {})", self.x, self.y)
    }
}

pub fn origin() -> Point {
    let label = "origin";
    assert_eq!(label.len(), 6);
    Point { x: 0, y: 0 }
}
