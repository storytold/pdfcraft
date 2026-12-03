//! Browse the standard DNS-SD scanner and printer services (RFC 6762 and RFC 6763).
//! Only a user selecting a device can start a connection to its scan service.

mod dns;
#[cfg(test)]
mod tests;
mod transport;

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use url::Url;

use dns::{A, AAAA, Data, PTR, Record, SRV, TXT};

const SERVICES: [&str; 4] = ["_uscan._tcp.local", "_uscans._tcp.local", "_ipp._tcp.local", "_ipps._tcp.local"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub model: String,
    pub printer: bool,
    pub addresses: Vec<String>,
    pub windows_id: Option<String>,
    #[cfg(target_os = "linux")]
    pub sane_id: Option<String>,
}

impl Device {
    pub fn can_scan(&self) -> bool {
        self.installed_id().is_some() || !self.addresses.is_empty()
    }

    pub fn installed_id(&self) -> Option<&str> {
        #[cfg(target_os = "linux")]
        if let Some(id) = self.sane_id.as_deref() {
            return Some(id);
        }
        self.windows_id.as_deref()
    }
}

#[derive(Default)]
struct Service {
    instance: String,
    kind: String,
    target: Option<(String, u16)>,
    txt: Option<BTreeMap<String, String>>,
}

#[derive(Default)]
struct Catalog {
    services: BTreeMap<String, Service>,
    hosts: BTreeMap<String, BTreeSet<IpAddr>>,
}

fn kind(name: &str) -> Option<&'static str> {
    SERVICES.into_iter().find(|service| name.eq_ignore_ascii_case(service))
}

fn instance(fullname: &str, service: &str) -> Option<String> {
    let size = fullname.len().checked_sub(service.len() + 1)?;
    let (first, tail) = fullname.split_at_checked(size)?;
    (tail.starts_with('.') && tail[1..].eq_ignore_ascii_case(service) && !first.is_empty()).then(|| {
        let mut name = String::new();
        let mut chars = first.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(next) = chars.next() {
                    name.push(next);
                }
            } else {
                name.push(c);
            }
        }
        name
    })
}

impl Catalog {
    fn update(&mut self, record: Record) {
        let owner = record.name.to_ascii_lowercase();
        match record.data {
            Data::Pointer(full) => {
                let Some(ty) = kind(&owner) else { return };
                let Some(display) = instance(&full, ty) else { return };
                let key = full.to_ascii_lowercase();
                if record.expired {
                    self.services.remove(&key);
                    return;
                }
                if self.services.len() < 256 || self.services.contains_key(&key) {
                    let service = self.services.entry(key).or_default();
                    service.instance = display;
                    service.kind = ty.into();
                }
            }
            Data::Address(ip) => {
                if !owner.ends_with(".local") || !(self.hosts.len() < 512 || self.hosts.contains_key(&owner)) {
                    return;
                }
                let ips = self.hosts.entry(owner).or_default();
                if record.expired {
                    ips.remove(&ip);
                } else if ips.len() < 16 {
                    ips.insert(ip);
                }
            }
            other => {
                if !SERVICES.iter().any(|ty| instance(&owner, ty).is_some()) || (self.services.len() >= 256 && !self.services.contains_key(&owner)) {
                    return;
                }
                let service = self.services.entry(owner).or_default();
                match other {
                    Data::Service { host, port } => {
                        service.target =
                            (!record.expired && port > 0 && host.to_ascii_lowercase().ends_with(".local")).then(|| (host.to_ascii_lowercase(), port))
                    }
                    Data::Text(txt) => service.txt = (!record.expired).then_some(txt),
                    _ => {}
                }
            }
        }
    }

    fn missing(&self) -> Vec<(String, u16)> {
        let mut needed = BTreeSet::new();
        for (name, svc) in &self.services {
            if svc.instance.is_empty() {
                continue;
            }
            if let Some((host, _)) = &svc.target {
                if self.hosts.get(host).is_none_or(BTreeSet::is_empty) {
                    needed.insert((host.clone(), A));
                    needed.insert((host.clone(), AAAA));
                }
            } else {
                needed.insert((name.clone(), SRV));
            }
            if svc.txt.is_none() {
                needed.insert((name.clone(), TXT));
            }
        }
        needed.into_iter().take(64).collect()
    }

