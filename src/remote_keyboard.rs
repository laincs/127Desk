use enigo::{Direction, Enigo, Key, Keyboard, Settings};

pub(crate) struct RemoteKeyboard {
    enigo: Enigo,
    held: Vec<Key>,
}

impl RemoteKeyboard {
    pub(crate) fn new() -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return Err("El teclado remoto requiere X11; Wayland no está soportado".into());
        }
        let enigo = Enigo::new(&Settings::default())
            .map_err(|error| format!("No se pudo iniciar el teclado remoto: {error}"))?;
        Ok(Self {
            enigo,
            held: Vec::new(),
        })
    }

    pub(crate) fn text(&mut self, text: &str) -> Result<(), String> {
        self.enigo.text(text).map_err(|error| error.to_string())
    }

    pub(crate) fn key(&mut self, key: Key, pressed: bool) -> Result<(), String> {
        if pressed {
            self.enigo
                .key(key, Direction::Press)
                .map_err(|error| error.to_string())?;
            if !self.held.contains(&key) {
                self.held.push(key);
            }
        } else if let Some(index) = self.held.iter().position(|held| *held == key) {
            self.enigo
                .key(key, Direction::Release)
                .map_err(|error| error.to_string())?;
            self.held.remove(index);
        }
        Ok(())
    }

    pub(crate) fn modifiers(&mut self, flags: u8) -> Result<(), String> {
        for (bit, key) in [(1, Key::Control), (2, Key::Alt), (4, Key::Shift)] {
            let pressed = flags & bit != 0;
            if self.held.contains(&key) != pressed {
                self.key(key, pressed)?;
            }
        }
        Ok(())
    }

    pub(crate) fn release_all(&mut self) -> Result<(), String> {
        while let Some(key) = self.held.last().copied() {
            self.key(key, false)?;
        }
        Ok(())
    }
}

impl Drop for RemoteKeyboard {
    fn drop(&mut self) {
        if let Err(error) = self.release_all() {
            eprintln!("No se pudieron liberar las teclas remotas: {error}");
        }
    }
}

pub(crate) fn map_key(key: eframe::egui::Key) -> Option<Key> {
    use eframe::egui::Key as E;
    Some(match key {
        E::ArrowDown => Key::DownArrow,
        E::ArrowLeft => Key::LeftArrow,
        E::ArrowRight => Key::RightArrow,
        E::ArrowUp => Key::UpArrow,
        E::Escape => Key::Escape,
        E::Tab => Key::Tab,
        E::Backspace => Key::Backspace,
        E::Enter => Key::Return,
        E::Insert => Key::Insert,
        E::Delete => Key::Delete,
        E::Home => Key::Home,
        E::End => Key::End,
        E::PageUp => Key::PageUp,
        E::PageDown => Key::PageDown,
        E::F1 => Key::F1,
        E::F2 => Key::F2,
        E::F3 => Key::F3,
        E::F4 => Key::F4,
        E::F5 => Key::F5,
        E::F6 => Key::F6,
        E::F7 => Key::F7,
        E::F8 => Key::F8,
        E::F9 => Key::F9,
        E::F10 => Key::F10,
        E::F11 => Key::F11,
        E::F12 => Key::F12,
        E::Space => Key::Space,
        E::A => letter('a'),
        E::B => letter('b'),
        E::C => letter('c'),
        E::D => letter('d'),
        E::E => letter('e'),
        E::F => letter('f'),
        E::G => letter('g'),
        E::H => letter('h'),
        E::I => letter('i'),
        E::J => letter('j'),
        E::K => letter('k'),
        E::L => letter('l'),
        E::M => letter('m'),
        E::N => letter('n'),
        E::O => letter('o'),
        E::P => letter('p'),
        E::Q => letter('q'),
        E::R => letter('r'),
        E::S => letter('s'),
        E::T => letter('t'),
        E::U => letter('u'),
        E::V => letter('v'),
        E::W => letter('w'),
        E::X => letter('x'),
        E::Y => letter('y'),
        E::Z => letter('z'),
        _ => return None,
    })
}

#[cfg(not(target_os = "windows"))]
fn letter(c: char) -> Key {
    Key::Unicode(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_keys_round_trip_through_protocol_names() {
        for key in eframe::egui::Key::ALL {
            if map_key(*key).is_some() {
                assert_eq!(eframe::egui::Key::from_name(key.name()), Some(*key));
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn letter(c: char) -> Key {
    match c {
        'a' => Key::A,
        'b' => Key::B,
        'c' => Key::C,
        'd' => Key::D,
        'e' => Key::E,
        'f' => Key::F,
        'g' => Key::G,
        'h' => Key::H,
        'i' => Key::I,
        'j' => Key::J,
        'k' => Key::K,
        'l' => Key::L,
        'm' => Key::M,
        'n' => Key::N,
        'o' => Key::O,
        'p' => Key::P,
        'q' => Key::Q,
        'r' => Key::R,
        's' => Key::S,
        't' => Key::T,
        'u' => Key::U,
        'v' => Key::V,
        'w' => Key::W,
        'x' => Key::X,
        'y' => Key::Y,
        'z' => Key::Z,
        _ => unreachable!("letra validada"),
    }
}
