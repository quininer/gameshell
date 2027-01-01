//! Icon resolution and loading, following the Icon Theme Specification:
//! $XDG_DATA_HOME/icons, $XDG_DATA_DIRS/icons, ~/.icons, /usr/share/pixmaps.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

pub const ICON_PX: u32 = 128;

const CATEGORIES: &[&str] = &[
    "apps",
    "mimetypes",
    "categories",
    "status",
    "devices",
    "actions",
    "animations",
    "filesystems",
    "intl",
    "panels",
    "placeholders",
    "legacy",
    "stock",
];
const EXTENSIONS: &[&str] = &["png", "svg"];

/// Decoded icon pixels, ready to become a `slint::Image` on the event loop.
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Locate the icon file behind an `Icon=` value, without decoding it.
pub fn resolve(icon: &str) -> Option<PathBuf> {
    if icon.is_empty() {
        return None;
    }
    if icon.starts_with('/') || icon.starts_with('~') {
        let path = expand_tilde(icon);
        return path.is_file().then_some(path);
    }
    theme_lookup(icon)
}

pub fn load(path: &Path) -> Option<Raster> {
    rasterize(path)
}

fn expand_tilde(icon: &str) -> PathBuf {
    if let Some(rest) = icon.strip_prefix("~") {
        if let Ok(home) = env::var("HOME") {
            return Path::new(&home).join(rest.trim_start_matches('/'));
        }
    }
    PathBuf::from(icon)
}

fn theme_lookup(name: &str) -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(home) = env::var("XDG_DATA_HOME") {
        roots.push(Path::new(&home).join("icons"));
    } else if let Ok(home) = env::var("HOME") {
        roots.push(Path::new(&home).join(".local/share/icons"));
    }
    let data_dirs = env::var("XDG_DATA_DIRS")
        .unwrap_or_else(|_| "/usr/local/share:/usr/share".to_owned());
    for dir in data_dirs.split(':').filter(|d| !d.is_empty()) {
        roots.push(Path::new(dir).join("icons"));
    }
    if let Ok(home) = env::var("HOME") {
        roots.push(Path::new(&home).join(".icons"));
    }

    let theme = current_theme();
    for root in roots {
        let mut visited = HashSet::new();
        let mut queue = vec![theme.clone()];
        while let Some(theme) = queue.pop() {
            if !visited.insert(theme.clone()) {
                continue;
            }
            let dir = root.join(&theme);
            if let Some(found) = search_theme(&dir, name) {
                return Some(found);
            }
            queue.extend(inherits(&dir));
        }
    }

    for ext in EXTENSIONS {
        let path = Path::new("/usr/share/pixmaps").join(format!("{name}.{ext}"));
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

/// gtk-icon-theme-name from the gtk settings, "hicolor" when unset.
fn current_theme() -> String {
    let config = env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| {
        env::var("HOME").map(|h| format!("{h}/.config")).unwrap_or_default()
    });
    for settings in ["gtk-3.0/settings.ini", "gtk-4.0/settings.ini"] {
        let path = Path::new(&config).join(settings);
        let Ok(text) = fs::read_to_string(path) else {
            continue;
        };
        for line in text.lines() {
            if let Some(value) = line.strip_prefix("gtk-icon-theme-name") {
                if let Some((_, value)) = value.split_once('=') {
                    let value = value.trim();
                    if !value.is_empty() {
                        return value.to_owned();
                    }
                }
            }
        }
    }
    "hicolor".to_owned()
}

fn inherits(theme_dir: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(theme_dir.join("index.theme")) else {
        return Vec::new();
    };
    let mut inherits = Vec::new();
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("Inherits") {
            if let Some((_, value)) = value.split_once('=') {
                inherits.extend(value.split_whitespace().map(str::to_owned));
            }
        }
    }
    inherits
}

