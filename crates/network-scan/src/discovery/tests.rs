use super::*;
use std::net::Ipv4Addr;

fn wire_name(n: &str) -> Vec<u8> {
    let q = dns::question(n, PTR).unwrap();
    q[12..q.len() - 4].to_vec()
}
fn answer(owner: &str, ty: u16, value: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    bytes.extend(wire_name(owner));
    bytes.extend(ty.to_be_bytes());
    bytes.extend(1u16.to_be_bytes());
    bytes.extend(120u32.to_be_bytes());
    bytes.extend((value.len() as u16).to_be_bytes());
    bytes.extend(value);
    bytes
}
fn feed(c: &mut Catalog, packet: Vec<u8>) {
    for r in dns::records(&packet).unwrap() {
        c.update(r);
    }
}
fn add_service(c: &mut Catalog, kind: &str, name: &str, host: &str, port: u16, fields: &[&str]) {
    let full = format!("{name}.{kind}");
    feed(c, answer(kind, PTR, &wire_name(&full)));
    let mut srv = vec![0; 4];
    srv.extend(port.to_be_bytes());
    srv.extend(wire_name(host));
    feed(c, answer(&full, SRV, &srv));
    let mut txt = Vec::new();
    for field in fields {
        txt.push(field.len() as u8);
        txt.extend(field.as_bytes());
    }
    feed(c, answer(&full, TXT, &txt));
}

#[test]
fn one_selectable_multifunction_device_and_a_disabled_print_queue() {
    let mut c = Catalog::default();
    add_service(&mut c, SERVICES[2], "Office MFP", "office.local", 631, &["UUID=example-one", "ty=Office MFP series"]);
    add_service(&mut c, SERVICES[0], "Office MFP", "office.local", 8088, &["UUID=example-one", "rs=scan/service"]);
    feed(&mut c, answer("office.local", A, &Ipv4Addr::new(192, 168, 12, 8).octets()));
    let list = with_printers(c.devices(), &["Office MFP series".into(), "PDF writer".into()]);
    assert_eq!(list.len(), 2);
    assert!(list[0].printer && list[0].can_scan());
    assert_eq!(list[0].addresses[0], "http://192.168.12.8:8088/scan/service");
    assert_eq!(list[1].name, "PDF writer");
    assert!(!list[1].can_scan());
}

#[test]
fn two_scanners_of_the_same_model_keep_distinct_endpoints() {
    let mut c = Catalog::default();
    for (name, host, id) in [("Reception", "front.local", "UUID=first"), ("Back room", "back.local", "UUID=second")] {
        add_service(&mut c, SERVICES[0], name, host, 80, &[id, "ty=Office MFP"]);
    }
    let d = c.devices();
    assert_eq!(d.len(), 2);
    assert_ne!(d[0].id, d[1].id);
    assert_ne!(d[0].addresses, d[1].addresses);
}

#[test]
fn registered_scanners_include_usb_and_merge_only_unique_network_names() {
    let mut c = Catalog::default();
    add_service(&mut c, SERVICES[0], "Office MFP series", "office.local", 80, &[]);
    let queues = ["Office MFP".into(), "PDF writer".into()];
    let installed = [("id1".into(), "Office MFP".into()), ("usb1".into(), "Desk scanner".into())];
    let result = with_installed(c.devices(), &queues, &installed);
    assert_eq!(result.len(), 3);
    let wifi = result.iter().find(|d| d.windows_id.as_deref() == Some("id1")).unwrap();
    assert!(wifi.printer && !wifi.addresses.is_empty());
    assert!(result.iter().any(|d| d.windows_id.as_deref() == Some("usb1") && d.can_scan() && !d.printer));
    assert!(result.iter().any(|d| d.name == "PDF writer" && !d.can_scan()));
    let same_name = [("id1".into(), "Office MFP".into()), ("id2".into(), "Office MFP".into())];
    let ambiguous = with_installed(c.devices(), &[], &same_name);
    assert_eq!(ambiguous.iter().filter(|d| d.windows_id.is_some()).count(), 2);
    assert!(ambiguous.iter().all(|d| d.windows_id.is_none() || d.addresses.is_empty()));
}

#[test]
fn split_replies_resolve_a_dotted_instance_and_its_service_path() {
    let ty = SERVICES[0];
    let full = format!("Desk\\.A.{ty}");
    let mut c = Catalog::default();
    feed(&mut c, answer(ty, PTR, &wire_name(&full)));
    assert!(c.devices().is_empty());
    assert!(c.missing().contains(&(full.to_lowercase(), SRV)));
    add_service(&mut c, ty, "Desk\\.A", "scan.local", 9090, &["rs=network/escl"]);
    assert_eq!(c.devices()[0].name, "Desk.A");
    assert!(c.missing().contains(&("scan.local".into(), A)));
    feed(&mut c, answer("scan.local", A, &[192, 168, 2, 5]));
    assert_eq!(c.devices()[0].addresses[0], "http://192.168.2.5:9090/network/escl");
}

#[test]
fn compression_is_accepted_and_damaged_packets_leave_the_catalog_alone() {
    let svc = SERVICES[0];
    let mut ptr = vec![4, b'D', b'e', b's', b'k'];
    ptr.extend([0xc0, 0x0c]);
    let good = answer(svc, PTR, &ptr);
    let records = dns::records(&good).unwrap();
    assert_eq!(records[0].data, Data::Pointer(format!("Desk.{svc}")));
    assert!(dns::records(&good[..good.len() - 1]).is_none());
    let cycle = answer(svc, PTR, &[0xc0, 0xff]);
    assert!(dns::records(&cycle).is_none());
}
