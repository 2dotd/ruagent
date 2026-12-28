//! Port of `docker-agent/pkg/tui/banner/flock.go`:
//! spring-bound local motion around the pointer over the dust wordmark.

use std::time::Duration;

use crate::styles;

use super::render::{dust_hash, dust_position, row_colors};
use super::{wordmark_dots, Canvas, Point, HEIGHT, WIDTH};

const INFLUENCE_RADIUS: f64 = 24.0;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Particle {
    pub home_x: i32,
    pub home_y: i32,
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub vy: f64,
}

/// Adds spring-bound local motion to the existing dust trajectory.
/// Positions and forces use braille dots rather than terminal cells.
#[derive(Debug, Clone, Default)]
pub struct Flock {
    pub(crate) dots: Vec<Particle>,
    pub(crate) pointer_x: f64,
    pub(crate) pointer_y: f64,
    pub(crate) hovering: bool,
}

impl Flock {
    pub fn new() -> Self {
        Self::default()
    }

    fn init(&mut self) {
        if !self.dots.is_empty() {
            return;
        }
        self.dots = wordmark_dots()
            .iter()
            .map(|home| Particle {
                home_x: home.x,
                home_y: home.y,
                x: 0.0,
                y: 0.0,
                vx: 0.0,
                vy: 0.0,
            })
            .collect();
    }

    /// Sets a pane-relative pointer; clicking gives nearby particles a kick.
    pub fn point(&mut self, x: f64, y: f64, click: bool, progress: f64, width: usize) {
        self.init();
        self.pointer_x = x * 2.0 + 0.5;
        self.pointer_y = y * 4.0 + 1.5;
        self.hovering = true;
        if click {
            for i in 0..self.dots.len() {
                let p = self.dots[i];
                let (fx, fy) = self.force(p, progress, width as i32);
                self.dots[i].vx += fx * 0.42;
                self.dots[i].vy += fy * 0.42;
            }
        }
    }

    /// Reports whether displaced particles need to return home.
    pub fn leave(&mut self) -> bool {
        self.hovering = false;
        !self.dots.is_empty()
    }

    fn force(&self, p: Particle, progress: f64, width: i32) -> (f64, f64) {
        if !self.hovering {
            return (0.0, 0.0);
        }
        let (x, y, _) = dust_position(p.home_x, p.home_y, width, progress);
        if x < 0 {
            return (0.0, 0.0);
        }
        let mut dx = x as f64 + p.x - self.pointer_x;
        let mut dy = y as f64 + p.y - self.pointer_y;
        let mut distance = dx.hypot(dy);
        if distance >= INFLUENCE_RADIUS {
            return (0.0, 0.0);
        }
        if distance < 0.1 {
            let angle = (dust_hash(p.home_x, p.home_y) % 628) as f64 * 0.01;
            dx = angle.cos();
            dy = angle.sin();
            distance = 1.0;
        }
        let falloff = 1.0 - distance / INFLUENCE_RADIUS;
        let strength = 900.0 * falloff * falloff / distance;
        (dx * strength, dy * strength)
    }

    /// Reports `(active, changed)`. Small substeps keep the spring stable when
    /// terminal rendering delays ticks.
    pub fn step(&mut self, elapsed: Duration, progress: f64, width: usize) -> (bool, bool) {
        let mut remaining = elapsed.as_secs_f64().min(0.15);
        let mut active = false;
        let mut changed = false;

        while remaining > 0.0 {
            let dt = remaining.min(1.0 / 60.0);
            remaining -= dt;

            #[derive(Clone, Copy, Default)]
            struct Velocity {
                x: f64,
                y: f64,
                count: usize,
            }
            let mut groups = [[Velocity::default(); WIDTH]; HEIGHT];
            for p in &self.dots {
                let g = &mut groups[(p.home_y / 4) as usize][(p.home_x / 2) as usize];
                g.x += p.vx;
                g.y += p.vy;
                g.count += 1;
            }

            for i in 0..self.dots.len() {
                let p = self.dots[i];
                let g = groups[(p.home_y / 4) as usize][(p.home_x / 2) as usize];
                let (fx, fy) = self.force(p, progress, width as i32);
                let ax = fx - 9.0 * p.x - 3.8 * p.vx + 3.0 * (g.x / g.count as f64 - p.vx);
                let ay = fy - 9.0 * p.y - 3.8 * p.vy + 3.0 * (g.y / g.count as f64 - p.vy);

                let p_mut = &mut self.dots[i];
                p_mut.vx += ax * dt;
                p_mut.vy += ay * dt;
                if remaining == 0.0 && (p_mut.vx.hypot(p_mut.vy) > 0.1 || ax.hypot(ay) > 0.3) {
                    active = true;
                }
                let old_x = p_mut.x.round();
                let old_y = p_mut.y.round();
                p_mut.x += p_mut.vx * dt;
                p_mut.y += p_mut.vy * dt;
                if p_mut.x.round() != old_x || p_mut.y.round() != old_y {
                    changed = true;
                }
            }
        }

        if self.hovering {
            return (active, changed);
        }
        for p in &self.dots {
            if p.x.hypot(p.y) > 0.03 || p.vx.hypot(p.vy) > 0.1 {
                return (true, changed);
            }
        }
        *self = Self::default();
        (false, true)
    }

    /// Reports whether the flock owns a frame, including a resting hover.
    pub fn displaced(&self) -> bool {
        !self.dots.is_empty()
    }

    /// Reports whether the pointer is within the influence radius of a dot.
    pub fn near(&self, x: f64, y: f64, progress: f64, width: usize) -> bool {
        for p in &self.dots {
            let (px, py, _) = dust_position(p.home_x, p.home_y, width as i32, progress);
            if px >= 0 && ((px as f64 + p.x - x * 2.0).hypot(py as f64 + p.y - y * 4.0) < INFLUENCE_RADIUS) {
                return true;
            }
        }
        false
    }

    /// Returns settled wordmark dots, displacement included, in dot coordinates
    /// with the wordmark frame's top-left cell at `origin`.
    pub fn dots(&self, progress: f64, pane_width: usize, origin: Point) -> Vec<Point> {
        let base = Point::new(origin.x * 2, origin.y * 4);
        let mut out = Vec::new();
        if self.dots.is_empty() {
            for home in wordmark_dots() {
                let (x, y, settled) =
                    dust_position(home.x, home.y, pane_width as i32, progress);
                if settled {
                    out.push(base.add(Point::new(x, y)));
                }
            }
            return out;
        }
        for p in &self.dots {
            let (x, y, settled) = self.position(*p, progress, pane_width as i32);
            if settled {
                out.push(base.add(Point::new(x, y)));
            }
        }
        out
    }

    fn position(&self, p: Particle, progress: f64, pane_width: i32) -> (i32, i32, bool) {
        let (x, y, settled) = dust_position(p.home_x, p.home_y, pane_width, progress);
        (x + p.x.round() as i32, y + p.y.round() as i32, settled)
    }

    /// Draws the displaced wordmark with its top-left cell at `origin`.
    pub fn paint(&self, c: &mut Canvas, progress: f64, pane_width: usize, origin: Point) {
        let st = styles::current();
        let colors = row_colors(st.background);
        for p in &self.dots {
            let (x, _, _) = dust_position(p.home_x, p.home_y, pane_width as i32, progress);
            if x < 0 {
                continue;
            }
            let (px, py, _) = self.position(*p, progress, pane_width as i32);
            c.dot(
                px + origin.x * 2,
                py + origin.y * 4,
                colors[(p.home_y / 4) as usize],
            );
        }
    }
}
