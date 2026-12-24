use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpListener},
    path::{Path, PathBuf},
};

use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Config {
    pub address: SocketAddrV4,
    pub monitor_name: String,
    pub download_dir: PathBuf,
    pub certificate: Vec<u8>,
    pub private_key: Vec<u8>,
    pub token: Uuid,
    password_hash: String,
}

impl Config {
    pub(crate) fn create(
        ip: Ipv4Addr,
        monitor_name: String,
        download_dir: PathBuf,
        password: &str,
    ) -> Result<Self, String> {
        if password.len() < 12 || password.len() > 256 {
            return Err("La contraseña debe tener entre 12 y 256 bytes".into());
        }
        if !download_dir.is_dir() {
            return Err("Selecciona una carpeta válida para recibir archivos".into());
        }
        let listener = TcpListener::bind((ip, 0))
            .map_err(|error| format!("No se pudo reservar el puerto: {error}"))?;
        let address = match listener.local_addr().map_err(|error| error.to_string())? {
            std::net::SocketAddr::V4(address) => address,
            _ => return Err("Se necesita una dirección IPv4".into()),
        };
        let cert = rcgen::generate_simple_self_signed(vec!["127desk.local".into()])
            .map_err(|error| format!("No se pudo generar la identidad: {error}"))?;
        let salt = SaltString::generate(&mut OsRng);
        let password_hash = Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map_err(|error| format!("No se pudo proteger la contraseña: {error}"))?
            .to_string();
        Ok(Self {
            address,
            monitor_name,
            download_dir,
            certificate: cert.cert.der().to_vec(),
            private_key: cert.key_pair.serialize_der(),
            token: Uuid::new_v4(),
            password_hash,
        })
    }

    pub(crate) fn verify_password(&self, password: &[u8]) -> Result<bool, String> {
        let hash = PasswordHash::new(&self.password_hash)
            .map_err(|error| format!("Contraseña configurada inválida: {error}"))?;
        match Argon2::default().verify_password(password, &hash) {
            Ok(()) => Ok(true),
            Err(argon2::password_hash::Error::Password) => Ok(false),
            Err(error) => Err(format!("No se pudo verificar la contraseña: {error}")),
        }
    }
}

impl Drop for Config {
    fn drop(&mut self) {
        self.private_key.zeroize();
    }
}

pub(crate) fn config_path() -> Result<PathBuf, String> {
    directories::ProjectDirs::from("", "", "127Desk")
        .map(|dirs| dirs.config_dir().join("unattended.json"))
        .ok_or_else(|| "No se encontró la carpeta de configuración del usuario".into())
}

pub(crate) fn check_desktop() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return Err(
            "El acceso desatendido requiere una sesión X11; Wayland no está soportado".into(),
        );
    }
    Ok(())
}

pub(crate) fn load(path: &Path) -> Result<Option<Config>, String> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("No se pudo leer la configuración: {error}")),
    };
    let mut data = Zeroizing::new(Vec::new());
    file.take(64 * 1024 + 1)
        .read_to_end(&mut data)
        .map_err(|error| format!("No se pudo leer la configuración: {error}"))?;
    if data.len() > 64 * 1024 {
        return Err("Configuración de acceso desatendido demasiado grande".into());
    }
    #[cfg(windows)]
    let data = Zeroizing::new(
        windows_dpapi::decrypt_data(&data, windows_dpapi::Scope::User, None)
            .map_err(|error| format!("No se pudo descifrar la configuración: {error}"))?,
    );
    let config: Config = serde_json::from_slice(&data)
        .map_err(|error| format!("Configuración de acceso desatendido inválida: {error}"))?;
    PasswordHash::new(&config.password_hash)
        .map_err(|error| format!("Contraseña configurada inválida: {error}"))?;
    if config.address.port() == 0 || config.certificate.is_empty() || config.private_key.is_empty()
    {
        return Err("La identidad persistente está incompleta".into());
    }
    Ok(Some(config))
}

