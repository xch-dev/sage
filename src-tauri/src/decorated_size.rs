//! Stops the main window from growing each time Sage is opened on Wayland.
//!
//! On Wayland, GTK draws the title bar and shadow inside the window's surface. The window state
//! plugin saves the size of the whole surface, but restores it as the size without them, so GTK
//! adds them again on every launch.
//!
//! Remove this when updating to a version of `tao` or the plugin that leaves the title bar and shadow
//! out of the saved size, or the window will shrink on every launch instead. See
//! <https://github.com/tauri-apps/plugins-workspace/issues/3553>.

use std::{collections::HashMap, fs};

use gtk::prelude::*;
use serde::Deserialize;
use tauri::{LogicalSize, Manager, WebviewWindow};
use tauri_plugin_window_state::AppHandleExt;

/// The part of the window state plugin's saved state that is needed here, in physical pixels.
#[derive(Deserialize)]
struct SavedSize {
    width: i32,
    height: i32,
}

/// Restores the saved size of `window` again, this time without its title bar and shadow.
///
/// This has to run on the main thread after the plugin has restored the window, which it does while
/// the window is being created.
pub fn restore(window: &WebviewWindow) -> tauri::Result<()> {
    let gtk_window = window.gtk_window()?;
    let display = gtk_window.display();

    if !display.backend().is_wayland() {
        return Ok(());
    }

    let (Some(saved), Some(surface)) = (saved_size(window), gtk_window.window()) else {
        return Ok(());
    };

    let scale_factor = gtk_window.scale_factor();
    let (width, height) = gtk_window.size();

    let (width, height) = size_without_decorations(
        (saved.width / scale_factor, saved.height / scale_factor),
        (surface.width() - width, surface.height() - height),
        largest_monitor(&display),
    );

    window.set_size(LogicalSize::new(width, height))
}

fn saved_size(window: &WebviewWindow) -> Option<SavedSize> {
    let app = window.app_handle();
    let path = app.path().app_config_dir().ok()?.join(app.filename());

    parse_saved_size(&fs::read(path).ok()?, window.label())
}

fn parse_saved_size(state: &[u8], label: &str) -> Option<SavedSize> {
    serde_json::from_slice::<HashMap<String, SavedSize>>(state)
        .ok()?
        .remove(label)
        .filter(|size| size.width > 0 && size.height > 0)
}

/// The largest width and height of any monitor.
fn largest_monitor(display: &gtk::gdk::Display) -> (i32, i32) {
    (0..display.n_monitors())
        .filter_map(|index| display.monitor(index))
        .map(|monitor| monitor.geometry())
        .map(|monitor| (monitor.width(), monitor.height()))
        .reduce(|largest, size| (largest.0.max(size.0), largest.1.max(size.1)))
        .unwrap_or((i32::MAX, i32::MAX))
}

/// The size to give a window so that its whole surface has the `saved` size.
///
/// Earlier versions may have saved a size that outgrew the monitor, so that's reduced to fit.
fn size_without_decorations(
    saved: (i32, i32),
    decorations: (i32, i32),
    monitor: (i32, i32),
) -> (i32, i32) {
    let fit = |saved: i32, decorations: i32, title_bar: i32, monitor: i32| {
        let size = saved - decorations;
        let fits = size + title_bar <= monitor;
        (if fits { size } else { monitor - decorations }).max(1)
    };

    // The shadow is as wide as it is tall, and the rest of the height is the title bar.
    let title_bar = decorations.1 - decorations.0;

    (
        fit(saved.0, decorations.0, 0, monitor.0),
        fit(saved.1, decorations.1, title_bar, monitor.1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const DECORATIONS: (i32, i32) = (52, 99);

    #[test]
    fn reopening_keeps_the_saved_size() {
        let (width, height) = size_without_decorations((1202, 802), DECORATIONS, (1920, 1080));

        // GTK adds the decorations back, and the plugin saves the result.
        assert_eq!((width + DECORATIONS.0, height + DECORATIONS.1), (1202, 802));
    }

    #[test]
    fn a_size_larger_than_the_monitor_is_reduced_to_fit() {
        assert_eq!(
            size_without_decorations((3000, 2000), DECORATIONS, (1920, 1080)),
            (1868, 981)
        );
    }

    #[test]
    fn a_window_as_large_as_the_monitor_keeps_its_size() {
        // Only the shadow, which is 52 pixels in both directions, is outside of the monitor.
        assert_eq!(
            size_without_decorations((1972, 1132), DECORATIONS, (1920, 1080)),
            (1920, 1033)
        );
    }

    #[test]
    fn reads_the_size_saved_by_the_plugin() {
        let state = br#"{
            "main": {
                "width": 1202, "height": 802, "x": 26, "y": 23, "prev_x": 0, "prev_y": 0,
                "maximized": false, "visible": true, "decorated": true, "fullscreen": false
            }
        }"#;

        let size = parse_saved_size(state, "main").unwrap();
        assert_eq!((size.width, size.height), (1202, 802));

        assert!(parse_saved_size(state, "other").is_none());
        assert!(parse_saved_size(br#"{"main":{"width":0,"height":0}}"#, "main").is_none());
        assert!(parse_saved_size(b"", "main").is_none());
    }
}
