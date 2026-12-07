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
        c.update(1, r, Instant::now());
    }
}
fn add_service(c: &mut Catalog, kind: &str, name: &str, host: &str, port: u16, fields: &[&str]) {
    let full = format!("{name}.{kind}");
    feed(c, answer(kind, PTR, &wire_name(&full)));
    let mut srv = vec![0; 4];
    srv.extend(port.to_be_bytes());
    srv.extend(wire_name(host));
    feed(c, answer(&full, SRV, &srv));
    let mut txt = if fields.is_empty() { vec![0] } else { Vec::new() };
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
    add_service(&mut c, SERVICES[1], "Office MFP", "office.local", 443, &["UUID=example-one"]);
    add_service(&mut c, SERVICES[0], "Office MFP", "office.local", 8088, &["UUID=example-one", "rs=scan/service"]);
    feed(&mut c, answer("office.local", A, &Ipv4Addr::new(192, 168, 12, 8).octets()));
    let list = with_printers(c.devices(), &["Office MFP series".into(), "PDF writer".into()]);
    assert_eq!(list.len(), 2);
    assert!(list[0].printer && list[0].can_scan());
    assert_eq!(list[0].addresses[0], "http://192.168.12.8:8088/scan/service");
    assert!(list[0].addresses.iter().any(|address| address.starts_with("https://office.local/")));
    assert_eq!(list[1].name, "PDF writer");
    assert!(!list[1].can_scan());
}

#[test]
fn standalone_queues_keep_distinct_keys_when_their_matching_names_coincide() {
    let mut c = Catalog::default();
    add_service(&mut c, SERVICES[0], "Reception", "front.local", 80, &["ty=Office"]);
    add_service(&mut c, SERVICES[0], "Back room", "back.local", 80, &["ty=Office"]);
    let mut queues = ["Office".to_owned(), "Office series".to_owned(), "Office".to_owned()];
    for _ in 0..2 {
        for devices in [c.devices(), Vec::new()] {
            let rows = with_printers(devices, &queues);
            let standalone: Vec<_> = rows.iter().filter(|row| !row.can_scan()).collect();
            assert_eq!(standalone.len(), 2);
            assert_eq!(standalone[0].name, "Office");
            assert_eq!(standalone[1].name, "Office series");
            assert_ne!(standalone[0].id, standalone[1].id);
        }
        queues.swap(0, 1);
    }
}

#[test]
fn queue_description_matches_a_unique_scanner_without_becoming_a_queue_key() {
    let mut c = Catalog::default();
    add_service(&mut c, SERVICES[0], "Desk scanner", "desk.local", 80, &[]);
    let rows = add_queues(c.devices(), [("renamed queue", "Desk scanner"), ("Office", "Same label"), ("Office series", "Same label")]);
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().any(|d| d.name == "Desk scanner" && d.printer && d.can_scan()));
    for key in ["queue:Office", "queue:Office series"] {
        assert!(rows.iter().any(|d| d.id == key && d.model == "Same label"));
    }
}