pub(crate) fn save(path: &Path, config: &Config) -> Result<(), String> {
    let dir = path.parent().ok_or("Ruta de configuración inválida")?;
    fs::create_dir_all(dir)
        .map_err(|error| format!("No se pudo crear la configuración: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("No se pudo proteger la configuración: {error}"))?;
    }
    let data = Zeroizing::new(
        serde_json::to_vec(config)
            .map_err(|error| format!("No se pudo guardar la configuración: {error}"))?,
    );
    #[cfg(windows)]
    let data = Zeroizing::new(
        windows_dpapi::encrypt_data(&data, windows_dpapi::Scope::User, None)
            .map_err(|error| format!("No se pudo proteger la configuración: {error}"))?,
    );
    let temporary = dir.join(format!(".unattended-{}.tmp", Uuid::new_v4()));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(&data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() && temporary.exists() {
        if let Err(error) = fs::remove_file(&temporary) {
            eprintln!("No se pudo eliminar la configuración temporal: {error}");
        }
    }
    result.map_err(|error| format!("No se pudo guardar la configuración: {error}"))
}

pub(crate) fn remove(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "No se pudo desactivar el acceso desatendido: {error}"
        )),
    }
}

pub(crate) fn autostart() -> Result<auto_launch::AutoLaunch, String> {
    let executable = std::env::current_exe()
        .map_err(|error| format!("No se encontró el ejecutable: {error}"))?;
    let executable = executable.to_str().ok_or("Ruta del ejecutable inválida")?;
    auto_launch::AutoLaunchBuilder::new()
        .set_app_name("127Desk")
        .set_app_path(executable)
        .set_windows_enable_mode(auto_launch::WindowsEnableMode::CurrentUser)
        .set_args(&["--tray"])
        .build()
        .map_err(|error| format!("No se pudo configurar el inicio automático: {error}"))
}

pub(crate) fn autostart_enabled() -> Result<bool, String> {
    #[cfg(windows)]
    {
        let value = windows_registry::CURRENT_USER
            .open(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run")
            .and_then(|key| key.get_string("127Desk"));
        return match value {
            Ok(_) => Ok(true),
            Err(error) if error.code().0 == 0x80070002_u32 as i32 => Ok(false),
            Err(error) => Err(format!(
                "No se pudo consultar el inicio automático: {error}"
            )),
        };
    }
    #[cfg(not(windows))]
    autostart()?
        .is_enabled()
        .map_err(|error| format!("No se pudo consultar el inicio automático: {error}"))
}

pub(crate) fn set_autostart(enabled: bool) -> Result<(), String> {
    if enabled {
        return autostart()?
            .enable()
            .map_err(|error| format!("No se pudo activar el inicio automático: {error}"));
    }
    #[cfg(windows)]
    {
        let result = windows_registry::CURRENT_USER
            .options()
            .write()
            .open(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run")
            .and_then(|key| key.remove_value("127Desk"));
        return match result {
            Ok(()) => Ok(()),
            Err(error) if error.code().0 == 0x80070002_u32 as i32 => Ok(()),
            Err(error) => Err(format!(
                "No se pudo desactivar el inicio automático: {error}"
            )),
        };
    }
    #[cfg(not(windows))]
    autostart()?
        .disable()
        .map_err(|error| format!("No se pudo desactivar el inicio automático: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trip_preserves_identity_and_verifies_password() {
        let root = std::env::temp_dir().join(format!("127desk-test-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let path = root.join("config").join("unattended.json");
        let password = "password de prueba segura";
        let config =
            Config::create(Ipv4Addr::LOCALHOST, "test".into(), root.clone(), password).unwrap();
        save(&path, &config).unwrap();
        let saved = fs::read(&path).unwrap();
        assert!(!saved
            .windows(password.len())
            .any(|part| part == password.as_bytes()));
        let loaded = load(&path).unwrap().unwrap();
        assert_eq!(loaded.address, config.address);
        assert_eq!(loaded.certificate, config.certificate);
        assert_eq!(loaded.token, config.token);
        assert!(loaded.verify_password(password.as_bytes()).unwrap());
        assert!(!loaded
            .verify_password("contraseña incorrecta".as_bytes())
            .unwrap());
        remove(&path).unwrap();
        assert!(load(&path).unwrap().is_none());
        fs::remove_dir(path.parent().unwrap()).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
