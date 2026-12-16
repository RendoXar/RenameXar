#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use slint::{winit_030::WinitWindowAccessor, ComponentHandle, ModelRc, VecModel};
slint::include_modules!();

fn main() -> Result<(), Box<dyn std::error::Error>> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(|attrs| attrs.with_transparent(false))
        .select()?;
    let ui = MainWindow::new()?;
    ui.set_rows(ModelRc::new(VecModel::from(Vec::<FileRow>::new())));
    let weak = ui.as_weak();
    ui.on_window_command(move |command| {
        if let Some(ui) = weak.upgrade() {
            let window = ui.window();
            match command {
                0 => window.set_minimized(true),
                1 => window.set_maximized(!window.is_maximized()),
                2 => { let _ = slint::quit_event_loop(); }
                3 => { window.with_winit_window(|w| { let _ = w.drag_window(); }); }
                _ => {}
            }
        }
    });
    ui.run()?;
    Ok(())
}
