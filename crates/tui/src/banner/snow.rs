//! Port of `docker-agent/pkg/tui/banner/snow.go`:
//! seasonal braille snowfall, obstacle accumulation, drift, and parallax.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::lipgloss::{color, Color, Rect};
use crate::styles;

use super::render::dust_hash;
use super::{Canvas, Point};

const SNOW_DENSITY: i32 = 12;
const SNOW_SEED: i32 = 0x5eed;
pub(crate) const MAX_DRIFT: i32 = 8;
const MELT_INTERVAL: f64 = 0.5;
const NEAR_PARALLAX_X: f64 = 14.0;
const NEAR_PARALLAX_Y: f64 = 8.0;
const FAR_PARALLAX_X: f64 = 4.0;
const FAR_PARALLAX_Y: f64 = 2.0;
const PARALLAX_SMOOTH: f64 = 6.0;
const GRAIN_GRAVITY: f64 = 90.0;
const GRAIN_TERMINAL: f64 = 24.0;
const MAX_GRAINS: usize = 2000;
pub(crate) const MAX_CAP: usize = 4;
pub(crate) const BRIDGE_SPAN: usize = 4;
const MAX_GRAIN_STEP: f64 = 1.0 / 60.0;

pub(crate) fn near_snow() -> Color {
    color("#F4F8FF")
}

pub(crate) fn far_snow() -> Color {
    color("#9FB4D0")
}

/// Reports whether the banner snows: December through Boxing Day.
pub fn season(month: u32, day: u32) -> bool {
    month == 12 && (1..=26).contains(&day)
}

