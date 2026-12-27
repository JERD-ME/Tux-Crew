// Part of Tux Crew, free software under the GNU General Public License, version 3 or any later version. See the file LICENSE.
//! Small pictures from files of the system and of other programs, such as logos and the pictures of apps.

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::OnceLock;

use egui::ColorImage;
use nix::sys::prctl;
use nix::sys::resource::{Resource, setrlimit};
use nix::sys::signal::Signal;
use resvg::{tiny_skia, usvg};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

/// A drawing has any size. This is enough for every place it is shown in.
const DOTS: f32 = 256.0;
/// Of a file, in bytes, and of a picture, in dots.
const LARGEST: u64 = 8 << 20;
const WIDEST: u32 = 2048;

/// With this option the app draws one picture for itself, and nothing else.
pub const DRAW: &str = "--draw-picture";
/// What it may take for that: memory in bytes, and seconds of the processor.
const MEMORY: u64 = 1 << 30;
const SECONDS: u64 = 5;
/// The program that draws. Not set: it is done right here.
static APART: OnceLock<PathBuf> = OnceLock::new();

/// From now on another process draws. Files of other programs can bring the drawing down, or keep it going for ever, and
/// then only that process ends.
pub fn draw_apart(program: impl Into<PathBuf>) {
    APART.get_or_init(|| program.into());
}