    fn devices(&self) -> Vec<Device> {
        struct Group {
            host: String,
            instance: String,
            uuid: String,
            device: Device,
        }
        let mut groups: Vec<Group> = Vec::new();
        for service in self.services.values() {
            let Some((host, port)) = &service.target else { continue };
            if service.instance.is_empty() {
                continue;
            }
            let txt = |key: &str| service.txt.as_ref().and_then(|t| t.get(key)).map(String::as_str).unwrap_or("");
            let uuid = txt("uuid").trim().to_ascii_lowercase();
            let printer = matches!(service.kind.as_str(), "_ipp._tcp.local" | "_ipps._tcp.local");
            let mut addresses = Vec::new();
            if !printer || txt("scan").eq_ignore_ascii_case("T") {
                let secure = service.kind == "_uscans._tcp.local";
                let scheme = if secure { "https" } else { "http" };
                let resource = if printer || txt("rs").trim_matches('/').is_empty() { "eSCL" } else { txt("rs").trim_matches('/') };
                let port = if printer { 80 } else { *port };
                let mut names = Vec::new();
                if secure {
                    names.push(host.clone());
                }
                if let Some(ips) = self.hosts.get(host) {
                    for ip in ips {
                        match ip {
                            IpAddr::V4(v) if v.is_private() || v.is_link_local() || v.is_loopback() => names.push(v.to_string()),
                            IpAddr::V6(v) if v.is_unique_local() || v.is_loopback() => names.push(format!("[{v}]")),
                            _ => {}
                        }
                    }
                }
                if !secure {
                    names.push(host.clone());
                }
                for name in names {
                    if let Ok(mut url) = Url::parse(&format!("{scheme}://{name}:{port}/")) {
                        url.set_path(resource);
                        addresses.push(url.to_string());
                    }
                }
            }
            let model = txt("ty").trim().to_owned();
            let group = groups.iter().position(|g| {
                if !g.uuid.is_empty() && !uuid.is_empty() {
                    g.uuid == uuid
                } else {
                    g.host == *host && g.instance.eq_ignore_ascii_case(&service.instance)
                }
            });
            if let Some(index) = group {
                let g = &mut groups[index];
                if g.uuid.is_empty() {
                    g.uuid = uuid;
                }
                if g.device.model.is_empty() {
                    g.device.model = model;
                }
                g.device.printer |= printer;
                // The advertised scanner path and port take priority over a print service's hint.
                if printer {
                    g.device.addresses.extend(addresses);
                } else {
                    addresses.append(&mut g.device.addresses);
                    g.device.addresses = addresses;
                }
                let mut seen = BTreeSet::new();
                g.device.addresses.retain(|v| seen.insert(v.clone()));
            } else {
                let id = format!("{}@{}", service.instance.to_lowercase(), host);
                groups.push(Group {
                    host: host.clone(),
                    instance: service.instance.clone(),
                    uuid,
                    device: Device {
                        id,
                        name: service.instance.clone(),
                        model,
                        printer,
                        addresses,
                        windows_id: None,
                        #[cfg(target_os = "linux")]
                        sane_id: None,
                    },
                });
            }
        }
        groups.into_iter().map(|g| g.device).collect()
    }
}

/// Combine the print spooler's queue names with physical devices that advertise printing or scanning.
pub fn with_printers(devices: Vec<Device>, printers: &[String]) -> Vec<Device> {
    with_installed(devices, printers, &[])
}

fn comparable(name: &str) -> String {
    let name = name.trim().to_lowercase();
    name.strip_suffix(" series").unwrap_or(&name).to_owned()
}

/// Match by name only when both inventories identify exactly one device with that name.
pub fn with_installed(devices: Vec<Device>, printers: &[String], scanners: &[(String, String)]) -> Vec<Device> {
    merge_installed(devices, printers, scanners, |d, id| {
        d.id = format!("wia:{id}");
        d.windows_id = Some(id.into());
    })
}

#[cfg(target_os = "linux")]
pub fn with_sane(devices: Vec<Device>, printers: &[String], scanners: &[(String, String)]) -> Vec<Device> {
    merge_installed(devices, printers, scanners, |d, id| {
        d.id = format!("sane:{id}");
        d.sane_id = Some(id.into());
    })
}

fn merge_installed(mut devices: Vec<Device>, printers: &[String], scanners: &[(String, String)], assign: impl Fn(&mut Device, &str)) -> Vec<Device> {
    let matches = |d: &Device, key: &str| comparable(&d.name) == key || (!d.model.is_empty() && comparable(&d.model) == key);
    for (id, name) in scanners {
        let key = comparable(name);
        let mut candidates = devices.iter_mut().filter(|d| matches(d, &key));
        if let Some(d) = candidates.next()
            && candidates.next().is_none()
            && scanners.iter().filter(|(_, n)| comparable(n) == key).count() == 1
        {
            assign(d, id);
        } else {
            let mut d = Device {
                id: String::new(),
                name: name.clone(),
                model: String::new(),
                printer: false,
                addresses: Vec::new(),
                windows_id: None,
                #[cfg(target_os = "linux")]
                sane_id: None,
            };
            assign(&mut d, id);
            devices.push(d);
        }
    }
    for name in printers {
        let key = comparable(name);
        if key.is_empty() {
            continue;
        }
        let mut candidates = devices.iter_mut().filter(|d| matches(d, &key));
        if let Some(candidate) = candidates.next()
            && candidates.next().is_none()
        {
            candidate.printer = true;
            continue;
        }
        devices.push(Device {
            id: format!("queue:{key}"),
            name: name.clone(),
            model: String::new(),
            printer: true,
            addresses: Vec::new(),
            windows_id: None,
            #[cfg(target_os = "linux")]
            sane_id: None,
        });
    }
    devices.sort_by_cached_key(|d| (!d.can_scan(), d.name.to_lowercase()));
    devices
}

/// Publish resolved devices as replies arrive, including details sent in separate datagrams.
pub fn browse(cancelled: impl Fn() -> bool, mut changed: impl FnMut(Vec<Device>)) -> Result<(), String> {
    let mut catalog = Catalog::default();
    let mut last = Vec::new();
    let mut questions = SERVICES.into_iter().map(|s| (s.to_owned(), PTR)).collect::<Vec<_>>();
    for _ in 0..3 {
        if cancelled() || questions.is_empty() {
            break;
        }
        let packets = questions.into_iter().filter_map(|(s, k)| dns::question(&s, k)).collect::<Vec<_>>();
        transport::exchange(&packets, &cancelled, |packet| {
            if let Some(records) = dns::records(packet) {
                for record in records {
                    catalog.update(record);
                }
                let current = catalog.devices();
                if current != last {
                    last = current.clone();
                    changed(current);
                }
            }
        })?;
        questions = catalog.missing();
    }
    Ok(())
}
