//! Browse the standard DNS-SD scanner and printer services (RFC 6762 and RFC 6763).
//! Only a user selecting a device can start a connection to its scan service.

mod dns;
#[cfg(test)]
mod tests;
mod transport;

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::time::{Duration, Instant};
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
    pub services: Vec<Vec<String>>,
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
    withdrawing: [bool; 3],
    received_txt: bool,
    ptr_until: Option<Instant>,
    srv_until: Option<Instant>,
    txt_until: Option<Instant>,
    target: Option<(String, u16)>,
    txt: Option<BTreeMap<String, String>>,
}

impl Service {
    fn uuid(&self) -> Option<String> {
        let id = self.txt.as_ref()?.get("uuid")?.trim().to_ascii_lowercase();
        let id = id.strip_prefix("urn:uuid:").unwrap_or(&id);
        (!id.is_empty()).then(|| id.to_owned())
    }
}

struct Address {
    received: Instant,
    expires: Instant,
    withdrawing: bool,
}

#[derive(Default)]
struct Catalog {
    services: BTreeMap<(u32, String), Service>,
    hosts: BTreeMap<(u32, String), BTreeMap<IpAddr, Address>>,
    settled: bool,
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
    fn expire(&mut self, now: Instant) {
        self.services.retain(|_, service| {
            if service.ptr_until.is_some_and(|end| end <= now) {
                service.ptr_until = None;
                service.withdrawing[0] = false;
                service.instance.clear();
            }
            if service.srv_until.is_some_and(|end| end <= now) {
                service.srv_until = None;
                service.withdrawing[1] = false;
                service.target = None;
            }
            if service.txt_until.is_some_and(|end| end <= now) {
                service.txt_until = None;
                service.withdrawing[2] = false;
                service.txt = None;
            }
            service.ptr_until.is_some() || service.target.is_some() || service.txt.is_some()
        });
        self.hosts.retain(|_, addresses| {
            addresses.retain(|_, entry| entry.expires > now);
            !addresses.is_empty()
        });
    }

