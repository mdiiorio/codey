//! Fixture for the walkthrough test: long enough to need scrolling.

use std::collections::HashMap;

/// A shape with an area.
pub trait Shape {
    fn area(&self) -> f64;
    fn name(&self) -> &'static str;
}

pub struct Shape1 {
    pub side: f64,
}

impl Shape for Shape1 {
    fn area(&self) -> f64 {
        self.side * 1.0
    }

    fn name(&self) -> &'static str {
        "shape1"
    }
}

pub struct Shape2 {
    pub side: f64,
}

impl Shape for Shape2 {
    fn area(&self) -> f64 {
        self.side * 2.0
    }

    fn name(&self) -> &'static str {
        "shape2"
    }
}

pub struct Shape3 {
    pub side: f64,
}

impl Shape for Shape3 {
    fn area(&self) -> f64 {
        self.side * 3.0
    }

    fn name(&self) -> &'static str {
        "shape3"
    }
}

pub struct Shape4 {
    pub side: f64,
}

impl Shape for Shape4 {
    fn area(&self) -> f64 {
        self.side * 4.0
    }

    fn name(&self) -> &'static str {
        "shape4"
    }
}

pub struct Shape5 {
    pub side: f64,
}

impl Shape for Shape5 {
    fn area(&self) -> f64 {
        self.side * 5.0
    }

    fn name(&self) -> &'static str {
        "shape5"
    }
}

pub struct Shape6 {
    pub side: f64,
}

impl Shape for Shape6 {
    fn area(&self) -> f64 {
        self.side * 6.0
    }

    fn name(&self) -> &'static str {
        "shape6"
    }
}

pub struct Shape7 {
    pub side: f64,
}

impl Shape for Shape7 {
    fn area(&self) -> f64 {
        self.side * 7.0
    }

    fn name(&self) -> &'static str {
        "shape7"
    }
}

pub struct Shape8 {
    pub side: f64,
}

impl Shape for Shape8 {
    fn area(&self) -> f64 {
        self.side * 8.0
    }

    fn name(&self) -> &'static str {
        "shape8"
    }
}

pub struct Shape9 {
    pub side: f64,
}

impl Shape for Shape9 {
    fn area(&self) -> f64 {
        self.side * 9.0
    }

    fn name(&self) -> &'static str {
        "shape9"
    }
}

pub struct Shape10 {
    pub side: f64,
}

impl Shape for Shape10 {
    fn area(&self) -> f64 {
        self.side * 10.0
    }

    fn name(&self) -> &'static str {
        "shape10"
    }
}

pub struct Shape11 {
    pub side: f64,
}

impl Shape for Shape11 {
    fn area(&self) -> f64 {
        self.side * 11.0
    }

    fn name(&self) -> &'static str {
        "shape11"
    }
}

pub struct Shape12 {
    pub side: f64,
}

impl Shape for Shape12 {
    fn area(&self) -> f64 {
        self.side * 12.0
    }

    fn name(&self) -> &'static str {
        "shape12"
    }
}

pub fn total(shapes: &[Box<dyn Shape>]) -> HashMap<&'static str, f64> {
    shapes.iter().map(|s| (s.name(), s.area())).collect()
}
