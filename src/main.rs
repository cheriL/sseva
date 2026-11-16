mod ui;

use gpui_kit::assets;
use gpui_kit::component::{Root, TitleBar};
use gpui_kit::{
    AppContext, Bounds, KeyBinding, WindowBounds, WindowOptions, application, init, open_window,
    px, size,
};
use sseva::core::settings::Settings;

fn main() {
    application().with_assets(assets::AllAssets).run(|cx| {
        init(cx);

        cx.bind_keys([
            KeyBinding::new("cmd-r", ui::SendRequest, None),
            KeyBinding::new("ctrl-r", ui::SendRequest, None),
        ]);

        let settings = Settings::load();

        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..TitleBar::window_options()
        };

        open_window(options, cx, |window, cx| {
            ui::theme::apply_choice(settings.theme, Some(window), cx);
            let workspace = cx.new(|cx| ui::Workspace::new(settings, window, cx));
            // Root mounts the kit overlay layers (notifications, dialogs);
            // without it window.push_notification panics.
            cx.new(|cx| Root::new(workspace, window, cx))
        })
        .expect("failed to open window");
    });
}
