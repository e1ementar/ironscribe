// crates/dnd-map/src/lib.rs
//! Tactical battle-map grid for `Ironscribe`.
//!
//! A `GridMap` is a `width` x `height` grid of [`TileKind`] cells, five feet
//! per cell, addressed with chess-style labels ("A1", "D5", ...). It carries
//! [`MapToken`]s, answers line-of-sight and cover questions, evaluates
//! eight-direction `AoE` templates, and renders itself to `PNG` bytes with a
//! built-in 3x5 bitmap font, so no external font files are needed.
//!
//! ```
//! use dnd_map::{AoeTemplate, Coord, GridMap};
//!
//! let map = GridMap::starter_tavern_map();
//! assert_eq!(map.width, 12);
//!
//! let fireball = AoeTemplate::Sphere { origin: Coord::new(5, 5), radius_ft: 10 };
//! assert!(!fireball.affected_cells(map.width, map.height).is_empty());
//!
//! let png = dnd_map::render_png(&map).expect("starter map renders");
//! assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
//! ```

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum grid width/height in cells (anti-DoS limit).
pub const MAX_GRID_DIM: u16 = 64;
/// Maximum number of tokens per map (anti-DoS limit).
pub const MAX_TOKENS: usize = 64;
/// Maximum number of `AoE` overlays rendered in one pass (anti-DoS limit).
pub const MAX_AOES: usize = 16;
/// Maximum pixel aspect ratio accepted by Telegram `sendPhoto`.
pub const MAX_ASPECT_RATIO: u32 = 20;
/// Side length of one grid cell, in feet.
pub const CELL_FT: u16 = 5;

/// Errors produced by map construction, token handling and rendering.
#[derive(Debug, Error)]
pub enum MapError {
    /// A grid dimension exceeds [`MAX_GRID_DIM`].
    #[error("grid dimension {0} exceeds the anti-DoS limit of {MAX_GRID_DIM}")]
    GridTooLarge(u16),
    /// A grid dimension was zero.
    #[error("grid dimensions must be at least 1x1")]
    EmptyGrid,
    /// A chess-style label could not be parsed.
    #[error("invalid chess-style label '{0}'")]
    InvalidLabel(String),
    /// A cell lies outside the grid.
    #[error("cell ({0}, {1}) is outside the {2}x{3} grid")]
    OutOfBounds(u16, u16, u16, u16),
    /// A token id was blank.
    #[error("token id must not be empty")]
    EmptyTokenId,
    /// Two tokens share the same id.
    #[error("token '{0}' already exists on this map")]
    DuplicateToken(String),
    /// No token with the given id exists.
    #[error("token '{0}' not found")]
    TokenNotFound(String),
    /// The token budget is exhausted.
    #[error("map already holds the maximum of {MAX_TOKENS} tokens")]
    TooManyTokens,
    /// Too many `AoE` templates passed to renderer.
    #[error("too many AoE overlays ({0} > {MAX_AOES})")]
    TooManyAoes(usize),
    /// Tile buffer length does not match `width * height`.
    #[error("invalid tile buffer length {found}, expected {expected}")]
    InvalidTileCount { found: usize, expected: usize },
    /// Resulting image exceeds Telegram's 20:1 aspect ratio limit.
    #[error("image aspect ratio ({0}x{1}) exceeds {MAX_ASPECT_RATIO}:1 limit")]
    InvalidAspectRatio(u32, u32),
    /// `hp_pct` was above 100.
    #[error("token hp_pct must be within 0..=100, got {0}")]
    InvalidHp(u8),
    /// The destination cell is a wall.
    #[error("cell ({0}, {1}) is blocked by a wall")]
    BlockedTarget(u16, u16),
    /// `PNG` encoding failed.
    #[error("png encoding failed: {0}")]
    Png(String),
}

/// A grid cell: zero-based column `x`, zero-based row `y`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Coord {
    /// Zero-based column.
    pub x: u16,
    /// Zero-based row.
    pub y: u16,
}

impl Coord {
    /// Builds a cell from raw column/row values.
    #[must_use]
    pub const fn new(x: u16, y: u16) -> Self {
        Self { x, y }
    }

    /// True when `x < width` and `y < height`.
    #[must_use]
    pub const fn in_bounds(&self, width: u16, height: u16) -> bool {
        self.x < width && self.y < height
    }

    /// Chess-style label: `(0, 0)` becomes "A1", `(3, 4)` becomes "D5".
    /// Columns past "Z" continue with two-letter labels.
    #[must_use]
    pub fn to_chess_label(&self) -> String {
        let row = u32::from(self.y) + 1;
        format!("{}{row}", column_letters(self.x))
    }

    /// Parses a chess-style label such as "D5" into `Coord { x: 3, y: 4 }`.
    ///
    /// The column part is one to three letters (bijective base-26, case
    /// insensitive), the row part is a 1-based number. Labels resolving to a
    /// cell beyond [`MAX_GRID_DIM`] are rejected.
    pub fn parse_label(label: &str) -> Result<Self, MapError> {
        let trimmed = label.trim();
        let Some(split) = trimmed.find(|c: char| c.is_ascii_digit()) else {
            return Err(MapError::InvalidLabel(trimmed.to_owned()));
        };
        let (letters, digits) = trimmed.split_at(split);
        if letters.is_empty()
            || digits.is_empty()
            || letters.len() > 3
            || !letters.bytes().all(|b| b.is_ascii_alphabetic())
            || !digits.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(MapError::InvalidLabel(trimmed.to_owned()));
        }

        let mut acc: u32 = 0;
        for b in letters.bytes() {
            let v = u32::from(b.to_ascii_uppercase()) - u32::from(b'A') + 1;
            acc = acc.saturating_mul(26).saturating_add(v);
        }
        let x0 = acc - 1; // bijective base-26 is 1-based

        let row: u32 = digits
            .parse()
            .map_err(|_| MapError::InvalidLabel(trimmed.to_owned()))?;
        if row == 0 || x0 >= u32::from(MAX_GRID_DIM) || row > u32::from(MAX_GRID_DIM) {
            return Err(MapError::InvalidLabel(trimmed.to_owned()));
        }

        let cx = u16::try_from(x0).unwrap_or(u16::MAX);
        let cy = u16::try_from(row - 1).unwrap_or(u16::MAX);
        Ok(Self::new(cx, cy))
    }
}

/// Terrain of a single grid cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TileKind {
    /// Open, walkable floor.
    Floor,
    /// Blocks movement and line of sight.
    Wall,
    /// Rough going (tables, rubble, undergrowth).
    DifficultTerrain,
    /// Shallow water or a spill.
    Water,
    /// A door: walkable, grants half cover when closed on a sight line.
    Door,
}

/// Cover granted along a sight line, and its armor class bonus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CoverKind {
    /// Nothing in the way.
    None,
    /// Half cover: +2 AC.
    Half,
    /// Three-quarters cover: +5 AC.
    ThreeQuarters,
    /// Total cover: the line is fully blocked.
    Total,
}

impl CoverKind {
    /// Armor class bonus: `Half` +2, `ThreeQuarters` +5, everything else +0.
    #[must_use]
    pub const fn ac_bonus(&self) -> i32 {
        match self {
            Self::Half => 2,
            Self::ThreeQuarters => 5,
            Self::None | Self::Total => 0,
        }
    }
}

/// Role of a token on the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TokenKind {
    /// A player character.
    Hero,
    /// A friendly NPC or summon.
    Ally,
    /// A hostile creature.
    Enemy,
    /// A piece of scenery, barrel, chest, lever, ...
    Object,
}

