//! Sending pages with the kitty graphics protocol.
//!
//! ratatui-image puts the whole image, as text, in a screen cell. ratatui keeps two screens
//! and ratatui-image its own copy, so a page on screen took some 30 MB, and a page once sent
//! stayed in the terminal's memory too. Here a page goes straight to the terminal a few KB at
//! a time and is dropped, and the terminal is told to drop the one it replaces. ratatui-image
//! still draws the placeholder cells that say where the page goes.

use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, BufWriter, Write};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use image::DynamicImage;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::widgets::Widget;
use ratatui_image::Image;
use ratatui_image::picker::cap_parser::Parser;
use ratatui_image::protocol::Protocol;
use ratatui_image::protocol::kitty::Kitty;

use super::page::Scaled;

/// The most base64 text the protocol allows in one escape sequence.
const CHUNK_TEXT: usize = 4096;
const CHUNK: usize = CHUNK_TEXT / 4 * 3;

/// A page scaled for the screen, not sent yet.
pub struct Upload {
    pub id: u32,
    page: Scaled,
    tmux: bool,
}

impl Upload {
    pub fn new(page: Scaled, tmux: bool) -> Upload {
        Upload {
            // Other programs may have images in this terminal, so ids are picked at random.
            id: (RandomState::new().build_hasher().finish() as u32).max(1),
            page,
            tmux,
        }
    }

    /// What draws the page once it's sent.
    pub fn placeholders(&self) -> anyhow::Result<Protocol> {
        let pixel = DynamicImage::new_rgba8(1, 1);
        let kitty = Kitty::new(pixel, self.page.size, self.id, self.tmux, false, false)?;
        let protocol = Protocol::Kitty(kitty);
        // The first render also sends that one pixel, which must not replace the page.
        let area = Rect::from((Position::ORIGIN, self.page.size));
        Image::new(&protocol).render(area, &mut Buffer::empty(area));
        Ok(protocol)
    }

    /// Sends the page, without showing it yet.
    pub fn send(self, out: &mut impl Write) -> io::Result<()> {
        let mut out = BufWriter::with_capacity(64 << 10, out);
        let (start, escape, end) = Parser::tmux_start_escape_end(self.tmux);
        let (width, height) = (self.page.width as usize, self.page.height as usize);
        let mut left = width * height * 4;
        let mut pending: Vec<u8> = Vec::with_capacity(CHUNK + width * 4);
        let mut text = String::with_capacity(CHUNK_TEXT);
        let mut first = true;
        for y in 0..height {
            self.page.push_row(y, &mut pending);
            let last_row = y + 1 == height;
            let mut sent = 0;
            while pending.len() - sent >= CHUNK || (last_row && sent < pending.len()) {
                let chunk = &pending[sent..pending.len().min(sent + CHUNK)];
                sent += chunk.len();
                left -= chunk.len();
                text.clear();
                STANDARD.encode_string(chunk, &mut text);
                write!(out, "{start}{escape}_Gq=2,")?;
                if first {
                    let cells = self.page.size;
                    write!(out, "i={},a=T,U=1,f=32,t=d,s={width},v={height},", self.id)?;
                    // iTerm2 draws nothing without the size in cells.
                    write!(out, "c={},r={},", cells.width, cells.height)?;
                    first = false;
                }
                write!(out, "m={};{text}{escape}\\{end}", u8::from(left > 0))?;
            }
            pending.drain(..sent);
        }
        out.flush()
    }
}

/// Has the terminal drop image `id` and its memory.
pub fn delete(id: u32, tmux: bool, out: &mut impl Write) -> io::Result<()> {
    let (start, escape, end) = Parser::tmux_start_escape_end(tmux);
    write!(out, "{start}{escape}_Gq=2,a=d,d=I,i={id}{escape}\\{end}")?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use image::{Rgb, RgbImage};
    use ratatui::layout::Size;
    use ratatui_image::FontSize;

    use super::*;

    /// 97 px wide scaled to 145, so with a rim up to 150; colours differ everywhere.
    fn page() -> Scaled {
        let image = RgbImage::from_fn(97, 120, |x, y| Rgb([x as u8, y as u8, (x * y) as u8]));
        Scaled::new(image.into(), FontSize::new(10, 20), Size::new(40, 9)).unwrap()
    }

    /// The control keys and payload of each sequence in `sent`.
    fn sequences<'a>(sent: &'a str, start: &str, end: &str) -> Vec<(&'a str, &'a str)> {
        sent.split_terminator(end)
            .map(|s| s.strip_prefix(start).expect("starts a sequence"))
            .map(|s| s.split_once(';').unwrap_or((s, "")))
            .collect()
    }

    fn sent(tmux: bool) -> String {
        let mut out = Vec::new();
        let upload = Upload {
            id: 7,
            ..Upload::new(page(), tmux)
        };
        upload.send(&mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_page_is_sent_whole_in_small_chunks() {
        let sent = sent(false);
        let chunks = sequences(&sent, "\x1b_G", "\x1b\\");
        assert_eq!(
            chunks[0].0,
            "q=2,i=7,a=T,U=1,f=32,t=d,s=150,v=180,c=15,r=9,m=1"
        );
        let (last, rest) = chunks.split_last().unwrap();
        assert_eq!(last.0, "q=2,m=0");
        assert!(rest[1..].iter().all(|c| c.0 == "q=2,m=1"));
        assert!(rest.iter().all(|c| c.1.len() == CHUNK_TEXT));

        let pixels: Vec<u8> = chunks
            .iter()
            .flat_map(|c| STANDARD.decode(c.1).unwrap())
            .collect();
        assert_eq!(pixels, page().into_image().into_rgba8().into_raw());
    }

    #[test]
    fn in_tmux_every_chunk_is_passed_through() {
        let (plain, tmux) = (sent(false), sent(true));
        assert_eq!(
            sequences(&tmux, "\x1bPtmux;\x1b\x1b_G", "\x1b\x1b\\\x1b\\"),
            sequences(&plain, "\x1b_G", "\x1b\\"),
        );
    }

    #[test]
    fn placeholders_name_the_page_and_hold_no_image() {
        let upload = Upload::new(page(), false);
        let area = Rect::from((Position::ORIGIN, upload.page.size));
        let mut buf = Buffer::empty(area);
        Image::new(&upload.placeholders().unwrap()).render(area, &mut buf);
        for cell in buf.content() {
            assert!(cell.symbol().starts_with('\u{10EEEE}'), "{cell:?}");
        }
        let [_, r, g, b] = upload.id.to_be_bytes();
        assert_eq!(buf[(0, 0)].fg, ratatui::style::Color::Rgb(r, g, b));
    }

    #[test]
    fn a_page_is_deleted_by_its_id() {
        let mut out = Vec::new();
        delete(7, false, &mut out).unwrap();
        assert_eq!(out, b"\x1b_Gq=2,a=d,d=I,i=7\x1b\\");
    }
}