#[test]
fn a_failed_browse_expires_only_due_records_and_a_settled_browse_does_not_guess_after_txt_expiry() {
    let mut c = Catalog::default();
    add_service(&mut c, SERVICES[0], "Desk", "desk.local", 80, &["rs=eSCL"]);
    let now = Instant::now();
    let owner = format!("Desk.{}", SERVICES[0]);
    c.update(1, Record { name: owner, data: Data::Text(BTreeMap::from([("rs".into(), "eSCL".into())])), ttl: 0, cache_flush: false }, now);
    c.finish_browse(now + Duration::from_millis(250), false);
    assert!(c.devices()[0].can_scan());
    c.finish_browse(now + Duration::from_secs(2), false);
    assert!(!c.devices()[0].can_scan());
    c.finish_browse(now + Duration::from_secs(2), true);
    assert!(!c.devices()[0].can_scan());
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
fn overlapping_links_offer_only_unambiguous_addresses() {
    let mut c = Catalog::default();
    add_service(&mut c, SERVICES[0], "Office", "office.local", 80, &[]);
    let ip = IpAddr::from([192, 168, 1, 20]);
    for link in [1, 2] {
        c.update(link, Record { name: "office.local".into(), data: Data::Address(ip), ttl: 120, cache_flush: false }, Instant::now());
    }
    assert!(!c.devices()[0].can_scan());
    let unique = IpAddr::from([192, 168, 1, 21]);
    c.update(1, Record { name: "office.local".into(), data: Data::Address(unique), ttl: 120, cache_flush: false }, Instant::now());
    assert_eq!(c.devices()[0].addresses, ["http://192.168.1.21/eSCL"]);
}

#[test]
fn truncated_txt_does_not_replace_an_advertised_scan_path() {
    let mut c = Catalog::default();
    add_service(&mut c, SERVICES[0], "Office", "office.local", 80, &["rs=custom"]);
    feed(&mut c, answer(&format!("Office.{}", SERVICES[0]), TXT, &[4, b'r', b's', b'=', b'x', 6, b'y']));
    assert_eq!(c.devices()[0].addresses, ["http://office.local/custom"]);
}

#[test]
fn registered_scanners_merge_only_with_device_identity() {
    let mut c = Catalog::default();
    add_service(&mut c, SERVICES[0], "Office MFP series", "office.local", 80, &["UUID=12345678-aaaa-bbbb-cccc-111111111111"]);
    let queues = ["Office MFP".into(), "PDF writer".into()];
    let installed = [("WSD#urn:uuid:12345678-AAAA-BBBB-CCCC-111111111111".into(), "Office MFP".into()), ("usb1".into(), "Desk scanner".into())];
    let result = with_installed(c.devices(), &queues, &installed);
    assert_eq!(result.len(), 3);
    let wifi = result.iter().find(|d| d.windows_id.as_deref() == Some(installed[0].0.as_str())).unwrap();
    assert!(wifi.printer && !wifi.addresses.is_empty());
    assert!(result.iter().any(|d| d.windows_id.as_deref() == Some("usb1") && d.can_scan() && !d.printer));
    assert!(result.iter().any(|d| d.name == "PDF writer" && !d.can_scan()));
    let single = with_installed(c.devices(), &[], &[("usb".into(), "Office MFP".into())]);
    assert_eq!(single.len(), 2);
    assert!(single.iter().all(|d| d.installed_id().is_none() || d.addresses.is_empty()));
    let same_name = [("id1".into(), "Office MFP".into()), ("id2".into(), "Office MFP".into())];
    let ambiguous = with_installed(c.devices(), &[], &same_name);
    assert_eq!(ambiguous.iter().filter(|d| d.windows_id.is_some()).count(), 2);
    assert!(ambiguous.iter().all(|d| d.windows_id.is_none() || d.addresses.is_empty()));
}

#[cfg(target_os = "linux")]
#[test]
fn sane_root_service_matches_only_the_default_endpoint_on_that_device() {
    let mut c = Catalog::default();
    add_service(&mut c, SERVICES[0], "Default", "desk.local", 80, &["rs=eSCL"]);
    add_service(&mut c, SERVICES[0], "Custom", "desk.local", 80, &["rs=custom"]);
    for (suffix, expected) in [("", "Default"), ("/", "Default"), ("/custom/", "Custom")] {
        let id = format!("escl:http://desk.local{suffix}");
        let rows = with_sane(c.devices(), &[], &[(id.clone(), "Same model".into())]);
        let matched = rows.iter().find(|row| row.sane_id.as_ref() == Some(&id)).unwrap();
        assert_eq!(matched.name, expected);
    }
    add_service(&mut c, SERVICES[0], "Second", "desk.local", 80, &["rs=eSCL"]);
    let rows = with_sane(c.devices(), &[], &[("escl:http://desk.local/".into(), "Default".into())]);
    assert!(rows.iter().all(|row| row.sane_id.is_none() || row.addresses.is_empty()));
}

#[test]
fn fourth_browse_round_requests_the_missing_address() {
    let ty = SERVICES[0];
    let full = format!("Office.{ty}");
    let mut srv = vec![0, 0, 0, 0, 0, 80];
    srv.extend(wire_name("unit.local"));
    let messages = [
        answer(ty, PTR, &wire_name(&full)),
        answer(&full, TXT, b"\x07rs=eSCL"),
        answer(&full, SRV, &srv),
        answer("unit.local", A, &[192, 168, 1, 3]),
    ];
    let mut round = 0;
    let mut rows = Vec::new();
    browse_with(
        &|| false,
        |devices| rows = devices,
        |questions, receive| {
            if round == 3 {
                assert!(questions.contains(&dns::question("unit.local", A).unwrap()));
            }
            receive(1, &messages[round]);
            round += 1;
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(round, 4);
    assert!(rows[0].addresses.iter().any(|s| s == "http://192.168.1.3/eSCL"));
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

#[test]
fn a_pending_scanner_txt_cannot_be_selected_through_a_guessed_print_path() {
    let mut c = Catalog::default();
    add_service(&mut c, SERVICES[2], "Office", "desk.local", 631, &["scan=T"]);
    let full = format!("Office.{}", SERVICES[0]);
    feed(&mut c, answer(SERVICES[0], PTR, &wire_name(&full)));
    let mut srv = vec![0, 0, 0, 0, 0x1f, 0x90];
    srv.extend(wire_name("desk.local"));
    feed(&mut c, answer(&full, SRV, &srv));
    assert!(!c.devices()[0].can_scan());
    feed(&mut c, answer(&full, TXT, b"\x09rs=custom"));
    assert_eq!(c.devices()[0].addresses, ["http://desk.local:8080/custom"]);
    c.settled = true;
    assert_eq!(c.devices()[0].addresses, ["http://desk.local:8080/custom"]);
    let mut c = Catalog::default();
    feed(&mut c, answer(SERVICES[0], PTR, &wire_name(&full)));
    feed(&mut c, answer(&full, SRV, &srv));
    assert!(!c.devices()[0].can_scan());
    c.settled = true;
    assert_eq!(c.devices()[0].addresses, ["http://desk.local:8080/eSCL"]);
}

#[test]
fn uuids_disambiguate_identical_advertised_names_and_hosts_in_any_order() {
    for reverse in [false, true] {
        let mut c = Catalog::default();
        let mut services = vec![(SERVICES[0], 80, "UUID=First"), (SERVICES[1], 443, "UUID=second")];
        if reverse {
            services.reverse();
        }
        for (kind, port, uuid) in services {
            add_service(&mut c, kind, "Office", "desk.local", port, &[uuid]);
        }
        add_service(&mut c, SERVICES[2], "Other name", "printer.local", 631, &["UUID=URN:UUID:FIRST"]);
        let d = c.devices();
        assert_eq!(d.len(), 2);
        assert!(d[0].printer && d[0].id == "uuid:first" && d[0].addresses == ["http://desk.local/eSCL"]);
        assert!(!d[1].printer && d[1].id == "uuid:second" && d[1].addresses == ["https://desk.local/eSCL"]);
    }
}

#[test]
fn distinct_driver_ids_matching_different_aliases_stay_selectable() {
    let mut c = Catalog::default();
    add_service(&mut c, SERVICES[0], "Desk", "desk.local", 80, &["ty=Model series"]);
    let mut ids = [("first".into(), "Desk".into()), ("second".into(), "Model".into())];
    for _ in 0..2 {
        let check = |d: Vec<Device>| {
            assert_eq!(d.len(), 4);
            assert!(d.iter().any(|d| d.installed_id().is_none() && !d.addresses.is_empty()));
            for id in ["first", "second"] {
                assert!(d.iter().any(|d| d.installed_id() == Some(id) && d.addresses.is_empty() && d.can_scan()));
            }
            assert!(d.iter().any(|d| d.name == "PDF" && !d.can_scan()));
        };
        check(with_installed(c.devices(), &["PDF".into()], &ids));
        #[cfg(target_os = "linux")]
        check(with_sane(c.devices(), &["PDF".into()], &ids));
        ids.reverse();
    }
}

#[test]
fn a_flush_expires_only_old_siblings_on_the_same_link_and_family() {
    let start = Instant::now();
    let owner = "desk.local";
    let mut c = Catalog::default();
    let put = |c: &mut Catalog, link, dt, kind, data: &[u8], flush| {
        let mut bytes = answer(owner, kind, data);
        if flush {
            bytes[12 + wire_name(owner).len() + 2] |= 0x80;
        }
        let record = dns::records(&bytes).unwrap().pop().unwrap();
        assert_eq!(record.cache_flush, flush);
        c.update(link, record, start + Duration::from_millis(dt));
    };
    for link in [1, 2] {
        put(&mut c, link, 0, A, &[192, 168, 1, 1], true);
        put(&mut c, link, 0, A, &[192, 168, 1, 2], true);
        put(&mut c, link, 0, AAAA, &[1; 16], true);
    }
    put(&mut c, 1, 1300, A, &[192, 168, 1, 3], true);
    put(&mut c, 1, 1300, A, &[192, 168, 1, 4], true);
    put(&mut c, 1, 1800, A, &[192, 168, 1, 2], true);
    c.expire(start + Duration::from_millis(2299));
    let ips = |c: &Catalog, link| c.hosts[&(link, owner.to_owned())].keys().copied().collect::<BTreeSet<_>>();
    assert_eq!(ips(&c, 1).len(), 5);
    c.expire(start + Duration::from_millis(2300));
    assert_eq!(ips(&c, 1).len(), 4);
    assert!(!ips(&c, 1).contains(&IpAddr::from([192, 168, 1, 1])));
    assert!(ips(&c, 1).contains(&IpAddr::from([192, 168, 1, 2])));
    assert_eq!(ips(&c, 2).len(), 3);
}

#[test]
fn a_full_cache_accepts_an_entire_replacement_set_during_grace() {
    let mut c = Catalog::default();
    let start = Instant::now();
    let record = |i| Record { name: "scan.local".into(), data: Data::Address(IpAddr::from([192, 168, 0, i])), ttl: 120, cache_flush: true };
    for i in 1..=16 {
        c.update(1, record(i), start);
    }
    let flush = start + Duration::from_secs(2);
    for i in 17..=32 {
        c.update(1, record(i), flush);
    }
    assert!(c.withdrawals_pending());
    let key = (1, "scan.local".to_owned());
    assert_eq!(c.hosts[&key].len(), 32);
    c.expire(flush + Duration::from_secs(1));
    assert!(!c.withdrawals_pending());
    assert!((17..=32).all(|i| c.hosts[&key].contains_key(&IpAddr::from([192, 168, 0, i]))));
    let next = flush + Duration::from_secs(2);
    for i in 33..=48 {
        c.update(1, record(i), next);
    }
    for i in 33..=48 {
        c.update(1, Record { ttl: 0, ..record(i) }, next);
    }
    c.update(1, record(49), next);
    c.expire(next + Duration::from_secs(1));
    assert_eq!(c.hosts[&key].keys().copied().collect::<Vec<_>>(), [IpAddr::from([192, 168, 0, 49])]);
}

#[test]
fn service_records_expire_and_refresh_independently() {
    let mut c = Catalog::default();
    let start = Instant::now();
    let full = format!("Desk.{}", SERVICES[0]);
    let put = |c: &mut Catalog, name: &str, data, ttl, sec| {
        c.update(1, Record { name: name.into(), data, ttl, cache_flush: false }, start + Duration::from_secs(sec))
    };
    put(&mut c, SERVICES[0], Data::Pointer(full.clone()), 4, 0);
    let srv = Data::Service { host: "x.local".into(), port: 80 };
    put(&mut c, &full, srv.clone(), 2, 0);
    put(&mut c, &full, Data::Text(BTreeMap::from([("rs".into(), "custom".into())])), 1, 0);
    assert_eq!(c.devices()[0].addresses, ["http://x.local/custom"]);
    c.expire(start + Duration::from_secs(1));
    assert!(c.devices()[0].addresses.is_empty());
    assert!(c.missing().contains(&(full.to_lowercase(), TXT)));
    c.expire(start + Duration::from_secs(2));
    assert!(c.devices().is_empty());
    put(&mut c, &full, srv, 6, 2);
    c.settled = true;
    assert!(c.devices()[0].addresses.is_empty());
    c.expire(start + Duration::from_secs(4));
    assert!(c.devices().is_empty());
    put(&mut c, SERVICES[0], Data::Pointer(full.clone()), 5, 4);
    assert_eq!(c.devices().len(), 1);
    put(&mut c, SERVICES[0], Data::Pointer(full.clone()), 0, 5);
    assert!(c.withdrawals_pending());
    assert_eq!(c.devices().len(), 1);
    put(&mut c, SERVICES[0], Data::Pointer(full.clone()), 5, 5);
    put(&mut c, &full, Data::Service { host: "old.local".into(), port: 9000 }, 0, 5);
    assert!(!c.withdrawals_pending());
    assert!(c.devices()[0].addresses.is_empty());
}