/// A movable marker placed on the map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapToken {
    /// Unique, non-blank identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// One or two ASCII characters drawn inside the token circle.
    pub short_code: String,
    /// Role used for coloring.
    pub kind: TokenKind,
    /// Current cell.
    pub pos: Coord,
    /// Current hit points as a percentage, if tracked.
    pub hp_pct: Option<u8>,
}

/// One of the eight compass directions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Direction8 {
    /// North (up).
    N,
    /// North-east (up-right).
    NE,
    /// East (right).
    E,
    /// South-east (down-right).
    SE,
    /// South (down).
    S,
    /// South-west (down-left).
    SW,
    /// West (left).
    W,
    /// North-west (up-left).
    NW,
}

impl Direction8 {
    /// Unit direction as `(dx, dy)` in grid steps; `y` grows downwards.
    #[must_use]
    pub const fn vector(self) -> (i32, i32) {
        match self {
            Self::N => (0, -1),
            Self::NE => (1, -1),
            Self::E => (1, 0),
            Self::SE => (1, 1),
            Self::S => (0, 1),
            Self::SW => (-1, 1),
            Self::W => (-1, 0),
            Self::NW => (-1, -1),
        }
    }
}

/// An area-of-effect template measured in feet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AoeTemplate {
    /// Round burst around `origin`.
    Sphere {
        /// Center cell.
        origin: Coord,
        /// Radius in feet.
        radius_ft: u16,
    },
    /// Cone from `origin` towards `direction`.
    Cone {
        /// Apex cell.
        origin: Coord,
        /// Cone axis.
        direction: Direction8,
        /// Length in feet.
        length_ft: u16,
    },
    /// Straight band from `from` to `to`.
    Line {
        /// Start cell.
        from: Coord,
        /// End cell.
        to: Coord,
        /// Band width in feet.
        width_ft: u16,
    },
    /// Square block anchored at `origin` (its top-left cell).
    Cube {
        /// Anchor cell.
        origin: Coord,
        /// Side length in feet.
        size_ft: u16,
    },
}

impl AoeTemplate {
    /// Every in-bounds cell the template covers, in row-major order.
    ///
    /// Distances are measured in cells of [`CELL_FT`] feet: a `Sphere` of
    /// radius 10 ft covers cells whose centers fall within two cells of the
    /// origin; an axis-aligned `Cone` widens one cell per step; a diagonal
    /// `Cone` covers its quadrant; a `Line` includes cells whose centers lie
    /// within half the band width of the segment; a `Cube` is a square block.
    #[must_use]
    pub fn affected_cells(&self, width: u16, height: u16) -> Vec<Coord> {
        let w = width.min(MAX_GRID_DIM);
        let h = height.min(MAX_GRID_DIM);
        if w == 0 || h == 0 {
            return Vec::new();
        }
        let mut cells: Vec<Coord> = Vec::new();
        match *self {
            Self::Sphere { origin, radius_ft } => {
                let r = i64::from(radius_ft / CELL_FT);
                let rr = r.saturating_mul(r);
                let ox = i64::from(origin.x);
                let oy = i64::from(origin.y);
                let min_x = (ox - r).clamp(0, i64::from(w));
                let max_x = (ox + r + 1).clamp(0, i64::from(w));
                let min_y = (oy - r).clamp(0, i64::from(h));
                let max_y = (oy + r + 1).clamp(0, i64::from(h));
                for y in min_y..max_y {
                    let dy = y - oy;
                    for x in min_x..max_x {
                        let dx = x - ox;
                        if dx * dx + dy * dy <= rr
                            && let (Ok(cx), Ok(cy)) = (u16::try_from(x), u16::try_from(y))
                        {
                            cells.push(Coord::new(cx, cy));
                        }
                    }
                }
            }
            Self::Cone {
                origin,
                direction,
                length_ft,
            } => {
                let len = i64::from(length_ft / CELL_FT);
                let (sx, sy) = direction.vector();
                let sx = i64::from(sx);
                let sy = i64::from(sy);
                let diagonal = sx != 0 && sy != 0;
                let ox = i64::from(origin.x);
                let oy = i64::from(origin.y);
                let min_x = (ox - len).clamp(0, i64::from(w));
                let max_x = (ox + len + 1).clamp(0, i64::from(w));
                let min_y = (oy - len).clamp(0, i64::from(h));
                let max_y = (oy + len + 1).clamp(0, i64::from(h));
                for y in min_y..max_y {
                    let dy = y - oy;
                    for x in min_x..max_x {
                        let dx = x - ox;
                        let inside = if diagonal {
                            (dx == 0 && dy == 0)
                                || (dx * sx > 0 && dy * sy > 0 && dx.abs().max(dy.abs()) <= len)
                        } else {
                            let forward = if sx == 0 { dy * sy } else { dx * sx };
                            let lateral = if sx == 0 { dx.abs() } else { dy.abs() };
                            forward >= 0 && forward <= len && lateral <= forward
                        };
                        if inside && let (Ok(cx), Ok(cy)) = (u16::try_from(x), u16::try_from(y)) {
                            cells.push(Coord::new(cx, cy));
                        }
                    }
                }
            }
            Self::Line { from, to, width_ft } => {
                let half = i128::from((width_ft / CELL_FT).max(1));
                for y in 0..h {
                    for x in 0..w {
                        let cell = Coord::new(x, y);
                        if cell_within_line_width(cell, from, to, half) {
                            cells.push(cell);
                        }
                    }
                }
            }
            Self::Cube { origin, size_ft } => {
                let side = u32::from((size_ft / CELL_FT).max(1));
                let x_start = u32::from(origin.x);
                let y_start = u32::from(origin.y);
                let x_end = x_start.saturating_add(side).min(u32::from(w));
                let y_end = y_start.saturating_add(side).min(u32::from(h));
                for y in y_start..y_end {
                    for x in x_start..x_end {
                        if let (Ok(cx), Ok(cy)) = (u16::try_from(x), u16::try_from(y)) {
                            cells.push(Coord::new(cx, cy));
                        }
                    }
                }
            }
        }
        cells
    }
}

/// True when `cell`'s center is within `half_cells / 2` cells of segment
/// `a`-`b`. Pure `i128` arithmetic avoids overflow for arbitrary `u16` inputs.
fn cell_within_line_width(cell: Coord, a: Coord, b: Coord, half_cells: i128) -> bool {
    let p = (i128::from(cell.x), i128::from(cell.y));
    let a = (i128::from(a.x), i128::from(a.y));
    let b = (i128::from(b.x), i128::from(b.y));
    let abx = b.0 - a.0;
    let aby = b.1 - a.1;
    let denom = abx * abx + aby * aby;
    if denom == 0 {
        let dx = p.0 - a.0;
        let dy = p.1 - a.1;
        return 4 * (dx * dx + dy * dy) <= half_cells * half_cells;
    }
    let dot = (p.0 - a.0) * abx + (p.1 - a.1) * aby;
    let t = dot.clamp(0, denom);
    let vx = (p.0 - a.0) * denom - t * abx;
    let vy = (p.1 - a.1) * denom - t * aby;
    4 * (vx * vx + vy * vy) <= half_cells * half_cells * denom * denom
}

