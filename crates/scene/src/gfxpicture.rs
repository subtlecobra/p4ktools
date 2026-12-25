//! A still picture of a Flash movie of the archive (a shop brand's `.gfx` attract screen), its external pictures read and embedded.
//!
//! The movies' pictures are screen-sized and larger, and as PNG one still ran to 11 MB.  They are embedded as lossy WebP, no
//! larger than the stage shows them.

use p4k::P4k;
use p4k_formats::{gfx, gfxsvg};

/// The endings of the movie files.
pub const MOVIE_EXTENSIONS: [&str; 2] = [".gfx", ".swf"];
/// The largest movie file read.
const MAX_MOVIE_BYTES: u64 = 8 << 20;
/// The colour quality of an embedded picture, of 100: no difference shows on a screen.  Transparency is kept exactly.
const QUALITY: f32 = 90.0;
/// How hard the encoder works, 0 to 6: past this it takes much longer for a few percent.
const METHOD: i32 = 2;
/// A picture is halved while what is left of a side is at least this much of what is shown of it: the game stores its
/// pictures in sizes of powers of two, 1024 for a side of 1080.
const CLOSE_ENOUGH: f64 = 0.9;

/// Whether `path` names a movie.
pub fn is_movie(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    MOVIE_EXTENSIONS.iter().any(|e| lower.ends_with(e))
}

/// `file` as a movie in the folder of `movie` names it, `..` resolved.
fn beside(movie: &str, file: &str) -> String {
    let movie = movie.replace('\\', "/");
    let mut parts: Vec<&str> = movie.split('/').collect();
    parts.pop();
    let file = file.replace('\\', "/");
    for part in file.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

/// `rgba` with the sides named in `halve` half as long: each new pixel the mean of those it covers, colours weighted by their
/// opacity so that see-through pixels do not tint their neighbours.
fn halved(width: usize, height: usize, rgba: &[u8], halve: [bool; 2]) -> (usize, usize, Vec<u8>) {
    let [across, down] = halve.map(|h| if h { 2 } else { 1 });
    let (w, h) = (width / across, height / down);
    let count = (across * down) as u32;
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let (mut colour, mut alpha) = ([0u32; 3], 0u32);
            for dy in 0..down {
                for dx in 0..across {
                    let at = ((y * down + dy) * width + x * across + dx) * 4;
                    let a = u32::from(rgba[at + 3]);
                    for (c, sum) in colour.iter_mut().enumerate() {
                        *sum += u32::from(rgba[at + c]) * a;
                    }
                    alpha += a;
                }
            }
            out.extend(colour.map(|c| (c + alpha / 2).checked_div(alpha).unwrap_or(0) as u8));
            out.push(((alpha + count / 2) / count) as u8);
        }
    }
    (w, h, out)
}

/// `rgba` halved until more would show less detail than `shown` pixels, as WebP.
fn webp_of(
    mut width: usize,
    mut height: usize,
    mut rgba: Vec<u8>,
    shown: [usize; 2],
) -> Option<Vec<u8>> {
    loop {
        let halve = [(width, shown[0]), (height, shown[1])]
            .map(|(side, shown)| side >= 2 && (side / 2) as f64 >= shown as f64 * CLOSE_ENOUGH);
        if halve == [false, false] {
            break;
        }
        (width, height, rgba) = halved(width, height, &rgba, halve);
    }
    let mut config = webp::WebPConfig::new().ok()?;
    config.quality = QUALITY;
    config.method = METHOD;
    // full detail where one saturated colour meets another, as in the lettering of a screen
    config.use_sharp_yuv = 1;
    // full detail where one saturated colour meets another, as in the lettering of a screen
    config.use_sharp_yuv = 1;
    let encoder = webp::Encoder::from_rgba(&rgba, width as u32, height as u32);
    Some(encoder.encode_advanced(&config).ok()?.to_vec())
}

/// The still picture of the movie at `path` as SVG, its pictures read from mips at most `max` pixels a side where they have
/// them and halved to about the size they are shown at; `None` for a file that is not there,
/// is no movie or draws nothing.
pub fn movie_svg(p4k: &P4k, path: &str, max: usize) -> Option<String> {
    let extension = MOVIE_EXTENSIONS
        .into_iter()
        .find(|e| path.to_ascii_lowercase().ends_with(e))?;
    let entry = p4k.find_path(path, extension)?;
    if entry.size > MAX_MOVIE_BYTES {
        return None;
    }
    let movie = gfx::parse(&p4k.read(entry).ok()?).ok()?;
    gfxsvg::still_svg(&movie, &|file, shown| {
        let path = crate::skybox::texture_path(&beside(path, file));
        let (width, height, rgba) = crate::skybox::texture_rgba(p4k, &path, max)?;
        webp_of(width, height, rgba, shown)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_halved_picture_takes_no_colour_from_see_through_pixels() {
        let rgba = [255, 0, 0, 255, 0, 255, 0, 0];
        assert_eq!(
            halved(2, 1, &rgba, [true, false]),
            (1, 1, vec![255, 0, 0, 128])
        );
    }

    #[test]
    fn a_picture_is_encoded_as_webp() {
        let bytes = webp_of(8, 8, vec![128; 8 * 8 * 4], [4, 4]).unwrap();
        assert!(bytes.starts_with(b"RIFF"));
    }

    #[test]
    fn a_picture_is_found_from_the_movies_folder() {
        assert_eq!(beside("UI\\A/SWF/m.gfx", "../TIF/x.tif"), "UI/A/TIF/x.tif");
        assert!(is_movie("a/B.GFX"));
        assert!(!is_movie("a/b.tif"));
    }
}