    fn update(&mut self, link: u32, record: Record, now: Instant) {
        let owner = record.name.to_ascii_lowercase();
        let expired = record.ttl == 0;
        let until = now + Duration::from_secs(u64::from(record.ttl.max(1)));
        match record.data {
            Data::Pointer(full) => {
                let Some(ty) = kind(&owner) else { return };
                let Some(display) = instance(&full, ty) else { return };
                let key = (link, full.to_ascii_lowercase());
                if expired {
                    if let Some(service) = self.services.get_mut(&key)
                        && let Some(end) = service.ptr_until
                    {
                        service.ptr_until = Some(end.min(until));
                        service.withdrawing[0] = true;
                    }
                    return;
                }
                if self.services.len() < 256 || self.services.contains_key(&key) {
                    let service = self.services.entry(key).or_default();
                    service.withdrawing[0] = false;
                    service.ptr_until = Some(until);
                    service.instance = display;
                    service.kind = ty.into();
                }
            }
            Data::Address(ip) => {
                if !owner.ends_with(".local") {
                    return;
                }
                let key = (link, owner);
                if self.hosts.len() >= 512 && !self.hosts.contains_key(&key) {
                    return;
                }
                let ips = self.hosts.entry(key).or_default();
                let grace = now + Duration::from_secs(1);
                if !expired && record.cache_flush {
                    for (other, entry) in ips.iter_mut() {
                        if other.is_ipv4() == ip.is_ipv4() && now.duration_since(entry.received) >= Duration::from_secs(1) {
                            entry.expires = entry.expires.min(grace);
                            entry.withdrawing = true;
                        }
                    }
                }
                if expired {
                    if let Some(entry) = ips.get_mut(&ip) {
                        entry.expires = entry.expires.min(grace);
                        entry.withdrawing = true;
                    }
                } else if ips.contains_key(&ip) || ips.values().filter(|a| !a.withdrawing).count() < 16 {
                    if ips.len() >= 32
                        && !ips.contains_key(&ip)
                        && let Some(old) = ips.iter().filter(|(_, a)| a.withdrawing).min_by_key(|(_, a)| a.expires).map(|(ip, _)| *ip)
                    {
                        ips.remove(&old);
                    }
                    ips.insert(ip, Address { received: now, expires: until, withdrawing: false });
                }
            }
            other => {
                if !SERVICES.iter().any(|ty| instance(&owner, ty).is_some()) {
                    return;
                }
                let key = (link, owner);
                if (expired || self.services.len() >= 256) && !self.services.contains_key(&key) {
                    return;
                }
                let service = self.services.entry(key).or_default();
                match other {
                    Data::Service { host, port } => {
                        let host = host.to_ascii_lowercase();
                        if expired && !service.target.as_ref().is_some_and(|(h, p)| *h == host && *p == port) {
                            return;
                        }
                        service.withdrawing[1] = expired;
                        if expired {
                            service.srv_until = service.srv_until.map(|end| end.min(until));
                        } else {
                            service.srv_until = Some(until);
                            service.target = (port > 0 && host.ends_with(".local")).then_some((host, port));
                        }
                    }
                    Data::Text(txt) => {
                        if expired && service.txt.as_ref() != Some(&txt) {
                            return;
                        }
                        service.withdrawing[2] = expired;
                        if expired {
                            service.txt_until = service.txt_until.map(|end| end.min(until));
                        } else {
                            service.txt_until = Some(until);
                            service.received_txt = true;
                            service.txt = Some(txt);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn withdrawals_pending(&self) -> bool {
        self.services.values().any(|s| s.withdrawing.contains(&true)) || self.hosts.values().flat_map(|ips| ips.values()).any(|a| a.withdrawing)
    }

    fn missing(&self) -> Vec<(String, u16)> {
        let mut needed = BTreeSet::new();
        for ((link, name), svc) in &self.services {
            if svc.instance.is_empty() {
                continue;
            }
            if let Some((host, _)) = &svc.target {
                if self.hosts.get(&(*link, host.clone())).is_none_or(BTreeMap::is_empty) {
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
        #[derive(Default)]
        struct Endpoints {
            scan: Vec<Vec<String>>,
            print_hint: Vec<Vec<String>>,
            has_scanner: bool,
        }
        let mut ip_links = BTreeMap::<IpAddr, BTreeSet<u32>>::new();
        let mut host_links = BTreeMap::<String, BTreeSet<u32>>::new();
        for ((link, host), ips) in &self.hosts {
            for ip in ips.keys() {
                ip_links.entry(*ip).or_default().insert(*link);
            }
            host_links.entry(host.clone()).or_default().insert(*link);
        }
        for ((link, _), service) in &self.services {
            if let Some((host, _)) = &service.target {
                host_links.entry(host.clone()).or_default().insert(*link);
            }
        }
        let mut groups = BTreeMap::<String, (Device, Endpoints)>::new();
        let mut identities = BTreeMap::<(u32, String, &str), BTreeSet<String>>::new();
        for ((link, _), service) in &self.services {
            if let Some((host, _)) = &service.target
                && let Some(uuid) = service.uuid()
            {
                identities.entry((*link, service.instance.to_lowercase(), host)).or_default().insert(uuid);
            }
        }
        for ((link, _), service) in &self.services {
            let Some((host, port)) = &service.target else { continue };
            if service.instance.is_empty() {
                continue;
            }
            let txt = |key: &str| service.txt.as_ref().and_then(|t| t.get(key)).map(String::as_str).unwrap_or("");
            let name = service.instance.to_lowercase();
            let ids = identities.get(&(*link, name.clone(), host));
            let uuid = service.uuid().or_else(|| ids.filter(|s| s.len() == 1)?.first().cloned());
            let id = uuid.map_or_else(|| format!("mdns:{link}:{}:{name}@{host}", name.len()), |id| format!("uuid:{id}"));
            let printer = matches!(service.kind.as_str(), "_ipp._tcp.local" | "_ipps._tcp.local");
            let mut addresses = Vec::new();
            if (!printer && (service.txt.is_some() || (self.settled && !service.received_txt)))
                || (printer && self.settled && txt("scan").eq_ignore_ascii_case("T"))
            {
                let secure = service.kind == "_uscans._tcp.local";
                let scheme = if secure { "https" } else { "http" };
                let resource = if printer || txt("rs").trim_matches('/').is_empty() { "eSCL" } else { txt("rs").trim_matches('/') };
                let port = if printer { 80 } else { *port };
                let mut names = Vec::new();
                let local_ips = self.hosts.get(&(*link, host.clone()));
                let hostname_usable = host_links.get(host).is_some_and(|links| links.len() == 1)
                    && local_ips.is_none_or(|ips| ips.keys().all(|ip| ip_links[ip].len() == 1));
                if secure && hostname_usable {
                    names.push(host.clone());
                }
                if let Some(ips) = self.hosts.get(&(*link, host.clone())) {
                    for ip in ips.keys().filter(|ip| ip_links[*ip].len() == 1) {
                        match ip {
                            IpAddr::V4(v) if v.is_private() || v.is_link_local() || v.is_loopback() => names.push(v.to_string()),
                            IpAddr::V6(v) if v.is_unique_local() || v.is_loopback() => names.push(format!("[{v}]")),
                            _ => {}
                        }
                    }
                }
                if !secure && hostname_usable {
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
            let (device, endpoints) = groups.entry(id.clone()).or_insert_with(|| {
                (
                    Device {
                        id,
                        name: service.instance.clone(),
                        model: String::new(),
                        printer: false,
                        addresses: Vec::new(),
                        services: Vec::new(),
                        windows_id: None,
                        #[cfg(target_os = "linux")]
                        sane_id: None,
                    },
                    Endpoints::default(),
                )
            });
            if device.model.is_empty() {
                device.model = model;
            }
            device.printer |= printer;
            if printer {
                endpoints.print_hint.push(addresses);
            } else {
                endpoints.has_scanner = true;
                endpoints.scan.push(addresses);
            }
        }
        groups
            .into_values()
            .map(|(mut device, endpoints)| {
                device.services = if endpoints.has_scanner { endpoints.scan } else { endpoints.print_hint };
                device.services.retain(|s| !s.is_empty());
                device.services.sort_by_key(|s| s[0].starts_with("https:"));
                device.addresses = device.services.iter().flatten().cloned().collect();
                device.addresses.sort_by_key(|url| url.starts_with("https:"));
                let mut seen = BTreeSet::new();
                device.addresses.retain(|address| seen.insert(address.clone()));
                device
            })
            .collect()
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

/// Attach a native route only when its device identity matches the advertised scanner.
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
    let candidates: Vec<Vec<_>> = scanners
        .iter()
        .map(|(id, _)| {
            let normalized = id.to_ascii_lowercase();
            let uuid = normalized.split(['#', '\\', '/']).find_map(|s| s.strip_prefix("urn:uuid:").or_else(|| s.strip_prefix("uuid:"))).filter(|u| {
                u.len() == 36 && u.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() })
            });
            let endpoint = id.strip_prefix("escl:").and_then(|value| {
                let mut url = Url::parse(value).ok()?;
                if url.path() == "/" {
                    url.set_path("/eSCL");
                }
                Some(url)
            });
            devices
                .iter()
                .enumerate()
                .filter(|(_, d)| {
                    uuid.is_some_and(|u| d.id.strip_prefix("uuid:") == Some(u))
                        || endpoint
                            .as_ref()
                            .is_some_and(|url| d.addresses.iter().any(|s| s.trim_end_matches('/') == url.as_str().trim_end_matches('/')))
                })
                .map(|(i, _)| i)
                .collect()
        })
        .collect();
    let mut owners = vec![BTreeSet::new(); devices.len()];
    for ((id, _), matches) in scanners.iter().zip(&candidates) {
        for &index in matches {
            owners[index].insert(id);
        }
    }
    let mut assigned = BTreeSet::new();
    for ((id, name), matches) in scanners.iter().zip(&candidates) {
        if !assigned.insert(id) {
            continue;
        }
        if let [index] = matches.as_slice()
            && owners[*index].len() == 1
        {
            assign(&mut devices[*index], id);
        } else {
            let mut d = Device {
                id: String::new(),
                name: name.clone(),
                model: String::new(),
                printer: false,
                addresses: Vec::new(),
                services: Vec::new(),
                windows_id: None,
                #[cfg(target_os = "linux")]
                sane_id: None,
            };
            assign(&mut d, id);
            devices.push(d);
        }
    }
    add_queues(devices, printers.iter().map(|name| (name.as_str(), "")))
}

/// Keep the spooler name as the key. Its optional description may identify a physical device.
pub fn add_queues<'a>(mut devices: Vec<Device>, queues: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<Device> {
    let device_count = devices.len();
    let mut seen_queues = BTreeSet::new();
    let queues: Vec<_> = queues.into_iter().filter(|(name, _)| !name.trim().is_empty() && seen_queues.insert(*name)).collect();
    let mut label_counts = BTreeMap::new();
    for (_, description) in &queues {
        *label_counts.entry(comparable(description)).or_insert(0usize) += 1;
    }
    for (name, description) in queues {
        let key = comparable(name);
        let label = comparable(description);
        let matches_alias = |d: &Device, alias: &str| !alias.is_empty() && (comparable(&d.name) == alias || comparable(&d.model) == alias);
        let unique_description = label_counts[&label] == 1;
        let mut candidates =
            devices[..device_count].iter_mut().filter(|d| matches_alias(d, &key) || (unique_description && matches_alias(d, &label)));
        if let Some(candidate) = candidates.next()
            && candidates.next().is_none()
        {
            candidate.printer = true;
            continue;
        }
        devices.push(Device {
            id: format!("queue:{name}"),
            name: name.to_owned(),
            model: description.to_owned(),
            printer: true,
            addresses: Vec::new(),
            services: Vec::new(),
            windows_id: None,
            #[cfg(target_os = "linux")]
            sane_id: None,
        });
    }
    devices.sort_by_cached_key(|d| (!d.can_scan(), d.name.to_lowercase()));
    devices
}

/// Publish resolved devices as replies arrive, including details sent in separate datagrams.
pub fn browse(cancelled: impl Fn() -> bool, changed: impl FnMut(Vec<Device>)) -> Result<(), String> {
    browse_with(&cancelled, changed, |packets, receive| transport::exchange(packets, &cancelled, receive))
}

fn browse_with(
    cancelled: &impl Fn() -> bool,
    mut changed: impl FnMut(Vec<Device>),
    mut exchange: impl FnMut(&[Vec<u8>], &mut dyn FnMut(u32, &[u8])) -> Result<(), String>,
) -> Result<(), String> {
    let mut catalog = Catalog::default();
    let mut last = Vec::new();
    let mut questions = SERVICES.into_iter().map(|s| (s.to_owned(), PTR)).collect::<Vec<_>>();
    let mut result = Ok(());
    for _ in 0..4 {
        if cancelled() {
            break;
        }
        if questions.is_empty() {
            if !catalog.withdrawals_pending() {
                break;
            }
            questions = SERVICES.into_iter().map(|s| (s.to_owned(), PTR)).collect();
        }
        let packets = questions.into_iter().filter_map(|(s, k)| dns::question(&s, k)).collect::<Vec<_>>();
        result = exchange(&packets, &mut |link, packet| {
            let now = Instant::now();
            catalog.expire(now);
            if let Some(records) = dns::records(packet) {
                for record in records {
                    catalog.update(link, record, now);
                }
            }
            let current = catalog.devices();
            if current != last {
                last = current.clone();
                changed(current);
            }
        });
        if result.is_err() {
            break;
        }
        questions = catalog.missing();
    }
    if !cancelled() {
        catalog.finish_browse(Instant::now(), result.is_ok());
        let current = catalog.devices();
        if current != last {
            changed(current);
        }
    }
    result
}

impl Catalog {
    fn finish_browse(&mut self, now: Instant, settled: bool) {
        if settled {
            // The bounded browse ended. Do not select a record still being withdrawn.
            for ips in self.hosts.values_mut() {
                ips.retain(|_, address| !address.withdrawing);
            }
            for svc in self.services.values_mut() {
                for (pending, expiry) in svc.withdrawing.into_iter().zip([&mut svc.ptr_until, &mut svc.srv_until, &mut svc.txt_until]) {
                    if pending {
                        *expiry = Some(now);
                    }
                }
            }
        }
        self.expire(now);
        self.settled = settled;
    }
}