/// Every cell on the integer grid line from `a` to `b`, endpoints included.
fn line_cells(a: Coord, b: Coord) -> Vec<Coord> {
    let mut x = i32::from(a.x);
    let mut y = i32::from(a.y);
    let tx = i32::from(b.x);
    let ty = i32::from(b.y);
    let dx = (tx - x).abs();
    let dy = (ty - y).abs();
    let sx = if x < tx { 1 } else { -1 };
    let sy = if y < ty { 1 } else { -1 };
    let mut err = dx - dy;
    let mut cells = Vec::new();
    loop {
        let cx = u16::try_from(x).unwrap_or(u16::MAX);
        let cy = u16::try_from(y).unwrap_or(u16::MAX);
        cells.push(Coord::new(cx, cy));
        if x == tx && y == ty {
            break;
        }
        let e2 = 2 * err;
        if e2 > -dy {
            err -= dy;
            x += sx;
        }
        if e2 < dx {
            err += dx;
            y += sy;
        }
    }
    cells
}

/// A battle map: terrain grid plus tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridMap {
    /// Human-readable map title.
    pub title: String,
    /// Grid width in cells.
    pub width: u16,
    /// Grid height in cells.
    pub height: u16,
    /// Row-major terrain, `width * height` entries.
    tiles: Vec<TileKind>,
    /// Tokens on the map, at most [`MAX_TOKENS`].
    tokens: Vec<MapToken>,
}

impl GridMap {
    /// Builds an empty [`TileKind::Floor`] map.
    ///
    /// # Errors
    ///
    /// Returns [`MapError::EmptyGrid`] for a zero dimension and
    /// [`MapError::GridTooLarge`] when either dimension exceeds
    /// [`MAX_GRID_DIM`].
    pub fn new(title: impl Into<String>, width: u16, height: u16) -> Result<Self, MapError> {
        if width == 0 || height == 0 {
            return Err(MapError::EmptyGrid);
        }
        if width > MAX_GRID_DIM || height > MAX_GRID_DIM {
            return Err(MapError::GridTooLarge(width.max(height)));
        }
        let tiles = vec![TileKind::Floor; usize::from(width) * usize::from(height)];
        Ok(Self {
            title: title.into(),
            width,
            height,
            tiles,
            tokens: Vec::new(),
        })
    }

    /// Validates all structural invariants (useful after deserializing untrusted JSON).
    pub fn validate(&self) -> Result<(), MapError> {
        if self.width == 0 || self.height == 0 {
            return Err(MapError::EmptyGrid);
        }
        if self.width > MAX_GRID_DIM || self.height > MAX_GRID_DIM {
            return Err(MapError::GridTooLarge(self.width.max(self.height)));
        }
        let expected = usize::from(self.width) * usize::from(self.height);
        if self.tiles.len() != expected {
            return Err(MapError::InvalidTileCount {
                found: self.tiles.len(),
                expected,
            });
        }
        if self.tokens.len() > MAX_TOKENS {
            return Err(MapError::TooManyTokens);
        }
        for tok in &self.tokens {
            if !tok.pos.in_bounds(self.width, self.height) {
                return Err(MapError::OutOfBounds(
                    tok.pos.x,
                    tok.pos.y,
                    self.width,
                    self.height,
                ));
            }
            if let Some(hp) = tok.hp_pct
                && hp > 100
            {
                return Err(MapError::InvalidHp(hp));
            }
        }
        Ok(())
    }

    fn idx(&self, c: Coord) -> usize {
        usize::from(c.y) * usize::from(self.width) + usize::from(c.x)
    }

    /// Terrain at `c`. Panics when `c` is out of bounds.
    #[must_use]
    pub fn tile(&self, c: Coord) -> TileKind {
        self.tiles[self.idx(c)]
    }

    /// Sets the terrain at `c`.
    ///
    /// # Errors
    ///
    /// [`MapError::OutOfBounds`] when `c` is outside the grid.
    pub fn set_tile(&mut self, c: Coord, kind: TileKind) -> Result<(), MapError> {
        if !c.in_bounds(self.width, self.height) {
            return Err(MapError::OutOfBounds(c.x, c.y, self.width, self.height));
        }
        let idx = self.idx(c);
        self.tiles[idx] = kind;
        Ok(())
    }

    /// All tokens, in placement order.
    #[must_use]
    pub fn tokens(&self) -> &[MapToken] {
        &self.tokens
    }

    /// Looks a token up by id.
    #[must_use]
    pub fn token(&self, id: &str) -> Option<&MapToken> {
        self.tokens.iter().find(|t| t.id == id)
    }

    /// 5e grid distance: `max(dx, dy) * 5` feet (diagonals cost likeorthogonal
    /// steps, i.e. Chebyshev steps of [`CELL_FT`] feet).
    #[must_use]
    pub fn distance_ft(a: Coord, b: Coord) -> u16 {
        let dx = u32::from(a.x).abs_diff(u32::from(b.x));
        let dy = u32::from(a.y).abs_diff(u32::from(b.y));
        let steps = dx.max(dy);
        u16::try_from(steps * u32::from(CELL_FT)).unwrap_or(u16::MAX)
    }

    /// True when no [`TileKind::Wall`] sits on the grid line between the two
    /// cells (endpoints excluded). Out-of-bounds endpoints have no line.
    #[must_use]
    pub fn has_line_of_sight(&self, a: Coord, b: Coord) -> bool {
        if !a.in_bounds(self.width, self.height) || !b.in_bounds(self.width, self.height) {
            return false;
        }
        if a == b {
            return true;
        }
        let cells = line_cells(a, b);
        let interior = &cells[1..cells.len() - 1];
        !interior.iter().any(|&c| self.tile(c) == TileKind::Wall)
    }

    /// Cover granted along the sight line between two cells: a wall anywhere
    /// on the line means [`CoverKind::Total`], a door, water or difficult
    /// terrain means [`CoverKind::Half`], otherwise [`CoverKind::None`].
    #[must_use]
    pub fn cover_between(&self, a: Coord, b: Coord) -> CoverKind {
        if !a.in_bounds(self.width, self.height) || !b.in_bounds(self.width, self.height) {
            return CoverKind::None;
        }
        if a == b {
            return CoverKind::None;
        }
        let cells = line_cells(a, b);
        let mut cover = CoverKind::None;
        for &c in &cells[1..cells.len() - 1] {
            match self.tile(c) {
                TileKind::Wall => return CoverKind::Total,
                TileKind::Door | TileKind::Water | TileKind::DifficultTerrain => {
                    cover = cover.max(CoverKind::Half);
                }
                TileKind::Floor => {}
            }
        }
        cover
    }

    /// Adds a token.
    ///
    /// # Errors
    ///
    /// - [`MapError::EmptyTokenId`] for a blank id;
    /// - [`MapError::InvalidHp`] when `hp_pct > 100`;
    /// - [`MapError::OutOfBounds`] / [`MapError::BlockedTarget`] for the cell;
    /// - [`MapError::DuplicateToken`] / [`MapError::TooManyTokens`] for the
    ///   token budget.
    pub fn place_token(&mut self, token: MapToken) -> Result<(), MapError> {
        if token.id.trim().is_empty() {
            return Err(MapError::EmptyTokenId);
        }
        if let Some(hp) = token.hp_pct
            && hp > 100
        {
            return Err(MapError::InvalidHp(hp));
        }
        if !token.pos.in_bounds(self.width, self.height) {
            return Err(MapError::OutOfBounds(
                token.pos.x,
                token.pos.y,
                self.width,
                self.height,
            ));
        }
        if self.tile(token.pos) == TileKind::Wall {
            return Err(MapError::BlockedTarget(token.pos.x, token.pos.y));
        }
        if self.tokens.iter().any(|t| t.id == token.id) {
            return Err(MapError::DuplicateToken(token.id));
        }
        if self.tokens.len() >= MAX_TOKENS {
            return Err(MapError::TooManyTokens);
        }
        self.tokens.push(token);
        Ok(())
    }

