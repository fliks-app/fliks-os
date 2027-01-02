//! CD+G graphics: a screen of 16 colours drawn by 24-byte packets, 300 for each second of audio.

pub const WIDTH: usize = 300;
pub const HEIGHT: usize = 216;
const PACKET: usize = 24;
const PER_SECOND: f64 = 300.0;
const TILE: (usize, usize) = (6, 12);

pub struct Screen {
    data: Vec<u8>,
    pixels: Vec<u8>,
    palette: [[u8; 3]; 16],
    /// The packets applied so far.
    cursor: usize,
}

impl Screen {
    pub fn new(data: Vec<u8>) -> Self {
        Self { data, pixels: vec![0; WIDTH * HEIGHT], palette: [[0; 3]; 16], cursor: 0 }
    }

    /// Applies the packets up to this second; going back starts over. True when the screen may have changed.
    pub fn seek(&mut self, seconds: f64) -> bool {
        let end = ((seconds.max(0.0) * PER_SECOND) as usize).min(self.data.len() / PACKET);
        let back = end < self.cursor;
        if back {
            (self.cursor, self.palette) = (0, [[0; 3]; 16]);
            self.pixels.fill(0);
        }
        let mut changed = back;
        while self.cursor < end {
            changed |= self.apply(self.cursor * PACKET);
            self.cursor += 1;
        }
        changed
    }

    /// Writes the screen into `out`, four bytes a pixel.
    pub fn rgba(&self, out: &mut [u8]) {
        for (pixel, &colour) in out.as_chunks_mut::<4>().0.iter_mut().zip(&self.pixels) {
            let [r, g, b] = self.palette[usize::from(colour)];
            pixel.copy_from_slice(&[r, g, b, 255]);
        }
    }

    fn apply(&mut self, at: usize) -> bool {
        let packet: [u8; PACKET] = match self.data[at..at + PACKET].try_into() {
            Ok(packet) => packet,
            Err(_) => return false,
        };
        if packet[0] & 0x3f != 9 {
            return false;
        }
        let body = &packet[4..20];
        match packet[1] & 0x3f {
            1 => self.pixels.fill(body[0] & 0xf),
            6 => self.tile(body, false),
            38 => self.tile(body, true),
            20 => self.scroll(body, false),
            24 => self.scroll(body, true),
            30 => self.colours(body, 0),
            31 => self.colours(body, 8),
            _ => return false,
        }
        true
    }

    /// Eight colours as two bytes each, 4 bits a channel.
    fn colours(&mut self, body: &[u8], from: usize) {
        for (i, two) in body.as_chunks::<2>().0.iter().enumerate() {
            let (high, low) = (two[0] & 0x3f, two[1] & 0x3f);
            let (r, g, b) = (high >> 2, ((high & 3) << 2) | (low >> 4), low & 0xf);
            self.palette[from + i] = [r * 17, g * 17, b * 17];
        }
    }

    fn tile(&mut self, body: &[u8], xor: bool) {
        let (off, on) = (body[0] & 0xf, body[1] & 0xf);
        let (y0, x0) = (usize::from(body[2] & 0x1f) * TILE.1, usize::from(body[3] & 0x3f) * TILE.0);
        if x0 + TILE.0 > WIDTH || y0 + TILE.1 > HEIGHT {
            return;
        }
        for (y, bits) in body[4..].iter().enumerate() {
            for x in 0..TILE.0 {
                let colour = if bits >> (5 - x) & 1 == 1 { on } else { off };
                let pixel = &mut self.pixels[(y0 + y) * WIDTH + x0 + x];
                *pixel = if xor { *pixel ^ colour } else { colour };
            }
        }
    }

