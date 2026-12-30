//! Port of `docker-agent/pkg/tui/sidebar_resize.go`: the overlay layers
//! painted above the base view and their screen bounds.

use crate::dialog::ATTACHMENT_PREVIEW_LAYER_ID;
use crate::image::ForegroundLayer;
use crate::lipgloss::{self, Layer, Rect};

/// Go `viewForeground`.
#[derive(Debug, Clone, Default)]
pub(crate) struct ViewForeground {
    pub(crate) layers: Vec<Layer>,
    pub(crate) help_bounds: Rect,
}

impl ViewForeground {
    pub(crate) fn compose(&self, base: &str) -> String {
        let mut layers = Vec::with_capacity(1 + self.layers.len());
        layers.push(lipgloss::new_layer(base));
        layers.extend(self.layers.iter().cloned());
        lipgloss::new_compositor(&layers).render()
    }
}

/// Go `foregroundBounds`.
pub(crate) fn foreground_bounds(layers: &[Layer]) -> Vec<Rect> {
    layers.iter().map(foreground_layer_bounds).collect()
}

/// Go `imageLayers`: only the attachment preview carries image markers.
pub(crate) fn image_layers(layers: &[Layer]) -> Vec<ForegroundLayer> {
    layers
        .iter()
        .map(|layer| ForegroundLayer {
            bounds: foreground_layer_bounds(layer),
            image_content: if layer.id == ATTACHMENT_PREVIEW_LAYER_ID {
                layer.content.clone()
            } else {
                String::new()
            },
        })
        .collect()
}

/// Go `foregroundLayerBounds`.
pub(crate) fn foreground_layer_bounds(layer: &Layer) -> Rect {
    let (w, h) = lipgloss::size(&layer.content);
    Rect::new(layer.x, layer.y, layer.x + w as i32, layer.y + h as i32)
}