    /// Moves the token `id` to cell `to`.
    ///
    /// # Errors
    ///
    /// [`MapError::OutOfBounds`], [`MapError::BlockedTarget`] or
    /// [`MapError::TokenNotFound`].
    pub fn move_token(&mut self, id: &str, to: Coord) -> Result<(), MapError> {
        if !to.in_bounds(self.width, self.height) {
            return Err(MapError::OutOfBounds(to.x, to.y, self.width, self.height));
        }
        if self.tile(to) == TileKind::Wall {
            return Err(MapError::BlockedTarget(to.x, to.y));
        }
        let token = self
            .tokens
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or_else(|| MapError::TokenNotFound(id.to_owned()))?;
        token.pos = to;
        Ok(())
    }

    /// A demo of the starter tavern with example hero and goblin tokens.
    #[must_use]
    pub fn starter_tavern_map() -> Self {
        let mut map = Self::starter_tavern_plan();
        map.place_token(MapToken {
            id: "hero".to_owned(),
            name: "Брандор".to_owned(),
            short_code: "HB".to_owned(),
            kind: TokenKind::Hero,
            pos: Coord::new(2, 8),
            hp_pct: Some(100),
        })
        .expect("hero fits");
        map.place_token(MapToken {
            id: "goblin-1".to_owned(),
            name: "Гоблин".to_owned(),
            short_code: "G1".to_owned(),
            kind: TokenKind::Enemy,
            pos: Coord::new(7, 1),
            hp_pct: Some(55),
        })
        .expect("goblin fits");
        map.place_token(MapToken {
            id: "goblin-2".to_owned(),
            name: "Гоблин-лучник".to_owned(),
            short_code: "G2".to_owned(),
            kind: TokenKind::Enemy,
            pos: Coord::new(10, 7),
            hp_pct: Some(30),
        })
        .expect("goblin fits");

        map
    }

    /// Terrain-only 12x10 plan of the starter tavern.
    ///
    /// Outer walls with a front door, a kitchen wing behind an inner wall
    /// with its own door, a bar counter, two tables as difficult terrain, a
    /// spilled-ale water tile.
    #[must_use]
    pub fn starter_tavern_plan() -> Self {
        let mut map = Self::new("Таверна «Сломанное весло»", 12, 10)
            .expect("starter grid is 12x10, within limits");

        // Outer walls.
        for x in 0..map.width {
            map.set_tile(Coord::new(x, 0), TileKind::Wall)
                .expect("row 0 in bounds");
            map.set_tile(Coord::new(x, 9), TileKind::Wall)
                .expect("row 9 in bounds");
        }
        for y in 0..map.height {
            map.set_tile(Coord::new(0, y), TileKind::Wall)
                .expect("col 0 in bounds");
            map.set_tile(Coord::new(11, y), TileKind::Wall)
                .expect("col 11 in bounds");
        }
        // Front door on the south wall.
        map.set_tile(Coord::new(5, 9), TileKind::Door)
            .expect("door in bounds");

        // Kitchen wing: inner wall with a door.
        for y in 1..=4 {
            map.set_tile(Coord::new(9, y), TileKind::Wall)
                .expect("inner wall in bounds");
        }
        map.set_tile(Coord::new(9, 2), TileKind::Door)
            .expect("kitchen door in bounds");

        // Bar counter.
        for x in 1..=4 {
            map.set_tile(Coord::new(x, 4), TileKind::Wall)
                .expect("bar in bounds");
        }

        // Two tables as difficult terrain.
        for (tx, ty) in [
            (2, 2),
            (3, 2),
            (2, 3),
            (3, 3),
            (6, 6),
            (7, 6),
            (6, 7),
            (7, 7),
        ] {
            map.set_tile(Coord::new(tx, ty), TileKind::DifficultTerrain)
                .expect("table in bounds");
        }

        // Spilled ale near the kitchen.
        map.set_tile(Coord::new(8, 8), TileKind::Water)
            .expect("water in bounds");

        map
    }
}

/// Renders `map` to `PNG` bytes.
///
/// # Errors
///
/// [`MapError::Png`] when the pixmap cannot be allocated or encoded by
/// [`tiny_skia`].
pub fn render_png(map: &GridMap) -> Result<Vec<u8>, MapError> {
    render_png_with_aoes(map, &[])
}

/// Renders `map` with translucent `AoE` overlays on top, to `PNG` bytes.
///
/// # Errors
///
/// [`MapError::Png`] when the pixmap cannot be allocated or encoded by
/// [`tiny_skia`].
pub fn render_png_with_aoes(map: &GridMap, aoes: &[AoeTemplate]) -> Result<Vec<u8>, MapError> {
    map.validate()?;
    if aoes.len() > MAX_AOES {
        return Err(MapError::TooManyAoes(aoes.len()));
    }
    let img_w = BORDER_PX + u32::from(map.width) * CELL_PX;
    let img_h = BORDER_PX + u32::from(map.height) * CELL_PX;
    if img_w > img_h.saturating_mul(MAX_ASPECT_RATIO)
        || img_h > img_w.saturating_mul(MAX_ASPECT_RATIO)
    {
        return Err(MapError::InvalidAspectRatio(img_w, img_h));
    }
    let mut pixmap = tiny_skia::Pixmap::new(img_w, img_h)
        .ok_or_else(|| MapError::Png("could not allocate the pixmap".to_owned()))?;
    let stride = usize::try_from(img_w).unwrap_or(0) * 4;
    let data = pixmap.data_mut();
    let mut canvas = Canvas {
        data,
        stride,
        width: img_w,
        height: img_h,
    };

    // Background and tiles.
    canvas.rect(0, 0, img_w, img_h, BG);
    for y in 0..map.height {
        for x in 0..map.width {
            let px = BORDER_PX + u32::from(x) * CELL_PX;
            let py = BORDER_PX + u32::from(y) * CELL_PX;
            let kind = map.tile(Coord::new(x, y));
            canvas.rect(px, py, CELL_PX, CELL_PX, tile_color(kind));
        }
    }

    // Grid lines and frame.
    let grid_w = u32::from(map.width) * CELL_PX;
    let grid_h = u32::from(map.height) * CELL_PX;
    for i in 0..=u32::from(map.width) {
        let px = BORDER_PX + i * CELL_PX;
        canvas.rect(px, BORDER_PX, 1, grid_h, GRID_LINE);
    }
    for i in 0..=u32::from(map.height) {
        let py = BORDER_PX + i * CELL_PX;
        canvas.rect(BORDER_PX, py, grid_w, 1, GRID_LINE);
    }
    canvas.rect(BORDER_PX - 2, BORDER_PX - 2, grid_w + 4, 2, FRAME);
    canvas.rect(BORDER_PX - 2, BORDER_PX + grid_h, grid_w + 4, 2, FRAME);
    canvas.rect(BORDER_PX - 2, BORDER_PX - 2, 2, grid_h + 4, FRAME);
    canvas.rect(BORDER_PX + grid_w, BORDER_PX - 2, 2, grid_h + 4, FRAME);

    // Translucent AoE overlays.
    for aoe in aoes {
        let base = aoe_color(aoe);
        let overlay = [base[0], base[1], base[2], AOE_ALPHA];
        for cell in aoe.affected_cells(map.width, map.height) {
            let px = BORDER_PX + u32::from(cell.x) * CELL_PX;
            let py = BORDER_PX + u32::from(cell.y) * CELL_PX;
            canvas.blend_rect(px, py, CELL_PX, CELL_PX, overlay);
        }
    }

    // Tokens (with slight positional jitter when multiple tokens share a cell).
    let mut cell_counts: std::collections::BTreeMap<Coord, usize> =
        std::collections::BTreeMap::new();
    for token in map.tokens() {
        let stack_idx = *cell_counts
            .entry(token.pos)
            .and_modify(|n| *n += 1)
            .or_insert(0);
        draw_token(&mut canvas, token, stack_idx);
    }

    // Coordinate labels: columns on top, rows on the left.
    for x in 0..map.width {
        let label = column_letters(x);
        let tw = text_width(&label, FONT_SCALE);
        let tx = (BORDER_PX + u32::from(x) * CELL_PX + CELL_PX / 2).saturating_sub(tw / 2);
        let ty = BORDER_PX - 5 * FONT_SCALE - 5;
        canvas.text(tx, ty, &label, FONT_SCALE, LABEL_COLOR);
    }
    for y in 0..map.height {
        let label = (u32::from(y) + 1).to_string();
        let tw = text_width(&label, FONT_SCALE);
        let tx = BORDER_PX.saturating_sub(tw).saturating_sub(6);
        let ty =
            (BORDER_PX + u32::from(y) * CELL_PX + CELL_PX / 2).saturating_sub(5 * FONT_SCALE / 2);
        canvas.text(tx, ty, &label, FONT_SCALE, LABEL_COLOR);
    }

    pixmap
        .encode_png()
        .map_err(|e| MapError::Png(e.to_string()))
}

