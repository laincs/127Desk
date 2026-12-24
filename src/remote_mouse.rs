#[cfg(not(target_os = "windows"))]
use enigo::Coordinate;
use enigo::{Axis, Button, Direction, Enigo, Mouse, Settings};

pub(crate) struct RemoteMouse {
    enigo: Enigo,
    bounds: (i32, i32, u32, u32),
    pressed: [bool; 3],
}

impl RemoteMouse {
    pub(crate) fn new(monitor_id: u32) -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return Err(
                "El control del mouse requiere una sesión X11; Wayland no está soportado".into(),
            );
        }
        let monitors = xcap::Monitor::all()
            .map_err(|error| format!("No se pudieron detectar las pantallas: {error}"))?;
        let mut selected = None;
        for monitor in monitors {
            if monitor.id().map_err(|error| error.to_string())? == monitor_id {
                selected = Some(monitor);
                break;
            }
        }
        let monitor = selected.ok_or("La pantalla seleccionada ya no está disponible")?;
        let bounds = (
            monitor.x().map_err(|error| error.to_string())?,
            monitor.y().map_err(|error| error.to_string())?,
            monitor.width().map_err(|error| error.to_string())?,
            monitor.height().map_err(|error| error.to_string())?,
        );
        if bounds.2 == 0 || bounds.3 == 0 {
            return Err("La pantalla tiene dimensiones inválidas".into());
        }
        let enigo = Enigo::new(&Settings::default())
            .map_err(|error| format!("No se pudo iniciar el control del mouse: {error}"))?;
        Ok(Self {
            enigo,
            bounds,
            pressed: [false; 3],
        })
    }

    pub(crate) fn move_to(&mut self, x: u16, y: u16) -> Result<(), String> {
        let (left, top, width, height) = self.bounds;
        let x = i64::from(left) + i64::from(x) * i64::from(width - 1) / i64::from(u16::MAX);
        let y = i64::from(top) + i64::from(y) * i64::from(height - 1) / i64::from(u16::MAX);
        let x = i32::try_from(x).map_err(|_| "Coordenada horizontal inválida")?;
        let y = i32::try_from(y).map_err(|_| "Coordenada vertical inválida")?;
        #[cfg(target_os = "windows")]
        {
            if unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos(x, y) } == 0 {
                return Err(format!(
                    "No se pudo mover el mouse: {}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(())
        }
        #[cfg(not(target_os = "windows"))]
        self.enigo
            .move_mouse(x, y, Coordinate::Abs)
            .map_err(|error| error.to_string())
    }

    pub(crate) fn button(&mut self, index: u8, pressed: bool) -> Result<(), String> {
        let button = match index {
            0 => Button::Left,
            1 => Button::Right,
            2 => Button::Middle,
            _ => return Err("Botón inválido".into()),
        };
        if self.pressed[usize::from(index)] != pressed {
            self.enigo
                .button(
                    button,
                    if pressed {
                        Direction::Press
                    } else {
                        Direction::Release
                    },
                )
                .map_err(|error| error.to_string())?;
            self.pressed[usize::from(index)] = pressed;
        }
        Ok(())
    }

    pub(crate) fn scroll(&mut self, steps: i8) -> Result<(), String> {
        self.enigo
            .scroll(i32::from(steps), Axis::Vertical)
            .map_err(|error| error.to_string())
    }
}

impl Drop for RemoteMouse {
    fn drop(&mut self) {
        for index in 0..3 {
            if self.pressed[index] {
                if let Err(error) = self.button(index as u8, false) {
                    eprintln!("No se pudo liberar un botón remoto: {error}");
                }
            }
        }
    }
}
