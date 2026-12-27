//! Supports joined by hand: bridges between two parts of the model, braces between two supports
//! and kickstands that prop one, and the rods of the built supports, to snap to and to click on.

use glam::Vec3;
use serde::{Deserialize, Serialize};

/// How far from a support a spot may be, beyond the support's own thickness, and still belong to
/// it. The pillars are built anew after every change, so a spot seldom lies exactly on one.
pub const SNAP: f32 = 3.0;

/// Something between supports, or between two parts of the model, placed by hand. Stored in the
/// object's own coordinates, like the touch points, so it moves with the object.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SupportLink {
    /// From one spot on the model to another, with a tip at both ends.
    Bridge { from: [f32; 3], from_normal: [f32; 3], to: [f32; 3], to_normal: [f32; 3] },
    /// A rod from one support to another.
    Brace { from: [f32; 3], to: [f32; 3] },
    /// A strut from a support down to the plate, on the side of the support the spot is on.
    Kickstand { at: [f32; 3] },
}

impl SupportLink {
    /// The same link elsewhere: `spot` moves its places, `facing` turns its directions.
    pub fn moved(&self, spot: impl Fn(Vec3) -> Vec3, facing: impl Fn(Vec3) -> Vec3) -> Self {
        let at = |p: [f32; 3]| spot(Vec3::from(p)).to_array();
        let turn = |n: [f32; 3]| facing(Vec3::from(n)).normalize_or_zero().to_array();
        match *self {
            SupportLink::Bridge { from, from_normal, to, to_normal } => SupportLink::Bridge { from: at(from), from_normal: turn(from_normal), to: at(to), to_normal: turn(to_normal) },
            SupportLink::Brace { from, to } => SupportLink::Brace { from: at(from), to: at(to) },
            SupportLink::Kickstand { at: p } => SupportLink::Kickstand { at: at(p) },
        }
    }

    /// Where the view marks it: both ends, or the one spot.
    pub fn marks(&self) -> Vec<Vec3> {
        match *self {
            SupportLink::Bridge { from, to, .. } | SupportLink::Brace { from, to } => vec![from.into(), to.into()],
            SupportLink::Kickstand { at } => vec![at.into()],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RodKind {
    Pillar,
    Branch,
    Brace,
    Kickstand,
    Bridge,
}

/// One straight piece of the built supports, in printing position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rod {
    pub a: Vec3,
    pub b: Vec3,
    pub r: f32,
    pub kind: RodKind,
    /// Which of the object's links it was built for, if it was placed by hand.
    pub link: Option<usize>,
}

impl Rod {
    /// The place on its middle line closest to `p`.
    pub fn nearest(&self, p: Vec3) -> Vec3 {
        let d = self.b - self.a;
        self.a + d * ((p - self.a).dot(d) / d.length_squared().max(1e-9)).clamp(0.0, 1.0)
    }

    /// Where the line from `eye` along `dir` (of length 1) passes the rod, no further than
    /// `slack` from its surface: how far along the line, and the spot on the rod's surface there.
    pub fn hit(&self, eye: Vec3, dir: Vec3, slack: f32) -> Option<(f32, Vec3)> {
        let d = self.b - self.a;
        let w = self.a - eye;
        let (dd, along) = (d.length_squared(), d.dot(dir));
        // The closest spot on the endless line through the rod, kept between its ends.
        let k = dd - along * along;
        let s = if k > 1e-6 { ((along * w.dot(dir) - d.dot(w)) / k).clamp(0.0, 1.0) } else { 0.0 };
        let on = self.a + d * s;
        let t = (on - eye).dot(dir);
        let by = eye + dir * t - on;
        if t <= 0.0 || by.length() > self.r + slack {
            return None;
        }
        // On the side towards the eye.
        let t = t - (self.r * self.r - by.length_squared()).max(0.0).sqrt();
        Some((t, on + (eye + dir * t - on).clamp_length_max(self.r)))
    }

    /// Whether a branch may join it.
    pub fn takes_branches(&self) -> bool {
        matches!(self.kind, RodKind::Pillar | RodKind::Branch)
    }

    /// Whether a brace or a kickstand may hold on to it.
    pub fn takes_braces(&self) -> bool {
        self.takes_branches() || self.kind == RodKind::Kickstand
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_past_a_rod_finds_the_side_it_looks_at() {
        let rod = Rod { a: Vec3::ZERO, b: Vec3::Z * 10.0, r: 0.5, kind: RodKind::Pillar, link: None };
        let (t, spot) = rod.hit(Vec3::new(20.0, 0.0, 4.0), Vec3::NEG_X, 0.0).unwrap();
        assert!((t - 19.5).abs() < 1e-3, "{t}");
        assert!(spot.distance(Vec3::new(0.5, 0.0, 4.0)) < 1e-3, "{spot:?}");
        assert!(rod.hit(Vec3::new(20.0, 0.8, 4.0), Vec3::NEG_X, 0.2).is_none(), "0.8 mm beside it");
        assert!(rod.hit(Vec3::new(20.0, 0.8, 4.0), Vec3::NEG_X, 0.4).is_some());
        assert!(rod.hit(Vec3::new(20.0, 0.0, 4.0), Vec3::X, 0.0).is_none(), "behind the eye");
        assert!(rod.hit(Vec3::new(20.0, 0.0, 12.0), Vec3::NEG_X, 0.4).is_none(), "above its end");
    }

    #[test]
    fn links_are_saved_and_read_back() {
        let links = vec![SupportLink::Kickstand { at: [1.0, 2.0, 3.0] }, SupportLink::Brace { from: [0.0; 3], to: [1.0; 3] }];
        let text = serde_json::to_string(&links).unwrap();
        assert_eq!(serde_json::from_str::<Vec<SupportLink>>(&text).unwrap(), links);
    }
}
