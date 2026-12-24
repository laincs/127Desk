#[cfg(windows)]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem},
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
};

pub(super) enum Action {
    Show,
    Disable,
    Quit,
}

pub(super) struct Tray {
    _icon: TrayIcon,
}

static ACTIONS: OnceLock<Mutex<mpsc::Receiver<Action>>> = OnceLock::new();

impl Tray {
    pub(super) fn new(ctx: &eframe::egui::Context, frame: &eframe::Frame) -> Result<Self, String> {
        Self::ensure_available()?;
        #[cfg(windows)]
        let window = match frame
            .window_handle()
            .map_err(|error| format!("No se pudo obtener la ventana: {error}"))?
            .as_raw()
        {
            RawWindowHandle::Win32(handle) => handle.hwnd.get(),
            _ => return Err("No se pudo obtener la ventana de Windows".into()),
        };
        #[cfg(not(windows))]
        let _ = frame;
        let show = MenuItem::with_id("127desk-show", "Abrir 127Desk", true, None);
        let disable = MenuItem::with_id(
            "127desk-disable",
            "Desactivar acceso desatendido",
            true,
            None,
        );
        let quit = MenuItem::with_id("127desk-quit", "Salir", true, None);
        let menu = Menu::with_items(&[&show, &disable, &quit])
            .map_err(|error| format!("No se pudo crear el menú de bandeja: {error}"))?;
        let mut pixels = Vec::with_capacity(16 * 16 * 4);
        for y in 0..16 {
            for x in 0..16 {
                let inside = (2..14).contains(&x) && (2..14).contains(&y);
                pixels.extend_from_slice(if inside {
                    &[197, 48, 53, 255]
                } else {
                    &[0, 0, 0, 0]
                });
            }
        }
        let icon = Icon::from_rgba(pixels, 16, 16)
            .map_err(|error| format!("No se pudo crear el icono: {error}"))?;
        let icon = TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip("127Desk - acceso desatendido activo")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|error| format!("No se pudo activar la bandeja del sistema: {error}"))?;
        let actions = ACTIONS.get_or_init(|| {
            let (sender, receiver) = mpsc::channel();
            let menu_sender = sender.clone();
            let menu_ctx = ctx.clone();
            MenuEvent::set_event_handler(Some(Arc::new(move |event| {
                let action = match event.id().0.as_str() {
                    "127desk-show" => Some(Action::Show),
                    "127desk-disable" => Some(Action::Disable),
                    "127desk-quit" => Some(Action::Quit),
                    _ => None,
                };
                if let Some(action) = action {
                    dispatch(
                        &menu_sender,
                        &menu_ctx,
                        action,
                        #[cfg(windows)]
                        window,
                    );
                }
            })));
            let tray_ctx = ctx.clone();
            TrayIconEvent::set_event_handler(Some(move |event| {
                if matches!(
                    event,
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } | TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    }
                ) {
                    dispatch(
                        &sender,
                        &tray_ctx,
                        Action::Show,
                        #[cfg(windows)]
                        window,
                    );
                }
            }));
            Mutex::new(receiver)
        });
        let receiver = actions
            .lock()
            .map_err(|_| "Error interno de la bandeja".to_owned())?;
        while receiver.try_recv().is_ok() {}
        Ok(Self { _icon: icon })
    }

    pub(super) fn poll(&self) -> Result<Option<Action>, String> {
        let receiver = ACTIONS
            .get()
            .ok_or("La bandeja no está inicializada")?
            .lock()
            .map_err(|_| "Error interno de la bandeja")?;
        match receiver.try_recv() {
            Ok(action) => Ok(Some(action)),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err("La bandeja dejó de responder".into()),
        }
    }

    pub(super) fn ensure_available() -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            let connection = zbus::blocking::connection::Builder::session()
                .and_then(|builder| {
                    builder
                        .method_timeout(std::time::Duration::from_secs(2))
                        .build()
                })
                .map_err(|error| format!("No se pudo conectar a la bandeja: {error}"))?;
            let proxy = zbus::blocking::Proxy::new(
                &connection,
                "org.kde.StatusNotifierWatcher",
                "/StatusNotifierWatcher",
                "org.kde.StatusNotifierWatcher",
            )
            .map_err(|error| format!("No hay bandeja del sistema: {error}"))?;
            let available: bool = proxy
                .get_property("IsStatusNotifierHostRegistered")
                .map_err(|error| format!("No hay bandeja del sistema: {error}"))?;
            if !available {
                return Err("El escritorio no tiene una bandeja del sistema disponible".into());
            }
        }

        Ok(())
    }
}

fn dispatch(
    sender: &mpsc::Sender<Action>,
    ctx: &eframe::egui::Context,
    action: Action,
    #[cfg(windows)] window: isize,
) {
    if sender.send(action).is_ok() {
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindowAsync, SW_SHOWNOACTIVATE};

            // A hidden window may not receive the redraw needed to process the action.
            if unsafe { ShowWindowAsync(window as _, SW_SHOWNOACTIVATE) } == 0 {
                eprintln!("No se pudo restaurar la ventana desde la bandeja");
            }
        }
        ctx.request_repaint();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{ptr, time::Duration};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, IsWindowVisible, PeekMessageW,
        ShowWindow, MSG, PM_REMOVE, SW_HIDE, WS_POPUP,
    };

    #[test]
    #[ignore = "requiere una sesión de escritorio de Windows"]
    fn tray_actions_restore_hidden_window_without_an_egui_update() {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let window = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                WS_POPUP,
                -32000,
                -32000,
                10,
                10,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        assert!(!window.is_null(), "No se pudo crear la ventana de prueba");
        let (sender, receiver) = mpsc::channel();
        let ctx = eframe::egui::Context::default();
        for action in [Action::Show, Action::Disable, Action::Quit] {
            unsafe { ShowWindow(window, SW_HIDE) };
            assert_eq!(unsafe { IsWindowVisible(window) }, 0);
            dispatch(&sender, &ctx, action, window as isize);
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while unsafe { IsWindowVisible(window) } == 0 && std::time::Instant::now() < deadline {
                let mut message = MSG::default();
                while unsafe { PeekMessageW(&mut message, ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
                    unsafe { DispatchMessageW(&message) };
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_ne!(unsafe { IsWindowVisible(window) }, 0);
            assert!(receiver.try_recv().is_ok());
        }
        assert_ne!(unsafe { DestroyWindow(window) }, 0);
    }
}