// ---------------------------------------------------------------------------
// Rendering internals: tiny bitmap font + raw-pixel canvas.
// ---------------------------------------------------------------------------

/// Cell side in pixels.
const CELL_PX: u32 = 40;
/// Border strip (column/row labels) in pixels.
const BORDER_PX: u32 = 28;
/// Pixel size of one bitmap-font dot.
const FONT_SCALE: u32 = 3;
/// Alpha of the `AoE` overlays.
const AOE_ALPHA: u8 = 80;

const BG: [u8; 4] = [20, 20, 26, 255];
const GRID_LINE: [u8; 4] = [92, 92, 108, 255];
const FRAME: [u8; 4] = [158, 158, 172, 255];
const LABEL_COLOR: [u8; 4] = [228, 228, 235, 255];
const TOKEN_RING: [u8; 4] = [12, 12, 16, 255];
const TOKEN_TEXT: [u8; 4] = [16, 16, 20, 255];
const HP_BG: [u8; 4] = [12, 12, 16, 255];
const HP_FG: [u8; 4] = [96, 224, 112, 255];

fn tile_color(kind: TileKind) -> [u8; 4] {
    match kind {
        TileKind::Floor => [58, 58, 72, 255],
        TileKind::Wall => [172, 172, 184, 255],
        TileKind::DifficultTerrain => [124, 94, 46, 255],
        TileKind::Water => [46, 100, 170, 255],
        TileKind::Door => [200, 142, 60, 255],
    }
}

fn token_color(kind: TokenKind) -> [u8; 4] {
    match kind {
        TokenKind::Hero => [64, 200, 96, 255],
        TokenKind::Ally => [72, 144, 232, 255],
        TokenKind::Enemy => [232, 72, 72, 255],
        TokenKind::Object => [232, 192, 64, 255],
    }
}

fn aoe_color(aoe: &AoeTemplate) -> [u8; 4] {
    match aoe {
        AoeTemplate::Sphere { .. } => [255, 80, 80, 255],
        AoeTemplate::Cone { .. } => [255, 160, 60, 255],
        AoeTemplate::Line { .. } => [190, 110, 255, 255],
        AoeTemplate::Cube { .. } => [80, 200, 230, 255],
    }
}

/// Bijective base-26 column letters: 0 -> "A", 25 -> "Z", 26 -> "AA", ...
fn column_letters(x: u16) -> String {
    let mut out = String::new();
    let mut n = u32::from(x) + 1;
    while n > 0 {
        n -= 1;
        let idx = u8::try_from(n % 26).unwrap_or(0);
        out.insert(0, char::from(b'A' + idx));
        n /= 26;
    }
    out
}

/// 3x5 bitmap font (Latin, Cyrillic uppercase/lowercase, digits), one bitmask per row (bit 2 = leftmost column).
fn glyph(c: char) -> [u8; 5] {
    let upper = match c {
        'a'..='z' => c.to_ascii_uppercase(),
        'а'..='я' => char::from_u32(u32::from(c) - 32).unwrap_or(c),
        'ё' | 'Ё' => 'Е',
        other => other,
    };
    match upper {
        'A' | 'А' => [0b010, 0b101, 0b111, 0b101, 0b101],
        'B' | 'В' => [0b110, 0b101, 0b110, 0b101, 0b110],
        'C' | 'С' => [0b011, 0b100, 0b100, 0b100, 0b011],
        'D' => [0b110, 0b101, 0b101, 0b101, 0b110],
        'E' | 'Е' => [0b111, 0b100, 0b110, 0b100, 0b111],
        'F' => [0b111, 0b100, 0b110, 0b100, 0b100],
        'G' => [0b011, 0b100, 0b101, 0b101, 0b011],
        'H' | 'Н' => [0b101, 0b101, 0b111, 0b101, 0b101],
        'I' => [0b111, 0b010, 0b010, 0b010, 0b111],
        'J' => [0b001, 0b001, 0b001, 0b101, 0b010],
        'K' | 'К' => [0b101, 0b101, 0b110, 0b101, 0b101],
        'L' => [0b100, 0b100, 0b100, 0b100, 0b111],
        'M' | 'М' => [0b101, 0b111, 0b111, 0b101, 0b101],
        'N' => [0b110, 0b101, 0b101, 0b101, 0b101],
        'O' | 'О' => [0b010, 0b101, 0b101, 0b101, 0b010],
        'P' | 'Р' => [0b110, 0b101, 0b110, 0b100, 0b100],
        'Q' => [0b010, 0b101, 0b101, 0b110, 0b011],
        'R' => [0b110, 0b101, 0b110, 0b101, 0b101],
        'S' => [0b011, 0b100, 0b010, 0b001, 0b110],
        'T' | 'Т' => [0b111, 0b010, 0b010, 0b010, 0b010],
        'U' => [0b101, 0b101, 0b101, 0b101, 0b111],
        'V' => [0b101, 0b101, 0b101, 0b101, 0b010],
        'W' | 'И' | 'Й' => [0b101, 0b101, 0b111, 0b111, 0b101],
        'X' | 'Х' => [0b101, 0b101, 0b010, 0b101, 0b101],
        'Y' | 'У' => [0b101, 0b101, 0b010, 0b010, 0b010],
        'Z' => [0b111, 0b001, 0b010, 0b100, 0b111],
        'Б' => [0b111, 0b100, 0b110, 0b101, 0b110],
        'Г' => [0b111, 0b100, 0b100, 0b100, 0b100],
        'Д' => [0b011, 0b101, 0b101, 0b111, 0b101],
        'Ж' => [0b101, 0b111, 0b010, 0b111, 0b101],
        'З' => [0b110, 0b001, 0b010, 0b001, 0b110],
        'Л' => [0b011, 0b101, 0b101, 0b101, 0b101],
        'П' => [0b111, 0b101, 0b101, 0b101, 0b101],
        'Ф' => [0b010, 0b111, 0b111, 0b010, 0b010],
        'Ц' => [0b101, 0b101, 0b101, 0b111, 0b001],
        'Ч' | '4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        'Ш' | 'Щ' => [0b101, 0b101, 0b101, 0b111, 0b111],
        'Ъ' | 'Ь' => [0b100, 0b100, 0b110, 0b101, 0b110],
        'Ы' => [0b101, 0b101, 0b111, 0b101, 0b111],
        'Э' => [0b110, 0b001, 0b011, 0b001, 0b110],
        'Ю' => [0b101, 0b111, 0b111, 0b111, 0b101],
        'Я' => [0b011, 0b101, 0b011, 0b101, 0b101],
        '0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        '1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        '2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b011, 0b001, 0b111],
        '5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        '6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        '7' => [0b111, 0b001, 0b010, 0b010, 0b010],
        '8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        '9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        ' ' => [0, 0, 0, 0, 0],
        '-' => [0, 0, 0b111, 0, 0],
        '.' => [0, 0, 0, 0, 0b010],
        ':' => [0, 0b010, 0, 0b010, 0],
        '/' => [0b001, 0b001, 0b010, 0b100, 0b100],
        _ => [0; 5],
    }
}

