//! Artwork kept beside the media or inside it.

use std::path::{Path, PathBuf};

use lofty::file::TaggedFileExt;
use lofty::picture::PictureType;

const POSTERS: &[&str] = &["poster", "folder", "cover", "front", "default"];
const BACKDROPS: &[&str] = &["backdrop", "fanart", "background", "art"];
const IMAGES: &[&str] = &["jpg", "jpeg", "png", "webp"];

fn find(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    // Read the directory once, so upper-case names are found too.
    let files: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.filter_map(|e| Some(e.ok()?.path())).collect();
    names
        .iter()
        .find_map(|name| {
            files.iter().find(|f| {
                f.file_stem().is_some_and(|s| s.eq_ignore_ascii_case(name))
                    && IMAGES.contains(&crate::probe::extension(f).as_str())
            })
        })
        .cloned()
}

pub fn poster(dir: &Path) -> Option<PathBuf> {
    find(dir, POSTERS)
}

pub fn backdrop(dir: &Path) -> Option<PathBuf> {
    find(dir, BACKDROPS)
}

/// `Film (2010)-poster.jpg` or `Film (2010).jpg` beside `Film (2010).mkv`.
pub fn poster_for_file(file: &Path) -> Option<PathBuf> {
    let stem = file.file_stem()?.to_str()?;
    find(file.parent()?, &[&format!("{stem}-poster"), &format!("{stem}-thumb"), stem])
}

/// The front cover in a file's tags, with its MIME type.
pub fn embedded(file: &Path) -> Option<(Vec<u8>, String)> {
    let tagged = lofty::read_from_path(file).ok()?;
    let pictures: Vec<_> = tagged.tags().iter().flat_map(|t| t.pictures()).collect();
    let picture =
        pictures.iter().find(|p| p.pic_type() == PictureType::CoverFront).or_else(|| pictures.first())?;
    let mime = picture.mime_type().map_or("image/jpeg", |m| m.as_str()).to_owned();
    Some((picture.data().to_vec(), mime))
}
