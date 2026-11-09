mod hub;
mod scan;
#[cfg(feature = "screenshot")]
mod screenshot;

use gpui_kit::component::{Theme, TitleBar};
use gpui_kit::*;

fn main() {
    gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(move |cx| {
        gpui_kit::init(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(1180.), px(760.)), cx)),
            window_min_size: Some(size(px(760.), px(480.))),
            ..TitleBar::window_options()
        };
        gpui_kit::open_window(options, cx, |window, cx| {
            Theme::sync_system_appearance(Some(window), cx);
            window.set_window_title("Ultira");
            cx.new(|cx| hub::Hub::new(window, cx))
        })
        .expect("failed to open window");
        cx.activate(true);
    });
}
