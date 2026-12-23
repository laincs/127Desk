use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
};

use mdns_sd::{Receiver, ServiceDaemon, ServiceEvent, ServiceInfo};
use uuid::Uuid;

const SERVICE: &str = "_127desk._tcp.local.";
const MAX_PEERS: usize = 64;

pub struct Peer {
    pub name: String,
    pub address: SocketAddr,
}

pub struct Discovery {
    daemon: ServiceDaemon,
    receiver: Receiver<ServiceEvent>,
    advertised: Option<String>,
    peers: BTreeMap<String, Peer>,
}

fn clean_name(name: &str) -> String {
    let value: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    if value.is_empty() {
        "127Desk".to_owned()
    } else {
        value
    }
}

fn update_peers(peers: &mut BTreeMap<String, Peer>, advertised: Option<&str>, event: ServiceEvent) {
    match event {
        ServiceEvent::ServiceResolved(service) => {
            if advertised == Some(&service.fullname) {
                peers.remove(&service.fullname);
                return;
            }
            let mut addresses: Vec<_> = service
                .get_addresses_v4()
                .into_iter()
                .filter(|ip| ip.is_private())
                .collect();
            addresses.sort();
            if let Some(ip) = addresses.first().filter(|_| service.port != 0) {
                if peers.len() < MAX_PEERS || peers.contains_key(&service.fullname) {
                    let name =
                        clean_name(service.get_property_val_str("name").unwrap_or("127Desk"));
                    peers.insert(
                        service.fullname.clone(),
                        Peer {
                            name,
                            address: SocketAddr::new((*ip).into(), service.port),
                        },
                    );
                }
            } else {
                peers.remove(&service.fullname);
            }
        }
        ServiceEvent::ServiceRemoved(_, fullname) => {
            peers.remove(&fullname);
        }
        _ => {}
    }
}

impl Discovery {
    pub fn new() -> Result<Self, String> {
        let daemon = ServiceDaemon::new()
            .map_err(|e| format!("No se pudo iniciar el descubrimiento LAN: {e}"))?;
        let receiver = daemon
            .browse(SERVICE)
            .map_err(|e| format!("No se pudo buscar equipos: {e}"))?;
        Ok(Self {
            daemon,
            receiver,
            advertised: None,
            peers: BTreeMap::new(),
        })
    }

    pub fn advertise(&mut self, address: SocketAddr) -> Result<(), String> {
        self.unadvertise()?;
        if !matches!(address.ip(), IpAddr::V4(ip) if ip.is_private()) {
            return Ok(());
        }
        let hostname = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "127Desk".into());
        let hostname = clean_name(&hostname);
        let id = Uuid::new_v4().simple().to_string();
        let instance = format!("{hostname}-{}", &id[..8]);
        let dns_host = format!("desk-{id}.local.");
        let service = ServiceInfo::new(
            SERVICE,
            &instance,
            &dns_host,
            address.ip(),
            address.port(),
            &[("name", hostname.as_str())][..],
        )
        .map_err(|e| format!("No se pudo anunciar el equipo: {e}"))?;
        let fullname = service.get_fullname().to_owned();
        self.daemon
            .register(service)
            .map_err(|e| format!("No se pudo anunciar el equipo: {e}"))?;
        self.advertised = Some(fullname);
        Ok(())
    }

    pub fn unadvertise(&mut self) -> Result<(), String> {
        if let Some(fullname) = &self.advertised {
            self.daemon
                .unregister(fullname)
                .map_err(|e| format!("No se pudo retirar el anuncio LAN: {e}"))?;
            self.advertised = None;
        }
        Ok(())
    }

    pub fn poll(&mut self) -> Result<(), String> {
        for _ in 0..100 {
            let event = match self.receiver.try_recv() {
                Ok(event) => event,
                Err(error) if self.receiver.is_disconnected() => {
                    return Err(format!("Se detuvo el descubrimiento LAN: {error}"))
                }
                Err(_) => break,
            };
            update_peers(&mut self.peers, self.advertised.as_deref(), event);
        }
        Ok(())
    }

    pub fn peers(&self) -> impl Iterator<Item = &Peer> {
        self.peers.values()
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        if let Err(error) = self.unadvertise() {
            eprintln!("{error}");
        }
        if let Err(error) = self.daemon.shutdown() {
            eprintln!("No se pudo detener el descubrimiento LAN: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_untrusted_device_names() {
        assert_eq!(clean_name("equipo \n/uno"), "equipouno");
        assert_eq!(clean_name("!!!"), "127Desk");
        assert_eq!(clean_name(&"a".repeat(100)).len(), 24);
    }

    fn service(instance: &str, address: &str, port: u16) -> Box<mdns_sd::ResolvedService> {
        Box::new(
            ServiceInfo::new(
                SERVICE,
                instance,
                "test.local.",
                address,
                port,
                &[("name", "Equipo")][..],
            )
            .unwrap()
            .as_resolved_service(),
        )
    }

    #[test]
    fn discovered_peers_are_bounded_filtered_and_removed() {
        let mut peers = BTreeMap::new();
        let own = service("own", "192.168.1.1", 1234);
        update_peers(
            &mut peers,
            Some(&own.fullname),
            ServiceEvent::ServiceResolved(own.clone()),
        );
        assert!(peers.is_empty());
        update_peers(
            &mut peers,
            None,
            ServiceEvent::ServiceResolved(service("public", "8.8.8.8", 1234)),
        );
        assert!(peers.is_empty());
        update_peers(
            &mut peers,
            None,
            ServiceEvent::ServiceResolved(service("zero", "192.168.1.2", 0)),
        );
        assert!(peers.is_empty());
        for i in 0..MAX_PEERS + 1 {
            update_peers(
                &mut peers,
                None,
                ServiceEvent::ServiceResolved(service(&format!("peer{i}"), "192.168.1.2", 1234)),
            );
        }
        assert_eq!(peers.len(), MAX_PEERS);
        let key = peers.keys().next().unwrap().clone();
        update_peers(
            &mut peers,
            None,
            ServiceEvent::ServiceRemoved(SERVICE.into(), key),
        );
        assert_eq!(peers.len(), MAX_PEERS - 1);
    }
}
