//! Real application icons: on macOS the bundle's `.icns` is converted once to a small PNG with the
//! built-in `sips` tool and cached under the user cache directory.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Ide;

const SIZE: &str = "64";

pub fn png(ide: &Ide) -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let cache = dirs::cache_dir()?.join("ultira/icons");
    let out = cache.join(format!("{}.png", ide.id));
    let source = bundle_icon(&ide.app_path)?;
    // Reuse the cached PNG unless the app (and so maybe its icon) changed since.
    let fresh = match (std::fs::metadata(&out).and_then(|m| m.modified()), std::fs::metadata(&source).and_then(|m| m.modified())) {
        (Ok(cached), Ok(icon)) => cached >= icon,
        _ => false,
    };
    if !fresh {
        std::fs::create_dir_all(&cache).ok()?;
        let ok = Command::new("sips")
            .args(["-s", "format", "png", "-Z", SIZE])
            .arg(&source)
            .arg("--out")
            .arg(&out)
            .output()
            .ok()?
            .status
            .success();
        if !ok {
            return None;
        }
    }
    out.exists().then_some(out)
}

/// `Contents/Resources/<CFBundleIconFile>.icns` of an app bundle.
fn bundle_icon(app: &Path) -> Option<PathBuf> {
    let plist = app.join("Contents/Info.plist");
    let out = Command::new("plutil").args(["-extract", "CFBundleIconFile", "raw", "-o", "-"]).arg(&plist).output().ok()?;
    let name = String::from_utf8(out.stdout).ok()?.trim().to_string();
    let resources = app.join("Contents/Resources");
    [resources.join(&name), resources.join(format!("{name}.icns"))].into_iter().find(|p| p.is_file()).or_else(|| {
        // Some bundles only declare an asset-catalog icon; take the first .icns as a fallback.
        std::fs::read_dir(&resources).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "icns"))
    })
}