/// Advance width of `text` in pixels at the given scale.
fn text_width(text: &str, scale: u32) -> u32 {
    let n = u32::try_from(text.chars().count()).unwrap_or(0);
    n.saturating_mul(4 * scale).saturating_sub(scale)
}

/// Raw RGBA8 pixel canvas over a [`tiny_skia::Pixmap`] buffer.
struct Canvas<'a> {
    data: &'a mut [u8],
    stride: usize,
    width: u32,
    height: u32,
}

impl Canvas<'_> {
    fn px_index(&self, x: u32, y: u32) -> Option<usize> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx =
            usize::try_from(y).unwrap_or(0) * self.stride + usize::try_from(x).unwrap_or(0) * 4;
        if idx + 3 < self.data.len() {
            Some(idx)
        } else {
            None
        }
    }

    fn set_px(&mut self, x: u32, y: u32, color: [u8; 4]) {
        if let Some(idx) = self.px_index(x, y) {
            self.data[idx..idx + 4].copy_from_slice(&color);
        }
    }

    fn rect(&mut self, x: u32, y: u32, w: u32, h: u32, color: [u8; 4]) {
        for py in y..y.saturating_add(h) {
            for px in x..x.saturating_add(w) {
                self.set_px(px, py, color);
            }
        }
    }

    fn blend_px(&mut self, x: u32, y: u32, color: [u8; 4]) {
        let alpha = u32::from(color[3]);
        if alpha == 0 {
            return;
        }
        let Some(idx) = self.px_index(x, y) else {
            return;
        };
        if alpha == 255 {
            self.data[idx..idx + 4].copy_from_slice(&color);
            return;
        }
        let inv = 255 - alpha;
        for ch in 0..3usize {
            let src = u32::from(color[ch]);
            let dst = u32::from(self.data[idx + ch]);
            let mixed = (src * alpha + dst * inv + 127) / 255;
            self.data[idx + ch] = u8::try_from(mixed).unwrap_or(color[ch]);
        }
        self.data[idx + 3] = 255;
    }

    fn blend_rect(&mut self, x: u32, y: u32, w: u32, h: u32, color: [u8; 4]) {
        for py in y..y.saturating_add(h) {
            for px in x..x.saturating_add(w) {
                self.blend_px(px, py, color);
            }
        }
    }

    fn circle(&mut self, cx: u32, cy: u32, r: u32, color: [u8; 4]) {
        let x0 = cx.saturating_sub(r);
        let x1 = cx.saturating_add(r);
        let y0 = cy.saturating_sub(r);
        let y1 = cy.saturating_add(r);
        let rr = i64::from(r) * i64::from(r);
        for py in y0..=y1 {
            for px in x0..=x1 {
                let dx = i64::from(px) - i64::from(cx);
                let dy = i64::from(py) - i64::from(cy);
                if dx * dx + dy * dy <= rr {
                    self.set_px(px, py, color);
                }
            }
        }
    }

    fn text(&mut self, x: u32, y: u32, text: &str, scale: u32, color: [u8; 4]) {
        let mut cx = x;
        for ch in text.chars() {
            let g = glyph(ch);
            for row in 0..5u32 {
                let bits = g[usize::try_from(row).unwrap_or(0)];
                for col in 0..3u32 {
                    if bits & (0b100 >> col) != 0 {
                        self.rect(cx + col * scale, y + row * scale, scale, scale, color);
                    }
                }
            }
            cx = cx.saturating_add(4 * scale);
        }
    }
}

