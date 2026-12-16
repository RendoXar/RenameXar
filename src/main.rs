#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod controller;
#[cfg(windows)]
mod native_dialog;

use slint::{winit_030::WinitWindowAccessor, ComponentHandle};
slint::include_modules!();

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    native_dialog::helper_mode();
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(|attrs| attrs.with_transparent(false))
        .select()?;
    let ui = MainWindow::new()?;
    let controller = controller::Controller::attach(&ui);
    let close = std::rc::Rc::downgrade(&controller);
    ui.window().on_close_requested(move || {
        if close.upgrade().is_none_or(|state| state.borrow().close_requested()) {
            slint::CloseRequestResponse::HideWindow
        } else {
            slint::CloseRequestResponse::KeepWindowShown
        }
    });
    let close = std::rc::Rc::downgrade(&controller);
    let weak = ui.as_weak();
    ui.on_window_command(move |command| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let window = ui.window();
        match command {
            0 => window.set_minimized(true),
            1 => window.set_maximized(!window.is_maximized()),
            2 => {
                if close.upgrade().is_none_or(|state| state.borrow().close_requested()) {
                    let _ = slint::quit_event_loop();
                }
            }
            3 => {
                window.with_winit_window(|w| {
                    let _ = w.drag_window();
                });
            }
            4..=11 => {
                use slint::winit_030::winit::window::ResizeDirection::*;
                let direction = [
                    North, South, West, East, NorthWest, NorthEast, SouthWest, SouthEast,
                ][(command - 4) as usize];
                if !window.is_maximized() {
                    window.with_winit_window(|w| {
                        let _ = w.drag_resize_window(direction);
                    });
                }
            }
            _ => {}
        }
    });
    ui.run()?;
    Ok(())
}
