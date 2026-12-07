//! Painting the treemap.
//!
//! A character cell is about twice as tall as it is wide. Drawing `▀` with one
//! colour in front and another behind splits it into two nearly square pixels,
//! which is enough resolution to see individual files.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect as Area;
use ratatui::style::{Color, Style};
use sizehound_core::treemap::{Rect, squarify};
use sizehound_core::{Kind, NodeId, Tree, format};

/// The colour of each kind of file. The set was checked for separation under
/// the common forms of colour blindness and for contrast on a dark background;
/// re-check it if you change a value.
pub(super) fn kind_color(kind: Kind) -> Rgb {
    match kind {
        Kind::Video => Rgb(0x33, 0x8C, 0xED),
        Kind::Image => Rgb(0xE7, 0x66, 0x24),
        Kind::Audio => Rgb(0x00, 0xA8, 0x88),
        Kind::Document => Rgb(0xD2, 0x8E, 0x05),
        Kind::Archive => Rgb(0xE2, 0x4D, 0x8B),
        Kind::Code => Rgb(0x0A, 0xAC, 0x23),
        Kind::Program => Rgb(0x98, 0x87, 0xEF),
        Kind::Data => Rgb(0xEB, 0x62, 0x63),
        Kind::Other => Rgb(0x6E, 0x6E, 0x6E),
    }
}

/// Space between tiles, and behind everything.
const GAP: Rgb = Rgb(0x19, 0x19, 0x19);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Rgb(u8, u8, u8);

impl Rgb {
    fn scale(self, factor: f64) -> Rgb {
        let f = |c: u8| (f64::from(c) * factor).clamp(0.0, 255.0) as u8;
        Rgb(f(self.0), f(self.1), f(self.2))
    }
}

impl From<Rgb> for Color {
    fn from(c: Rgb) -> Color {
        Color::Rgb(c.0, c.1, c.2)
    }
}

#[derive(Debug, Clone, Copy)]
struct Pixel {
    color: Rgb,
    /// Which child of the directory on screen this belongs to.
    tile: Option<NodeId>,
}

/// A treemap of one directory, kept between frames because painting it walks a
/// good part of the tree.
#[derive(Debug, Default)]
pub(super) struct Map {
    key: Option<(NodeId, u16, u16)>,
    width: usize,
    pixels: Vec<Pixel>,
    tiles: Vec<(NodeId, Rect)>,
}

impl Map {
    /// Draws the contents of `dir`, with the `selected` child highlighted.
    pub(super) fn draw(
        &mut self,
        tree: &Tree,
        dir: NodeId,
        selected: Option<NodeId>,
        area: Area,
        buf: &mut Buffer,
    ) {
        let key = Some((dir, area.width, area.height));
        if self.key != key {
            self.paint(tree, dir, area);
            self.key = key;
        }

        let shade = |p: Pixel| match (selected, p.tile) {
            (Some(s), Some(t)) if s != t => p.color.scale(0.72),
            _ => p.color,
        };
        for row in 0..usize::from(area.height) {
            for column in 0..self.width {
                let upper = self.pixels[2 * row * self.width + column];
                let lower = self.pixels[(2 * row + 1) * self.width + column];
                buf[(area.x + column as u16, area.y + row as u16)]
                    .set_char('▀')
                    .set_fg(shade(upper).into())
                    .set_bg(shade(lower).into());
            }
        }
        for &(id, rect) in &self.tiles {
            self.label(tree, id, rect, selected == Some(id), area, buf);
        }
    }

    fn paint(&mut self, tree: &Tree, dir: NodeId, area: Area) {
        self.width = usize::from(area.width);
        let height = usize::from(area.height) * 2;
        self.pixels.clear();
        self.pixels.resize(self.width * height, Pixel { color: GAP, tile: None });
        self.tiles.clear();

        let whole = Rect { x: 0.0, y: 0.0, w: self.width as f64, h: height as f64 };
        for (id, rect) in layout(tree, dir, whole) {
            // Leave a one-pixel gap to the right of and below each tile.
            let inner = Rect { w: rect.w - 1.0, h: rect.h - 1.0, ..rect };
            self.fill(tree, id, id, inner, 0);
            self.tiles.push((id, inner));
        }
    }

    fn fill(&mut self, tree: &Tree, tile: NodeId, id: NodeId, rect: Rect, depth: u8) {
        const MAX_DEPTH: u8 = 12;
        // Below a few pixels there is nothing left to tell apart.
        let splits = tree.is_dir(id) && depth < MAX_DEPTH && rect.w * rect.h >= 6.0;
        if splits && !tree.children(id).is_empty() {
            for (child, rect) in layout(tree, id, rect) {
                self.fill(tree, tile, child, rect, depth + 1);
            }
            return;
        }

        let color = kind_color(if tree.is_dir(id) { Kind::Other } else { Kind::of(tree.name(id)) });
        let (x0, x1) = (rect.x.round() as usize, (rect.x + rect.w).round() as usize);
        let (y0, y1) = (rect.y.round() as usize, (rect.y + rect.h).round() as usize);
        let height = self.pixels.len() / self.width.max(1);
        for y in y0..y1.min(height) {
            for x in x0..x1.min(self.width) {
                // A darker edge separates neighbours of the same kind.
                let edge = (x + 1 == x1 && x1 - x0 > 2) || (y + 1 == y1 && y1 - y0 > 2);
                let color = if edge { color.scale(0.78) } else { color };
                self.pixels[y * self.width + x] = Pixel { color, tile: Some(tile) };
            }
        }
    }

    /// Writes the name on a tile, if it fits on one line.
    fn label(
        &self,
        tree: &Tree,
        id: NodeId,
        rect: Rect,
        selected: bool,
        area: Area,
        buf: &mut Buffer,
    ) {
        // The first row of cells that lies entirely inside the tile.
        let row = (rect.y / 2.0).ceil() as u16;
        let column = rect.x.round() as u16 + 1;
        let room = rect.w - 2.0;
        if room < 4.0 || rect.y + rect.h < f64::from(row + 1) * 2.0 || row >= area.height {
            return;
        }
        let name = format::printable(tree.name(id));
        let style = if selected {
            Style::new().fg(Color::Black).bg(Color::White)
        } else {
            Style::new().fg(Color::White).bg(GAP.into())
        };
        let text = super::view::fit(&name, room as usize);
        buf.set_string(area.x + column, area.y + row, text, style);
    }
}

/// Children of a directory with their rectangles, largest first.
fn layout(tree: &Tree, dir: NodeId, area: Rect) -> impl Iterator<Item = (NodeId, Rect)> + use<> {
    let mut children = tree.children_by_alloc(dir);
    // Anything smaller than half a pixel is invisible, and a directory with
    // fifty thousand files has a long tail of those.
    let total: f64 = children.iter().map(|&c| tree.alloc(c) as f64).sum();
    let smallest = total / (area.w * area.h).max(1.0) * 0.5;
    let visible = children.partition_point(|&c| tree.alloc(c) as f64 > smallest);
    children.truncate(visible);
    let weights: Vec<f64> = children.iter().map(|&c| tree.alloc(c) as f64).collect();
    let rects = squarify(&weights, area);
    children.into_iter().zip(rects)
}
