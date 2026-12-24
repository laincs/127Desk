use eframe::egui;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct MonitorInfo {
    pub(crate) id: u32,
    pub(crate) name: String,
}

pub(crate) fn monitors() -> Result<Vec<MonitorInfo>, String> {
    xcap::Monitor::all()
        .map_err(|error| format!("No se pudieron detectar las pantallas: {error}"))?
        .into_iter()
        .map(|monitor| {
            let id = monitor
                .id()
                .map_err(|error| format!("No se pudo identificar una pantalla: {error}"))?;
            let name = monitor
                .name()
                .map_err(|error| format!("No se pudo identificar una pantalla: {error}"))?;
            Ok(MonitorInfo { id, name })
        })
        .collect()
}

pub(crate) fn capture(id: u32) -> Result<egui::ColorImage, String> {
    let monitors = xcap::Monitor::all()
        .map_err(|error| format!("No se pudieron detectar las pantallas: {error}"))?;
    let mut selected = None;
    for monitor in monitors {
        let monitor_id = monitor
            .id()
            .map_err(|error| format!("No se pudo identificar una pantalla: {error}"))?;
        if monitor_id == id {
            selected = Some(monitor);
            break;
        }
    }
    let monitor = selected
        .ok_or_else(|| "La pantalla ya no está disponible. Actualiza la lista.".to_owned())?;
    let image = monitor
        .capture_image()
        .map_err(|error| format!("No se pudo capturar la pantalla: {error}"))?;
    let size = [image.width() as usize, image.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        size,
        image.as_raw(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requiere una sesión de escritorio activa"]
    fn captures_a_real_monitor() {
        let monitors = monitors().expect("debe poder enumerar pantallas");
        assert!(!monitors.is_empty(), "se necesita al menos una pantalla");
        let image = capture(monitors[0].id).expect("debe poder capturar la pantalla");
        assert!(image.size[0] > 0 && image.size[1] > 0);
        let unavailable = (0..=u32::MAX)
            .find(|id| monitors.iter().all(|monitor| monitor.id != *id))
            .expect("debe haber un identificador de pantalla no utilizado");
        assert!(capture(unavailable).is_err());
    }
}
