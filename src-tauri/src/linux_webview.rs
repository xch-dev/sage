//! Keeps the main webview the same size as the window's content area on Linux.
//!
//! Tauri's `unstable` feature, which app webviews need, gives the main webview a fixed size instead
//! of letting it fill the window. Before version 2.13, `tauri-runtime-wry` sets that size from the
//! size of the whole surface. On Wayland the surface includes the title bar and shadow that GTK
//! draws, so the page hung over the bottom and right of the window, hiding the end of the sidebar
//! and covering the edges used to resize the window.
//!
//! This can be removed once Sage uses a version with <https://github.com/tauri-apps/tauri/pull/16507>.

use gtk::prelude::*;
use tauri::{Webview, WebviewWindow};

pub fn fit_to_window(window: &WebviewWindow) -> tauri::Result<()> {
    // Otherwise every window resize would set the wrong size again.
    AsRef::<Webview>::as_ref(window).set_auto_resize(false)?;

    let window_clone = window.clone();
    window.with_webview(move |webview| match window_clone.default_vbox() {
        Ok(content_box) => match_size(&content_box, &webview.inner()),
        Err(error) => tracing::error!("failed to size the main webview: {error}"),
    })
}

/// Gives `widget` the size of `area`, now and whenever `area` changes size.
fn match_size(area: &impl IsA<gtk::Widget>, widget: &impl IsA<gtk::Widget>) {
    let resize = |widget: &gtk::Widget, area: &gtk::Allocation| {
        // GTK gives widgets a size of 1x1 until their first layout.
        if area.width() > 1 && area.height() > 1 {
            widget.set_size_request(area.width(), area.height());
        }
    };

    let widget = widget.upcast_ref::<gtk::Widget>();
    resize(widget, &area.allocation());

    let widget = widget.downgrade();
    area.connect_size_allocate(move |_, area| {
        if let Some(widget) = widget.upgrade() {
            resize(&widget, area);
        }
    });
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn run_until(condition: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            if Instant::now() > deadline {
                return false;
            }
            while gtk::events_pending() {
                gtk::main_iteration();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    /// Uses the same widgets as the main window, with a title bar drawn by GTK as on Wayland.
    #[test]
    fn webview_matches_the_content_area_below_the_title_bar() {
        if gtk::init().is_err() {
            eprintln!("skipped: this test needs a display");
            return;
        }

        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_titlebar(Some(&gtk::HeaderBar::new()));
        let overlay = gtk::Overlay::new();
        let content_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let fixed = gtk::Fixed::new();
        let webview = gtk::DrawingArea::new();
        window.add(&overlay);
        overlay.add(&content_box);
        overlay.add_overlay(&fixed);
        webview.set_size_request(752, 699);
        fixed.put(&webview, 0, 0);

        match_size(&content_box, &webview);
        window.resize(700, 600);
        window.show_all();

        for (width, height) in [(700, 600), (900, 800), (500, 400)] {
            window.resize(width, height);
            assert!(
                run_until(|| {
                    let area = content_box.allocation();
                    let size = webview.allocation();
                    window.size() == (width, height)
                        && area.width() == width
                        && (size.width(), size.height()) == (area.width(), area.height())
                }),
                "window {:?}, content area {:?}, webview {:?}",
                window.size(),
                content_box.allocation(),
                webview.allocation()
            );
        }
    }
}