/// What the other process does: it gets the file and gives back the picture.
pub fn draw_for_the_app() -> ExitCode {
    let drawn = || {
        prctl::set_pdeathsig(Signal::SIGKILL).ok()?;
        prctl::set_dumpable(false).ok()?; // it isn't a crash that anybody should hear about
        setrlimit(Resource::RLIMIT_AS, MEMORY, MEMORY).ok()?;
        setrlimit(Resource::RLIMIT_CPU, SECONDS, SECONDS).ok()?;
        let mut raw = vec![];
        std::io::stdin().take(LARGEST).read_to_end(&mut raw).ok()?;
        let picture = Picture::of_drawing(&raw)?;
        let mut out = std::io::stdout().lock();
        for side in [picture.wide, picture.high] {
            out.write_all(&u32::try_from(side).ok()?.to_le_bytes()).ok()?;
        }
        out.write_all(picture.dots.as_flattened()).and_then(|()| out.flush()).ok()
    };
    if drawn().is_some() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// Colours that are multiplied with how much is seen of them.
#[derive(Clone)]
pub struct Picture {
    pub wide: usize,
    pub high: usize,
    pub dots: Vec<[u8; 4]>,
}

impl Picture {
    fn of(pixmap: &tiny_skia::Pixmap) -> Picture {
        let dots = pixmap.data().chunks_exact(4).map(|d| [d[0], d[1], d[2], d[3]]).collect();
        Picture { wide: pixmap.width() as usize, high: pixmap.height() as usize, dots }
    }

    /// A drawing, or a photo with the usual endings. None: it is something else, or larger than a small picture can be.
    pub fn read(path: &Path) -> Option<Picture> {
        path.metadata().ok().filter(|m| m.is_file() && m.len() <= LARGEST)?; // a pipe would keep everybody waiting
        let raw = std::fs::read(path).ok()?;
        if let Some(rest) = raw.strip_prefix(b"\x89PNG\r\n\x1a\n") {
            let side = |at: usize| rest.get(at..at + 4).map(|n| u32::from_be_bytes([n[0], n[1], n[2], n[3]]));
            let fits = side(8).zip(side(12)).is_some_and(|(wide, high)| wide <= WIDEST && high <= WIDEST);
            return if fits { tiny_skia::Pixmap::decode_png(&raw).ok().map(|p| Picture::of(&p)) } else { None };
        }
        if raw.starts_with(&[0xff, 0xd8, 0xff]) {
            return Picture::of_photo(&raw);
        }
        if path.extension().is_none_or(|end| end != "svg") {
            return None;
        }
        match APART.get() {
            Some(program) => Picture::drawn_by(program, &raw),
            None => Picture::of_drawing(&raw),
        }
    }

    fn drawn_by(program: &Path, raw: &[u8]) -> Option<Picture> {
        let mut command = Command::new(program);
        command.arg0("tux-crew").arg(DRAW).current_dir("/").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = command.spawn().ok()?;
        // it reads everything before it writes
        let given = child.stdin.take().is_some_and(|mut to| to.write_all(raw).is_ok());
        let out = child.wait_with_output().ok().filter(|out| given && out.status.success())?.stdout;
        let side = |at: usize| Some(u32::from_le_bytes(*out.get(at..)?.first_chunk()?) as usize);
        let (wide, high) = (side(0)?, side(4)?);
        let dots: Vec<[u8; 4]> = out[8..].chunks_exact(4).map(|d| [d[0], d[1], d[2], d[3]]).collect();
        (dots.len() == wide * high).then_some(Picture { wide, high, dots })
    }

    /// None: it can't be read, or nothing would be seen, as when there is only a photo in it.
    fn of_drawing(raw: &[u8]) -> Option<Picture> {
        // it can name any file, and that isn't ours to open
        let no_files = usvg::ImageHrefResolver { resolve_string: Box::new(|_, _, _| None), ..Default::default() };
        let resolvers = usvg::Resolvers { image_href: no_files };
        let tree = usvg::Tree::from_data(raw, &usvg::Options::default(), &resolvers).ok()?;
        let scale = DOTS / tree.size().width().max(tree.size().height());
        let size = |n: f32| ((n * scale).round() as u32).max(1);
        let mut pixmap = tiny_skia::Pixmap::new(size(tree.size().width()), size(tree.size().height()))?;
        resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
        Some(Picture::of(&pixmap)).filter(|picture| picture.dots.iter().any(|dot| dot[3] > 0))
    }

    fn of_photo(raw: &[u8]) -> Option<Picture> {
        let options =
            DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA).set_max_width(WIDEST as usize).set_max_height(WIDEST as usize);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(raw), options);
        let dots = decoder.decode().ok()?;
        let (wide, high) = decoder.dimensions()?;
        let dots: Vec<[u8; 4]> = dots.chunks_exact(4).map(|d| [d[0], d[1], d[2], d[3]]).collect();
        (dots.len() == wide * high).then_some(Picture { wide, high, dots })
    }

    pub fn for_screen(&self) -> ColorImage {
        ColorImage::from_rgba_premultiplied([self.wide, self.high], self.dots.as_flattened())
    }

    /// So that it fits into a square of this size, with its own proportions.
    pub fn within(&self, side: usize) -> Picture {
        let most = self.wide.max(self.high).max(1);
        let part = |n: usize| ((n * side + most / 2) / most).max(1);
        self.scaled(part(self.wide), part(self.high))
    }

    /// Each dot is the average of what was in its place.
    pub fn scaled(&self, wide: usize, high: usize) -> Picture {
        // which dots are in the place of this one, and how much of each
        let parts = |n: usize, to: usize, from: usize| -> Vec<(usize, f32)> {
            let step = from as f32 / to as f32;
            let (start, end) = (n as f32 * step, ((n + 1) as f32 * step).min(from as f32));
            let share = |at: usize| (end.min(at as f32 + 1.0) - start.max(at as f32)).max(0.0) / step;
            (start as usize..(end.ceil() as usize).min(from)).map(|at| (at, share(at))).collect()
        };
        let across: Vec<_> = (0..wide).map(|x| parts(x, wide, self.wide)).collect();
        let mut dots = Vec::with_capacity(wide * high);
        for y in 0..high {
            let down = parts(y, high, self.high);
            for across in &across {
                let mut sum = [0.0; 4];
                for (from_y, share_y) in &down {
                    for (from_x, share_x) in across {
                        let Some(dot) = self.dots.get(from_y * self.wide + from_x) else { continue };
                        sum.iter_mut().zip(dot).for_each(|(sum, c)| *sum += f32::from(*c) * share_y * share_x);
                    }
                }
                dots.push(sum.map(|c| c.round() as u8));
            }
        }
        Picture { wide, high, dots }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 8 x 8 dots, all of them orange.
    const PHOTO: &str = include_str!("image.txt");

    #[test]
    fn pictures_of_each_kind() {
        let folder = tempfile::tempdir().unwrap();
        let put = |name: &str, data: &[u8]| {
            let path = folder.path().join(name);
            std::fs::write(&path, data).unwrap();
            path
        };
        let photo: Vec<u8> = PHOTO.split_whitespace().map(|n| u8::from_str_radix(n, 16).unwrap()).collect();
        let photo_file = put("photo.jpg", &photo);
        let photo = Picture::read(&photo_file).unwrap();
        let [red, green, blue, solid] = photo.dots[9];
        assert!((photo.wide, photo.high, solid) == (8, 8, 255) && red > 220 && (100..160).contains(&green) && blue < 40, "{:?}", photo.dots[9]);
        let mut dots = tiny_skia::Pixmap::new(3, 2).unwrap();
        dots.fill(tiny_skia::Color::WHITE);
        let picture = Picture::read(&put("without an ending", &dots.encode_png().unwrap())).unwrap();
        assert_eq!((picture.wide, picture.high, picture.for_screen().resolution()), (3, 2, [3, 2]));
        let drawing = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="5"><rect width="10" height="5"/></svg>"#;
        let drawing = Picture::read(&put("a.svg", drawing)).unwrap().within(16);
        assert_eq!((drawing.wide, drawing.high), (16, 8));
        // far too large, cut off, something else, and a folder
        let mut large = dots.encode_png().unwrap();
        large[16..20].copy_from_slice(&100_000u32.to_be_bytes());
        for (name, data) in
            [("large.png", large.as_slice()), ("cut.jpg", &[0xff, 0xd8, 0xff, 0xe0]), ("cut.png", b"\x89PNG\r\n\x1a\n"), ("x.ico", b"\0\0\x01\0")]
        {
            assert!(Picture::read(&put(name, data)).is_none(), "{name}");
        }
        assert!(Picture::read(folder.path()).is_none());
    }
}
