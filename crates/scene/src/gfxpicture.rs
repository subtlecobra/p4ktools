//! A still picture of a Flash movie of the archive (a shop brand's `.gfx` attract screen), its external pictures read and embedded.

use p4k::P4k;
use p4k_formats::{gfx, gfxsvg};

/// The endings of the movie files.
pub const MOVIE_EXTENSIONS: [&str; 2] = [".gfx", ".swf"];
/// The largest movie file read.
const MAX_MOVIE_BYTES: u64 = 8 << 20;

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

/// The still picture of the movie at `path` as SVG, its pictures at most `max` pixels a side; `None` for a file that is not there,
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
    gfxsvg::still_svg(&movie, &|file| {
        let path = crate::skybox::texture_path(&beside(path, file));
        crate::skybox::texture_png(p4k, &path, max)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_found_from_the_movies_folder() {
        assert_eq!(beside("UI\\A/SWF/m.gfx", "../TIF/x.tif"), "UI/A/TIF/x.tif");
        assert!(is_movie("a/B.GFX"));
        assert!(!is_movie("a/b.tif"));
    }
}