    /// Whole cells only, 6 px across and 12 down: the fine offsets are not drawn.
    fn scroll(&mut self, body: &[u8], around: bool) {
        let step = |byte: u8, size: usize, length: usize| match (byte >> 4) & 3 {
            1 => size,
            // Back by a cell, counted forward.
            2 => length - size,
            _ => 0,
        };
        let (dx, dy) = (step(body[1], TILE.0, WIDTH), step(body[2], TILE.1, HEIGHT));
        if dx == 0 && dy == 0 {
            return;
        }
        let (fill, source) = (body[0] & 0xf, self.pixels.clone());
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let (sx, sy) = ((x + WIDTH - dx) % WIDTH, (y + HEIGHT - dy) % HEIGHT);
                // Where the picture came from outside the screen.
                let new = (dx == TILE.0 && x < dx) || (dx > TILE.0 && x >= dx) || (dy == TILE.1 && y < dy) || (dy > TILE.1 && y >= dy);
                self.pixels[y * WIDTH + x] = if new && !around { fill } else { source[sy * WIDTH + sx] };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(instruction: u8, body: &[u8]) -> Vec<u8> {
        let mut packet = vec![9, instruction, 0, 0];
        packet.extend_from_slice(body);
        packet.resize(PACKET, 0);
        packet
    }

    fn at(screen: &Screen, x: usize, y: usize) -> u8 {
        screen.pixels[y * WIDTH + x]
    }

    #[test]
    fn packets_draw_at_their_time_and_going_back_starts_over() {
        // Colour 1 is red; a clear to 1, then a tile at column 1, row 1 whose first line is all colour 2.
        let mut data = packet(30, &[0, 0, 0b11_1100, 0]);
        data.extend(packet(1, &[1]));
        data.extend(packet(6, &[3, 2, 1, 1, 0x3f]));
        data.extend(packet(38, &[0, 2, 1, 1, 0x3f]));
        let mut screen = Screen::new(data);
        assert!(screen.seek(2.5 / 300.0));
        assert_eq!((at(&screen, 0, 0), at(&screen, 6, 12)), (1, 1), "the tile has not come");
        assert!(screen.seek(3.0 / 300.0));
        assert_eq!((at(&screen, 6, 12), at(&screen, 11, 12), at(&screen, 6, 13), at(&screen, 5, 12)), (2, 2, 3, 1));
        assert!(screen.seek(1.0));
        assert_eq!((at(&screen, 6, 12), at(&screen, 6, 13)), (0, 3), "xor of two twos, and of three with nothing");
        assert!(!screen.seek(2.0), "nothing more");
        let mut out = vec![0; WIDTH * HEIGHT * 4];
        screen.rgba(&mut out);
        assert_eq!(out[..4], [255, 0, 0, 255]);
        assert!(screen.seek(1.5 / 300.0));
        assert_eq!(at(&screen, 6, 13), 0);
    }

    #[test]
    fn a_scroll_moves_by_a_cell_and_fills_or_wraps() {
        let mut data = packet(6, &[0, 2, 0, 0, 0x3f, 0x3f, 0x3f, 0x3f, 0x3f, 0x3f, 0x3f, 0x3f, 0x3f, 0x3f, 0x3f, 0x3f]);
        // Right by a cell, filled with colour 5; then left by a cell, wrapping.
        data.extend(packet(20, &[5, 0x10, 0]));
        data.extend(packet(24, &[5, 0x20, 0]));
        data.extend(packet(20, &[5, 0x20, 0]));
        let mut screen = Screen::new(data);
        screen.seek(2.0 / 300.0);
        assert_eq!((at(&screen, 0, 0), at(&screen, 6, 0), at(&screen, 11, 0), at(&screen, 12, 0)), (5, 2, 2, 0));
        screen.seek(3.0 / 300.0);
        assert_eq!((at(&screen, 0, 0), at(&screen, 6, 0), at(&screen, WIDTH - 6, 0)), (2, 0, 5), "what left comes back");
        screen.seek(4.0 / 300.0);
        assert_eq!((at(&screen, 0, 0), at(&screen, WIDTH - 1, 0)), (0, 5));
    }
}
