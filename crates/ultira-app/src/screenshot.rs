//! Dev aid behind the `screenshot` feature: once the hub has loaded, render the window
//! offscreen to `$ULTIRA_SCREENSHOT` and quit. `$ULTIRA_SELECT` picks the project to show.

use gpui_kit::*;

#[derive(Default)]
pub struct Screenshot {
    frames_after_load: u32,
}

impl Screenshot {
    pub fn target() -> Option<String> {
        std::env::var("ULTIRA_SCREENSHOT").ok()
    }

    pub fn select() -> Option<String> {
        std::env::var("ULTIRA_SELECT").ok()
    }

    /// Call from `render`. Keeps frames coming until the UI settled, then captures.
    pub fn tick(&mut self, loaded: bool, window: &mut Window, cx: &mut App) {
        let Some(path) = Self::target() else { return };
        window.request_animation_frame();
        if !loaded {
            return;
        }
        self.frames_after_load += 1;
        if self.frames_after_load != 5 {
            return;
        }
        match window.render_to_image() {
            Ok(img) => match img.save(&path) {
                Ok(()) => eprintln!("screenshot saved to {path}"),
                Err(err) => eprintln!("screenshot save failed: {err}"),
            },
            Err(err) => eprintln!("screenshot failed: {err:#}"),
        }
        cx.quit();
    }
}