/// Pick the icon file for `name` inside one theme directory: the smallest
/// native size that is large enough, then scalable, then the largest smaller
/// one.
fn search_theme(theme_dir: &Path, name: &str) -> Option<PathBuf> {
    let Ok(entries) = fs::read_dir(theme_dir) else {
        return None;
    };
    let mut oversized: Vec<(u32, PathBuf)> = Vec::new();
    let mut undersized: Vec<(u32, PathBuf)> = Vec::new();
    let mut scalable: Option<PathBuf> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let dir_name = entry.file_name().to_string_lossy().into_owned();
        if dir_name == "scalable" {
            scalable = Some(path);
            continue;
        }
        let Some(px) = parse_size(&dir_name) else { continue };
        if px >= ICON_PX {
            oversized.push((px, path));
        } else {
            undersized.push((px, path));
        }
    }
    oversized.sort_by_key(|(px, _)| *px);
    undersized.sort_by_key(|(px, _)| Reverse(*px));
    for (_, dir) in oversized.into_iter().chain(scalable.map(|p| (0, p))).chain(undersized) {
        if let Some(found) = find_icon(&dir, name) {
            return Some(found);
        }
    }
    None
}

/// "48x48" or "48x48@2" -> 48 (48 * 2)
fn parse_size(name: &str) -> Option<u32> {
    let (dims, scale) = match name.split_once('@') {
        Some((dims, scale)) => (dims, scale.parse::<u32>().ok()?),
        None => (name, 1),
    };
    let (w, h) = dims.split_once('x')?;
    Some(w.parse::<u32>().ok()?.max(h.parse::<u32>().ok()?) * scale)
}

fn find_icon(dir: &Path, name: &str) -> Option<PathBuf> {
    for category in CATEGORIES {
        for ext in EXTENSIONS {
            let path = dir.join(category).join(format!("{name}.{ext}"));
            if path.is_file() {
                return Some(path);
            }
        }
    }
    for ext in EXTENSIONS {
        let path = dir.join(format!("{name}.{ext}"));
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn rasterize(path: &Path) -> Option<Raster> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "svg" => svg_to_image(path),
        "png" => png_to_image(path),
        _ => None,
    }
}

fn png_to_image(path: &Path) -> Option<Raster> {
    let img = image::open(path).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w <= ICON_PX && h <= ICON_PX {
        return to_image(&img);
    }
    let scale = ICON_PX as f64 / w.max(h) as f64;
    let (tw, th) = (((w as f64 * scale) as u32).max(1), ((h as f64 * scale) as u32).max(1));
    let scaled = image::imageops::resize(&img, tw, th, image::imageops::FilterType::Lanczos3);
    to_image(&scaled)
}

fn svg_to_image(path: &Path) -> Option<Raster> {
    use resvg::{tiny_skia, usvg};
    let data = fs::read(path).ok()?;
    let tree = usvg::Tree::from_data(&data, &usvg::Options::default()).ok()?;
    // fit the svg into ICON_PX, keeping the aspect ratio
    let target = tree
        .size()
        .to_int_size()
        .scale_to(tiny_skia::IntSize::from_wh(ICON_PX, ICON_PX)?);
    let (w, h) = (target.width(), target.height());
    if w == 0 || h == 0 {
        return None;
    }
    let transform = tiny_skia::Transform::from_scale(
        w as f32 / tree.size().width(),
        h as f32 / tree.size().height(),
    );
    let mut pixmap = tiny_skia::Pixmap::new(w, h)?;
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    // tiny-skia stores premultiplied alpha, slint expects plain RGBA8
    let mut rgba = pixmap.data().to_vec();
    for pixel in rgba.chunks_exact_mut(4) {
        let alpha = pixel[3];
        if alpha != 0 && alpha != 255 {
            for channel in &mut pixel[..3] {
                *channel = (*channel as u32 * 255 / alpha as u32) as u8;
            }
        }
    }
    to_image_bytes(&rgba, w, h)
}

fn to_image(img: &image::RgbaImage) -> Option<Raster> {
    let (w, h) = img.dimensions();
    to_image_bytes(img.as_raw(), w, h)
}

fn to_image_bytes(rgba: &[u8], w: u32, h: u32) -> Option<Raster> {
    Some(Raster {
        width: w,
        height: h,
        rgba: rgba.to_vec(),
    })
}