/// Reports whether `now` falls in the snow season (UTC calendar date).
pub fn season_for_system_time(now: SystemTime) -> bool {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs() as i64;
    let z = secs.div_euclid(86_400) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    season(m as u32, d as u32)
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Grain {
    pub x: i32,
    pub y: f64,
    pub vy: f64,
    pub behind: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cell {
    Empty,
    Solid,
    Snowed,
    Drift,
}

#[derive(Debug, Clone, Default)]
pub struct Snow {
    elapsed: Duration,
    size: Point,
    pub(crate) target_x: f64,
    pub(crate) target_y: f64,
    pub(crate) offset_x: f64,
    pub(crate) offset_y: f64,
    pub(crate) ground: Vec<i32>,
    thaw: f64,
    pub(crate) grains: Vec<Grain>,
    pub(crate) surface: Vec<i32>,
    tops: Vec<i32>,
    grid: Vec<Cell>,
    roof: Vec<i32>,
}

struct Flake {
    x0: f64,
    y0: f64,
    speed: f64,
    sway: f64,
    freq: f64,
    phase: f64,
    near: bool,
}

impl Flake {
    fn new(i: i32, w: i32, h: i32) -> Self {
        let hash = dust_hash(i, SNOW_SEED);
        let near = hash % 3 == 0;
        let speed = if near {
            8.0 + ((hash >> 4) % 6) as f64
        } else {
            2.5 + ((hash >> 4) % 5) as f64
        };
        Self {
            near,
            speed,
            sway: 0.6 + ((hash >> 8) % 4) as f64 * 0.4,
            freq: 0.5 + ((hash >> 12) % 8) as f64 * 0.1,
            phase: ((hash >> 16) % 628) as f64 * 0.01,
            x0: (dust_hash(i, SNOW_SEED + 1) % w as u32) as f64,
            y0: (dust_hash(i, SNOW_SEED + 2) % h as u32) as f64,
        }
    }

    fn drift_x(&self, t: f64) -> f64 {
        self.x0 + self.sway * (self.freq * t + self.phase).sin()
    }

    fn fall(&self, t: f64) -> f64 {
        self.y0 + self.speed * t
    }
}

fn flake_count(size: Point) -> i32 {
    size.x * size.y / SNOW_DENSITY
}

impl Snow {
    pub fn new() -> Self {
        Self::default()
    }

    /// Steers the parallax camera toward a pane-relative cell position.
    pub fn point(&mut self, x: i32, y: i32, size: Point) {
        if size.x <= 0 || size.y <= 0 {
            return;
        }
        let nx = (x as f64 + 0.5) / size.x as f64 * 2.0 - 1.0;
        let ny = (y as f64 + 0.5) / size.y as f64 * 2.0 - 1.0;
        self.target_x = nx.clamp(-1.0, 1.0);
        self.target_y = ny.clamp(-1.0, 1.0);
    }

    /// Relaxes the parallax camera back to center.
    pub fn leave(&mut self) {
        self.target_x = 0.0;
        self.target_y = 0.0;
    }

    /// Moves the snowfall forward over a pane of `size` cells.
    pub fn advance(&mut self, d: Duration, size: Point, obstacles: Option<&[Point]>) {
        if size != self.size {
            self.reset(size);
        }
        let dt = d.as_secs_f64();
        if dt > 0.0 {
            let alpha = 1.0 - (-PARALLAX_SMOOTH * dt).exp();
            self.offset_x += (self.target_x - self.offset_x) * alpha;
            self.offset_y += (self.target_y - self.offset_y) * alpha;
        }
        let t0 = self.elapsed.as_secs_f64();
        self.elapsed += d;
        let t1 = self.elapsed.as_secs_f64();
        let (w, h) = (size.x * 2, size.y * 4);
        if w <= 0 || h <= 0 {
            return;
        }
        self.place(obstacles);
        let mut remaining = dt.min(0.15);
        while remaining > 0.0 {
            let step = remaining.min(MAX_GRAIN_STEP);
            remaining -= step;
            self.tumble(step);
        }
        self.melt(dt);
        self.raise_roof();

        for i in 0..flake_count(size) {
            let f = Flake::new(i, w, h);
            let lap0 = (f.fall(t0) / h as f64).floor();
            let lap1 = (f.fall(t1) / h as f64).floor();
            let x = wrap(f.drift_x(t1), w);
            let y0 = wrap(f.fall(t0), h);
            let y1 = wrap(f.fall(t1), h);
            if !f.near {
                if lap1 > lap0 {
                    self.settle(x);
                }
            } else if lap1 == lap0 && y0 < self.roof[x as usize] && y1 >= self.roof[x as usize] {
                self.perch(x);
            } else if lap1 > lap0 && self.roof[x as usize] == h {
                self.settle(x);
            }
        }
    }

    fn reset(&mut self, size: Point) {
        let w = (size.x * 2).max(0) as usize;
        let h = (size.y * 4).max(0) as usize;
        let elapsed = self.elapsed;
        let (tx, ty, ox, oy) = (self.target_x, self.target_y, self.offset_x, self.offset_y);
        *self = Self {
            elapsed,
            size,
            target_x: tx,
            target_y: ty,
            offset_x: ox,
            offset_y: oy,
            ground: vec![0; w],
            thaw: 0.0,
            grains: Vec::new(),
            surface: vec![0; w],
            tops: vec![0; w],
            grid: vec![Cell::Empty; w * h],
            roof: vec![0; w],
        };
        let t = self.elapsed.as_secs_f64();
        for (x, g) in self.ground.iter_mut().enumerate() {
            *g = (drift_cap(x as i32, t) - 2).max(1);
        }
    }

    fn settle(&mut self, mut x: i32) {
        let len = self.ground.len() as i32;
        for _ in 0..4 {
            let mut next = x;
            if x > 0 && self.ground[(x - 1) as usize] < self.ground[next as usize] {
                next = x - 1;
            }
            if x + 1 < len && self.ground[(x + 1) as usize] < self.ground[next as usize] {
                next = x + 1;
            }
            if next == x {
                break;
            }
            x = next;
        }
        let cap = drift_cap(x, self.elapsed.as_secs_f64());
        if self.ground[x as usize] < cap {
            self.ground[x as usize] += 1;
        }
    }

    fn melt(&mut self, dt: f64) {
        self.thaw += dt;
        while self.thaw >= MELT_INTERVAL {
            self.thaw -= MELT_INTERVAL;
            let t = self.elapsed.as_secs_f64();
            for (x, depth) in self.ground.iter_mut().enumerate() {
                if *depth > drift_cap(x as i32, t) {
                    *depth -= 1;
                }
            }
        }
    }

    fn at(&self, x: i32, y: i32, behind: bool) -> Cell {
        let w = self.size.x * 2;
        if x < 0 || x >= w {
            return Cell::Solid;
        }
        if y >= self.size.y * 4 - self.ground[x as usize] {
            return Cell::Drift;
        }
        if behind || y < 0 {
            return Cell::Empty;
        }
        if y >= self.surface[x as usize] {
            return Cell::Solid;
        }
        self.grid[(y * w + x) as usize]
    }

    fn mark(&mut self, x: i32, y: i32, c: Cell) {
        let w = self.size.x * 2;
        if x >= 0 && x < w && y >= 0 && y < self.size.y * 4 {
            self.grid[(y * w + x) as usize] = c;
        }
    }

    fn place(&mut self, obstacles: Option<&[Point]>) {
        let w = (self.size.x * 2) as usize;
        let h = self.size.y * 4;
        self.tops.fill(h);
        if let Some(pts) = obstacles {
            for &pt in pts {
                if pt.x < 0 || pt.x >= w as i32 || pt.y < 0 || pt.y >= h {
                    continue;
                }
                let ux = pt.x as usize;
                self.tops[ux] = self.tops[ux].min(pt.y);
            }
        }
        for x in 0..w {
            let left = self.tops[x.saturating_sub(BRIDGE_SPAN)..=x]
                .iter()
                .copied()
                .min()
                .unwrap_or(h);
            let right = self.tops[x..w.min(x + BRIDGE_SPAN + 1)]
                .iter()
                .copied()
                .min()
                .unwrap_or(h);
            self.surface[x] = self.tops[x].min(left.max(right));
        }
        self.grid.fill(Cell::Empty);

        let grains = std::mem::take(&mut self.grains);
        for mut g in grains {
            let mut y = g.y as i32;
            let surf = self.surface[g.x as usize];
            if !g.behind && y >= surf {
                if y - surf < 4 {
                    y = surf - 1;
                    g.vy = 0.0;
                } else {
                    g.behind = true;
                }
            }
            if !g.behind {
                while y >= 0 && self.at(g.x, y, false) == Cell::Snowed {
                    y -= 1;
                }
                if y < 0 {
                    continue;
                }
                self.mark(g.x, y, Cell::Snowed);
                if y != g.y as i32 {
                    g.y = y as f64;
                }
            }
            self.grains.push(g);
        }
    }

    fn tumble(&mut self, dt: f64) {
        self.grains.sort_by_key(|b| std::cmp::Reverse(b.y as i32));
        let grains = std::mem::take(&mut self.grains);
        for mut g in grains {
            let x = g.x;
            let y = g.y as i32;
            if !g.behind {
                self.mark(x, y, Cell::Empty);
            }
            match self.at(x, y + 1, g.behind) {
                Cell::Drift => {
                    self.settle(x);
                    continue;
                }
                Cell::Empty => {
                    g.vy = (g.vy + GRAIN_GRAVITY * dt).min(GRAIN_TERMINAL);
                    let mut to = g.y + g.vy * dt;
                    for cy in (y + 1)..=(to as i32) {
                        if self.at(x, cy, g.behind) != Cell::Empty {
                            to = (cy - 1) as f64;
                            g.vy = 0.0;
                            break;
                        }
                    }
                    if self.at(x, to as i32 + 1, g.behind) == Cell::Drift {
                        self.settle(x);
                        continue;
                    }
                    g.y = to;
                }
                Cell::Snowed => {
                    g.vy = 0.0;
                    g.y = y as f64;
                    let dir = 1 - 2 * (dust_hash(x, y + self.elapsed.as_millis() as i32) & 1) as i32;
                    for dx in [dir, -dir] {
                        if self.at(x + dx, y, false) == Cell::Empty
                            && self.at(x + dx, y + 1, false) == Cell::Empty
                        {
                            g.x = x + dx;
                            g.y = (y + 1) as f64;
                            break;
                        }
                    }
                    if g.x == x && self.at(x, y + MAX_CAP as i32, false) == Cell::Snowed {
                        continue;
                    }
                }
                Cell::Solid => {
                    g.vy = 0.0;
                    g.y = y as f64;
                }
            }
            if !g.behind {
                self.mark(g.x, g.y as i32, Cell::Snowed);
            }
            self.grains.push(g);
        }
    }

    fn raise_roof(&mut self) {
        let w = (self.size.x * 2) as usize;
        for x in 0..w {
            self.roof[x] = self.surface[x];
            for y in 0..self.surface[x] {
                if self.grid[y as usize * w + x] != Cell::Empty {
                    self.roof[x] = y;
                    break;
                }
            }
        }
    }

    fn perch(&mut self, x: i32) {
        let y = self.roof[x as usize] - 1;
        if y < 0
            || self.grains.len() >= MAX_GRAINS
            || self.at(x, y + MAX_CAP as i32, false) == Cell::Snowed
        {
            return;
        }
        self.grains.push(Grain {
            x,
            y: y as f64,
            vy: 0.0,
            behind: false,
        });
        self.mark(x, y, Cell::Snowed);
        self.roof[x as usize] = y;
    }

    /// Draws flakes, snow on obstacles, and the drift over `area` (terminal cells).
    pub fn paint(&self, c: &mut Canvas, area: Rect, behind: Rect) {
        let w = area.dx() * 2;
        let h = area.dy() * 4;
        if w <= 0 || h <= 0 {
            return;
        }
        let bg = styles::current().background;
        let near = styles::ensure_contrast(near_snow(), bg);
        let far = styles::ensure_contrast(far_snow(), bg);
        let origin = Point::new(area.min_x * 2, area.min_y * 4);
        let paint_dot = |c: &mut Canvas, x: i32, y: i32, fg: Color| {
            let px = origin.x + x;
            let py = origin.y + y;
            if !behind.contains(px / 2, py / 4) {
                c.dot(px, py, fg);
            }
        };

        let size_matches = Point::new(area.dx(), area.dy()) == self.size;
        if size_matches {
            for g in &self.grains {
                if g.behind {
                    paint_dot(c, g.x, g.y as i32, near);
                } else {
                    c.cover(origin.x + g.x, origin.y + g.y as i32, near);
                }
            }
            for (x, &depth) in self.ground.iter().enumerate() {
                for k in 0..depth {
                    paint_dot(c, x as i32, h - 1 - k, near);
                }
            }
        }

        let t = self.elapsed.as_secs_f64();
        let area_size = Point::new(area.dx(), area.dy());
        for layer_near in [true, false] {
            let (fg, dx, dy) = if layer_near {
                (near, -self.offset_x * NEAR_PARALLAX_X, -self.offset_y * NEAR_PARALLAX_Y)
            } else {
                (far, -self.offset_x * FAR_PARALLAX_X, -self.offset_y * FAR_PARALLAX_Y)
            };
            for i in 0..flake_count(area_size) {
                let f = Flake::new(i, w, h);
                if f.near != layer_near {
                    continue;
                }
                if size_matches
                    && f.near
                    && wrap(f.fall(t), h) >= self.roof[wrap(f.drift_x(t), w) as usize]
                {
                    continue;
                }
                let x = wrap(f.drift_x(t) + dx, w);
                let y = wrap(f.fall(t) + dy, h);
                if size_matches && y >= h - self.ground[x as usize] {
                    continue;
                }
                if f.near {
                    c.dot(origin.x + x, origin.y + y, fg);
                } else {
                    paint_dot(c, x, y, fg);
                }
            }
        }
    }
}

fn drift_cap(x: i32, t: f64) -> i32 {
    let v = 4.5 + 2.2 * (x as f64 / 13.0 + t * 0.035).sin() + 1.3 * (x as f64 / 5.3 - t * 0.08).sin();
    (v.round() as i32).clamp(1, MAX_DRIFT)
}

fn wrap(v: f64, n: i32) -> i32 {
    (v.floor() as i32).rem_euclid(n)
}
