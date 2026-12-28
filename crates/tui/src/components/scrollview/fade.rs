//! Port of `docker-agent/pkg/tui/components/scrollview/fade.go`.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::styles::{self, FadePalette};

use super::Model;

const FADE_HEIGHT_PERCENT: f64 = 0.15;
const FADE_MIN_OPACITY: f64 = 0.50;
const MAX_FADE_LINES: usize = 20;

pub(crate) static EDGE_FADE_DISABLED: AtomicBool = AtomicBool::new(false);

/// Controls edge fades for existing and future scrollviews.
pub fn set_edge_fade_enabled(enabled: bool) {
    EDGE_FADE_DISABLED.store(!enabled, Ordering::Relaxed);
}

#[derive(Debug, Clone, Default)]
struct FadedLine {
    input: String,
    output: String,
    opacity: f64,
}

#[derive(Debug, Clone)]
pub(crate) struct EdgeFade {
    pub(crate) palette: FadePalette,
    top: [FadedLine; MAX_FADE_LINES],
    bottom: [FadedLine; MAX_FADE_LINES],
}

impl EdgeFade {
    fn new(palette: FadePalette) -> Self {
        Self {
            palette,
            top: std::array::from_fn(|_| FadedLine::default()),
            bottom: std::array::from_fn(|_| FadedLine::default()),
        }
    }

    pub(crate) fn line(
        &mut self,
        line: &str,
        count: usize,
        row: usize,
        top: usize,
        bottom: usize,
    ) -> String {
        if row < top {
            Self::cached_line(&self.palette, line, &mut self.top[row], row, top)
        } else if count.saturating_sub(1).saturating_sub(row) < bottom {
            let i = count - 1 - row;
            Self::cached_line(&self.palette, line, &mut self.bottom[i], i, bottom)
        } else {
            line.to_string()
        }
    }

    fn cached_line(
        palette: &FadePalette,
        line: &str,
        entry: &mut FadedLine,
        i: usize,
        n: usize,
    ) -> String {
        let opacity = FADE_MIN_OPACITY + (1.0 - FADE_MIN_OPACITY) * (i + 1) as f64 / (n + 1) as f64;
        if entry.input != line || entry.opacity != opacity {
            *entry = FadedLine {
                input: line.to_string(),
                opacity,
                output: palette.fade_line(line, opacity),
            };
        }
        entry.output.clone()
    }
}

impl Model {
    pub(crate) fn fade_edges(&mut self, line_count: usize) -> (usize, usize) {
        if self.content_height == 0 {
            return (0, 0);
        }
        let n = ((self.height as f64 * FADE_HEIGHT_PERCENT) as usize)
            .clamp(1, MAX_FADE_LINES)
            .min(line_count / 2);
        if n == 0 {
            return (0, 0);
        }
        let top = if self.scroll_offset > 0 { n } else { 0 };
        let bottom = if self.scroll_offset + self.height < self.content_height {
            n
        } else {
            0
        };
        if top != 0 || bottom != 0 {
            let palette = styles::current_fade_palette();
            let needs_init = match &self.fade {
                None => true,
                Some(f) => f.palette != palette,
            };
            if needs_init {
                self.fade = Some(EdgeFade::new(palette));
            }
        }
        (top, bottom)
    }
}