fn draw_token(canvas: &mut Canvas<'_>, token: &MapToken, stack_idx: usize) {
    let cell_x = BORDER_PX + u32::from(token.pos.x) * CELL_PX;
    let cell_y = BORDER_PX + u32::from(token.pos.y) * CELL_PX;
    let (ox, oy): (i32, i32) = match stack_idx % 4 {
        0 => (0, 0),
        1 => (5, -4),
        2 => (-5, 4),
        _ => (5, 4),
    };
    let cx = (i32::try_from(cell_x + CELL_PX / 2).unwrap_or(0) + ox).max(0);
    let cy = (i32::try_from(cell_y + CELL_PX / 2 - 2).unwrap_or(0) + oy).max(0);
    let cx = u32::try_from(cx).unwrap_or(cell_x);
    let cy = u32::try_from(cy).unwrap_or(cell_y);
    let r = 13u32;

    canvas.circle(cx, cy, r + 1, TOKEN_RING);
    canvas.circle(cx, cy, r, token_color(token.kind));

    let code: String = token.short_code.chars().take(2).collect();
    let tw = text_width(&code, FONT_SCALE);
    canvas.text(
        cx.saturating_sub(tw / 2),
        cy.saturating_sub(5 * FONT_SCALE / 2),
        &code,
        FONT_SCALE,
        TOKEN_TEXT,
    );

    if let Some(hp) = token.hp_pct {
        let hp = hp.min(100);
        let bar_w = 24u32;
        let bar_h = 4u32;
        let bx = cx.saturating_sub(bar_w / 2);
        let by = cell_y + CELL_PX - 8;
        canvas.rect(bx, by, bar_w, bar_h, HP_BG);
        let fill_w = bar_w * u32::from(hp) / 100;
        if fill_w > 0 {
            canvas.rect(bx, by, fill_w, bar_h, HP_FG);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_map() -> GridMap {
        GridMap::new("test", 8, 6).expect("valid grid")
    }

    fn token(id: &str, pos: Coord) -> MapToken {
        MapToken {
            id: id.to_owned(),
            name: id.to_owned(),
            short_code: "T1".to_owned(),
            kind: TokenKind::Enemy,
            pos,
            hp_pct: None,
        }
    }

    #[test]
    fn grid_limits_enforced() {
        assert!(matches!(GridMap::new("t", 0, 5), Err(MapError::EmptyGrid)));
        assert!(matches!(GridMap::new("t", 5, 0), Err(MapError::EmptyGrid)));
        assert!(matches!(
            GridMap::new("t", 65, 1),
            Err(MapError::GridTooLarge(65))
        ));
        assert!(matches!(
            GridMap::new("t", 1, 65),
            Err(MapError::GridTooLarge(65))
        ));
        let max = GridMap::new("t", MAX_GRID_DIM, MAX_GRID_DIM).expect("64x64 is allowed");
        assert_eq!((max.width, max.height), (64, 64));
        assert_eq!(max.tiles.len(), 64 * 64);
    }

    #[test]
    fn chess_label_round_trip() {
        assert_eq!(Coord::new(0, 0).to_chess_label(), "A1");
        assert_eq!(Coord::new(3, 4).to_chess_label(), "D5");
        assert_eq!(Coord::new(25, 9).to_chess_label(), "Z10");
        assert_eq!(Coord::new(26, 0).to_chess_label(), "AA1");
        assert_eq!(Coord::new(51, 9).to_chess_label(), "AZ10");
        assert_eq!(Coord::new(63, 0).to_chess_label(), "BL1");

        assert_eq!(Coord::parse_label("A1").unwrap(), Coord::new(0, 0));
        assert_eq!(Coord::parse_label("D5").unwrap(), Coord::new(3, 4));
        assert_eq!(Coord::parse_label("AA1").unwrap(), Coord::new(26, 0));
        assert_eq!(Coord::parse_label("BL1").unwrap(), Coord::new(63, 0));
        assert_eq!(Coord::parse_label("d5").unwrap(), Coord::new(3, 4));
        assert_eq!(Coord::parse_label(" D5 ").unwrap(), Coord::new(3, 4));

        for c in [
            Coord::new(0, 0),
            Coord::new(3, 4),
            Coord::new(25, 9),
            Coord::new(26, 0),
            Coord::new(51, 9),
            Coord::new(63, 63),
            Coord::new(0, 63),
        ] {
            let label = c.to_chess_label();
            assert_eq!(
                Coord::parse_label(&label).unwrap(),
                c,
                "round trip of {label}"
            );
        }
    }

    #[test]
    fn label_parsing_rejects_garbage() {
        for bad in [
            "", "1", "A", "A0", "A65", "1A", "A 1", "-5", "AAA1", "A1x", "A-1",
        ] {
            assert!(
                matches!(Coord::parse_label(bad), Err(MapError::InvalidLabel(_))),
                "expected InvalidLabel for {bad:?}"
            );
        }
    }

    #[test]
    fn distance_is_5ft_chebyshev() {
        assert_eq!(GridMap::distance_ft(Coord::new(0, 0), Coord::new(0, 0)), 0);
        assert_eq!(GridMap::distance_ft(Coord::new(0, 0), Coord::new(3, 4)), 20);
        assert_eq!(GridMap::distance_ft(Coord::new(4, 2), Coord::new(0, 0)), 20);
        assert_eq!(GridMap::distance_ft(Coord::new(2, 2), Coord::new(5, 4)), 15);
    }

    #[test]
    fn cover_bonuses() {
        assert_eq!(CoverKind::None.ac_bonus(), 0);
        assert_eq!(CoverKind::Half.ac_bonus(), 2);
        assert_eq!(CoverKind::ThreeQuarters.ac_bonus(), 5);
        assert_eq!(CoverKind::Total.ac_bonus(), 0);
    }

    #[test]
    fn line_of_sight_and_cover() {
        let mut map = sample_map();
        let a = Coord::new(1, 1);
        let b = Coord::new(6, 4);

        // Open floor: sight and no cover.
        assert!(map.has_line_of_sight(a, b));
        assert_eq!(map.cover_between(a, b), CoverKind::None);
        // Same cell.
        assert!(map.has_line_of_sight(a, a));
        assert_eq!(map.cover_between(a, a), CoverKind::None);
        // Out of bounds endpoints.
        assert!(!map.has_line_of_sight(a, Coord::new(9, 9)));
        assert_eq!(map.cover_between(a, Coord::new(9, 9)), CoverKind::None);

        // The grid line passes through (3, 2).
        map.set_tile(Coord::new(3, 2), TileKind::Wall)
            .expect("in bounds");
        assert!(!map.has_line_of_sight(a, b));
        assert_eq!(map.cover_between(a, b), CoverKind::Total);

        // A door lets the line through but grants half cover.
        map.set_tile(Coord::new(3, 2), TileKind::Door)
            .expect("in bounds");
        assert!(map.has_line_of_sight(a, b));
        assert_eq!(map.cover_between(a, b), CoverKind::Half);

        // Difficult terrain and water also grant half cover.
        map.set_tile(Coord::new(3, 2), TileKind::DifficultTerrain)
            .expect("in bounds");
        assert_eq!(map.cover_between(a, b), CoverKind::Half);
        map.set_tile(Coord::new(3, 2), TileKind::Water)
            .expect("in bounds");
        assert_eq!(map.cover_between(a, b), CoverKind::Half);
    }

    #[test]
    fn set_tile_bounds() {
        let mut map = sample_map();
        assert!(map.set_tile(Coord::new(7, 5), TileKind::Wall).is_ok());
        assert_eq!(map.tile(Coord::new(7, 5)), TileKind::Wall);
        assert!(matches!(
            map.set_tile(Coord::new(8, 0), TileKind::Wall),
            Err(MapError::OutOfBounds(..))
        ));
    }

    #[test]
    fn tokens_place_and_move() {
        let mut map = sample_map();

        map.place_token(token("hero", Coord::new(1, 1)))
            .expect("place");
        assert!(matches!(
            map.place_token(token("hero", Coord::new(2, 2))),
            Err(MapError::DuplicateToken(_))
        ));
        assert!(matches!(
            map.place_token(token("   ", Coord::new(2, 2))),
            Err(MapError::EmptyTokenId)
        ));
        assert!(matches!(
            map.place_token(token("oob", Coord::new(99, 0))),
            Err(MapError::OutOfBounds(..))
        ));

        map.set_tile(Coord::new(4, 4), TileKind::Wall)
            .expect("in bounds");
        assert!(matches!(
            map.place_token(token("wall", Coord::new(4, 4))),
            Err(MapError::BlockedTarget(..))
        ));

        let mut bad_hp = token("hp", Coord::new(1, 2));
        bad_hp.hp_pct = Some(101);
        assert!(matches!(
            map.place_token(bad_hp),
            Err(MapError::InvalidHp(101))
        ));

        map.move_token("hero", Coord::new(2, 2)).expect("move");
        assert_eq!(
            map.token("hero").expect("hero exists").pos,
            Coord::new(2, 2)
        );
        assert!(matches!(
            map.move_token("nope", Coord::new(0, 0)),
            Err(MapError::TokenNotFound(_))
        ));
        assert!(matches!(
            map.move_token("hero", Coord::new(9, 0)),
            Err(MapError::OutOfBounds(..))
        ));
        assert!(matches!(
            map.move_token("hero", Coord::new(4, 4)),
            Err(MapError::BlockedTarget(..))
        ));

        // Token budget.
        let mut crowded = sample_map();
        for i in 0..MAX_TOKENS {
            crowded
                .place_token(token(&format!("t{i}"), Coord::new(0, 0)))
                .expect("place");
        }
        assert_eq!(crowded.tokens().len(), MAX_TOKENS);
        assert!(matches!(
            crowded.place_token(token("overflow", Coord::new(0, 0))),
            Err(MapError::TooManyTokens)
        ));
    }

    #[test]
    fn sphere_aoe() {
        let aoe = AoeTemplate::Sphere {
            origin: Coord::new(4, 3),
            radius_ft: 10,
        };
        let cells = aoe.affected_cells(8, 6);
        // Radius 10 ft = 2 cells: 5 + 6 + 2 = 13 cells, all in bounds.
        assert_eq!(cells.len(), 13);
        assert!(cells.contains(&Coord::new(4, 3)));
        assert!(cells.contains(&Coord::new(6, 3)));
        assert!(cells.contains(&Coord::new(4, 5)));
        assert!(!cells.contains(&Coord::new(4, 6)));

        // Zero radius is a single cell.
        let point = AoeTemplate::Sphere {
            origin: Coord::new(0, 0),
            radius_ft: 0,
        };
        assert_eq!(point.affected_cells(8, 6), vec![Coord::new(0, 0)]);
    }

    #[test]
    fn cone_aoe() {
        // North cone, length 10 ft = 2 cells: rows of 1 + 3 + 5 = 9 cells.
        let north = AoeTemplate::Cone {
            origin: Coord::new(4, 3),
            direction: Direction8::N,
            length_ft: 10,
        };
        let cells = north.affected_cells(8, 6);
        assert_eq!(cells.len(), 9);
        assert!(cells.contains(&Coord::new(4, 3)));
        assert!(cells.contains(&Coord::new(4, 1)));
        assert!(cells.contains(&Coord::new(3, 2)));
        assert!(!cells.contains(&Coord::new(4, 4))); // behind the apex
        assert!(!cells.contains(&Coord::new(2, 3))); // outside the spread

        // Diagonal cone covers its strict quadrant within reach.
        let ne = AoeTemplate::Cone {
            origin: Coord::new(1, 4),
            direction: Direction8::NE,
            length_ft: 10,
        };
        let cells = ne.affected_cells(8, 6);
        assert_eq!(cells.len(), 5);
        assert!(cells.contains(&Coord::new(1, 4)));
        assert!(cells.contains(&Coord::new(2, 3)));
        assert!(cells.contains(&Coord::new(3, 2)));

        // Longer cone clipped by the map edge.
        let long = AoeTemplate::Cone {
            origin: Coord::new(4, 5),
            direction: Direction8::N,
            length_ft: 20,
        };
        assert_eq!(long.affected_cells(8, 6).len(), 24);
    }

    #[test]
    fn line_aoe() {
        let thin = AoeTemplate::Line {
            from: Coord::new(1, 1),
            to: Coord::new(5, 1),
            width_ft: 5,
        };
        let cells = thin.affected_cells(8, 6);
        assert_eq!(cells.len(), 5);
        assert!(cells.iter().all(|c| c.y == 1));

        // 15 ft wide: every cell within 1.5 cells of the segment.
        let wide = AoeTemplate::Line {
            from: Coord::new(1, 1),
            to: Coord::new(5, 1),
            width_ft: 15,
        };
        assert_eq!(wide.affected_cells(8, 6).len(), 21);

        // Diagonal, thin: exactly the cells on the line.
        let diag = AoeTemplate::Line {
            from: Coord::new(0, 0),
            to: Coord::new(3, 3),
            width_ft: 5,
        };
        assert_eq!(
            diag.affected_cells(8, 6),
            vec![
                Coord::new(0, 0),
                Coord::new(1, 1),
                Coord::new(2, 2),
                Coord::new(3, 3),
            ]
        );

        // Degenerate point line.
        let point = AoeTemplate::Line {
            from: Coord::new(2, 2),
            to: Coord::new(2, 2),
            width_ft: 5,
        };
        assert_eq!(point.affected_cells(8, 6), vec![Coord::new(2, 2)]);
    }

    #[test]
    fn cube_aoe() {
        let cube = AoeTemplate::Cube {
            origin: Coord::new(2, 2),
            size_ft: 10,
        };
        let cells = cube.affected_cells(8, 6);
        assert_eq!(cells.len(), 4);
        assert!(cells.contains(&Coord::new(2, 2)));
        assert!(cells.contains(&Coord::new(3, 3)));

        // Clipped at the map edge.
        let edge = AoeTemplate::Cube {
            origin: Coord::new(7, 5),
            size_ft: 20,
        };
        assert_eq!(edge.affected_cells(8, 6), vec![Coord::new(7, 5)]);
    }

    #[test]
    fn aoe_respects_bounds() {
        let huge = AoeTemplate::Sphere {
            origin: Coord::new(0, 0),
            radius_ft: 100,
        };
        let cells = huge.affected_cells(4, 3);
        assert!(cells.iter().all(|c| c.in_bounds(4, 3)));
        assert_ne!(cells, [] as [Coord; 0]);
    }

    #[test]
    fn starter_tavern_sanity() {
        let map = GridMap::starter_tavern_map();
        assert_eq!(map.title, "Таверна «Сломанное весло»");
        assert_eq!((map.width, map.height), (12, 10));
        assert_eq!(map.tiles.len(), 120);
        assert!(map.tiles.contains(&TileKind::Door));
        assert!(map.tiles.contains(&TileKind::Water));
        assert!(map.tiles.contains(&TileKind::DifficultTerrain));

        assert_eq!(map.tokens().len(), 3);
        let hero = map
            .tokens()
            .iter()
            .find(|t| t.kind == TokenKind::Hero)
            .expect("hero token");
        let goblins: Vec<&MapToken> = map
            .tokens()
            .iter()
            .filter(|t| t.kind == TokenKind::Enemy)
            .collect();
        assert_eq!(goblins.len(), 2);
        assert!(hero.pos.in_bounds(map.width, map.height));

        // The hero sees the first goblin across the taproom.
        assert!(map.has_line_of_sight(hero.pos, goblins[0].pos));
        // The inner kitchen wall blocks the sight line at row 3 ...
        assert!(!map.has_line_of_sight(Coord::new(1, 3), Coord::new(10, 3)));
        // ... but the kitchen door lets it through at row 2 (half cover).
        assert!(map.has_line_of_sight(Coord::new(1, 2), Coord::new(10, 2)));
        assert_eq!(
            map.cover_between(Coord::new(1, 2), Coord::new(10, 2)),
            CoverKind::Half
        );
    }

    #[test]
    fn render_png_magic_bytes() {
        let map = GridMap::starter_tavern_map();
        let png = render_png(&map).expect("render");
        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        // IHDR carries the big-endian pixel dimensions at offset 16/20.
        let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        assert_eq!(w, 28 + 12 * 40);
        assert_eq!(h, 28 + 10 * 40);

        // With AoE overlays the encoding still works.
        let aoes = [
            AoeTemplate::Sphere {
                origin: Coord::new(5, 5),
                radius_ft: 15,
            },
            AoeTemplate::Cone {
                origin: Coord::new(2, 8),
                direction: Direction8::NE,
                length_ft: 20,
            },
            AoeTemplate::Line {
                from: Coord::new(1, 1),
                to: Coord::new(10, 8),
                width_ft: 5,
            },
            AoeTemplate::Cube {
                origin: Coord::new(8, 1),
                size_ft: 10,
            },
        ];
        let png2 = render_png_with_aoes(&map, &aoes).expect("render with aoes");
        assert_eq!(&png2[..8], &png[..8]);
    }

    #[test]
    fn huge_aoes_are_clamped_and_cyrillic_glyphs_render() {
        let huge = AoeTemplate::Sphere {
            origin: Coord::new(1, 1),
            radius_ft: u16::MAX,
        };
        assert_eq!(huge.affected_cells(4, 3).len(), 12);
        let huge_line = AoeTemplate::Line {
            from: Coord::new(0, 0),
            to: Coord::new(u16::MAX, u16::MAX),
            width_ft: u16::MAX,
        };
        assert_eq!(huge_line.affected_cells(4, 3).len(), 12);
        assert_ne!(glyph('Ж'), [0; 5]);
        assert_ne!(glyph('б'), [0; 5]);
        assert_eq!(glyph('ё'), glyph('Е'));

        let skinny = GridMap::new("skinny", 64, 1).expect("new allows 64x1");
        assert!(matches!(
            render_png(&skinny),
            Err(MapError::InvalidAspectRatio(..))
        ));
    }
}
