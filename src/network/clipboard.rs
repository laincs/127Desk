use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError, TrySendError},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

use super::{emit, Event, MAX_CLIPBOARD};

pub(super) trait Backend {
    fn read(&mut self) -> Result<Option<String>, String>;
    fn write(&mut self, text: &str) -> Result<(), String>;
}

pub(super) type Factory = Arc<dyn Fn() -> Result<Box<dyn Backend>, String> + Send + Sync>;

struct SystemClipboard(arboard::Clipboard);

impl Backend for SystemClipboard {
    fn read(&mut self) -> Result<Option<String>, String> {
        match self.0.get_text() {
            Ok(text) => Ok(Some(text)),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(error) => Err(format!("No se pudo leer el portapapeles: {error}")),
        }
    }

    fn write(&mut self, text: &str) -> Result<(), String> {
        self.0
            .set_text(text.to_owned())
            .map_err(|error| format!("No se pudo escribir el portapapeles: {error}"))
    }
}

pub(super) fn system() -> Factory {
    Arc::new(|| {
        let clipboard = arboard::Clipboard::new()
            .map_err(|error| format!("No se pudo abrir el portapapeles: {error}"))?;
        Ok(Box::new(SystemClipboard(clipboard)))
    })
}

fn report_error(
    last_error: &mut Option<String>,
    error: String,
    tx: &mpsc::Sender<Event>,
    ctx: &eframe::egui::Context,
) {
    if last_error.as_ref() != Some(&error) {
        let _ = emit(tx, ctx, Event::ClipboardError(error.clone()));
        *last_error = Some(error);
    }
}

fn clear_error(
    last_error: &mut Option<String>,
    tx: &mpsc::Sender<Event>,
    ctx: &eframe::egui::Context,
) {
    if last_error.take().is_some() {
        let _ = emit(tx, ctx, Event::ClipboardAvailable(true));
    }
}

pub(super) struct ClipboardSync {
    stop: Arc<AtomicBool>,
    incoming: Arc<Mutex<Option<String>>>,
    outgoing: Receiver<String>,
}

impl ClipboardSync {
    pub(super) fn start(
        factory: Factory,
        tx: mpsc::Sender<Event>,
        ctx: eframe::egui::Context,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let incoming = Arc::new(Mutex::new(None::<String>));
        let (out_tx, outgoing) = mpsc::sync_channel(1);
        let worker_stop = stop.clone();
        let worker_incoming = incoming.clone();
        thread::spawn(move || {
            let result = (|| {
                let mut last_error = None;
                let mut clipboard = loop {
                    if worker_stop.load(Ordering::SeqCst) {
                        return Ok(());
                    }
                    match factory() {
                        Ok(clipboard) => break clipboard,
                        Err(error) => {
                            report_error(&mut last_error, error, &tx, &ctx);
                            thread::sleep(Duration::from_secs(1));
                        }
                    }
                };
                let mut previous = None;
                let mut initialized = false;
                let mut pending_remote = None;
                while !worker_stop.load(Ordering::SeqCst) {
                    let remote = worker_incoming
                        .lock()
                        .map_err(|_| "Error interno del portapapeles".to_owned())?
                        .take();
                    if remote.is_some() {
                        pending_remote = remote;
                    }
                    if let Some(text) = pending_remote.as_ref() {
                        if worker_stop.load(Ordering::SeqCst) {
                            break;
                        }
                        match clipboard.write(text) {
                            Ok(()) => {
                                previous = pending_remote.take();
                                initialized = true;
                                clear_error(&mut last_error, &tx, &ctx);
                            }
                            Err(error) => report_error(&mut last_error, error, &tx, &ctx),
                        }
                    } else {
                        match clipboard.read() {
                            Ok(value) if !initialized => {
                                previous = value;
                                initialized = true;
                                clear_error(&mut last_error, &tx, &ctx);
                            }
                            Ok(Some(text)) if previous.as_ref() != Some(&text) => {
                                if text.len() > MAX_CLIPBOARD {
                                    let error =
                                        "El texto del portapapeles supera los 64 KiB".to_owned();
                                    report_error(&mut last_error, error, &tx, &ctx);
                                    previous = Some(text);
                                } else {
                                    match out_tx.try_send(text.clone()) {
                                        Ok(()) => {
                                            previous = Some(text);
                                            clear_error(&mut last_error, &tx, &ctx);
                                        }
                                        Err(TrySendError::Full(_)) => {}
                                        Err(TrySendError::Disconnected(_)) => break,
                                    }
                                }
                            }
                            Ok(None) => {
                                previous = None;
                                clear_error(&mut last_error, &tx, &ctx);
                            }
                            Ok(Some(_)) => {
                                if previous
                                    .as_ref()
                                    .is_some_and(|text| text.len() <= MAX_CLIPBOARD)
                                {
                                    clear_error(&mut last_error, &tx, &ctx);
                                }
                            }
                            Err(error) => report_error(&mut last_error, error, &tx, &ctx),
                        }
                    }
                    thread::sleep(Duration::from_millis(200));
                }
                Ok::<_, String>(())
            })();
            if let Err(error) = result {
                let _ = emit(&tx, &ctx, Event::ClipboardError(error));
            }
        });
        Self {
            stop,
            incoming,
            outgoing,
        }
    }

    pub(super) fn receive(&self, text: String) -> Result<(), String> {
        *self
            .incoming
            .lock()
            .map_err(|_| "Error interno del portapapeles")? = Some(text);
        Ok(())
    }

    pub(super) fn outgoing(&self) -> Result<Option<String>, String> {
        match self.outgoing.try_recv() {
            Ok(text) => Ok(Some(text)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                Err("La sincronización del portapapeles se detuvo".into())
            }
        }
    }
}

impl Drop for ClipboardSync {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    #[ignore = "modifica el portapapeles; requiere una sesión X11 aislada"]
    fn system_clipboard_synchronizes_text_in_x11() {
        let mut local = arboard::Clipboard::new().unwrap();
        local.set_text("contenido inicial").unwrap();
        let (tx, _rx) = mpsc::channel();
        let sync = ClipboardSync::start(system(), tx, eframe::egui::Context::default());
        thread::sleep(Duration::from_millis(600));
        assert!(sync.outgoing().unwrap().is_none());
        local.set_text("copia local").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(text) = sync.outgoing().unwrap() {
                assert_eq!(text, "copia local");
                break;
            }
            assert!(Instant::now() < deadline, "No se detectó la copia local");
            thread::sleep(Duration::from_millis(20));
        }
        sync.receive("copia remota".into()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if local.get_text().ok().as_deref() == Some("copia remota") {
                break;
            }
            assert!(Instant::now() < deadline, "No se recibió la copia remota");
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(400));
        assert!(sync.outgoing().unwrap().is_none());
    }
}
