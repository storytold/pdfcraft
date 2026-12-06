#[cfg(windows)]
pub(super) fn exchange(questions: &[Vec<u8>], cancelled: &impl Fn() -> bool, mut receive: impl FnMut(u32, &[u8])) -> Result<(), String> {
    use std::fmt::Write as _;
    use std::io::{BufRead, BufReader, Write};
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    let root = std::env::var_os("SystemRoot").ok_or("Windows system folder unavailable.")?;
    let program = std::path::Path::new(&root).join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let mut child = Command::new(program)
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", include_str!("windows_socket.ps1")])
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let result = (|| {
        let mut input = child.stdin.take().ok_or("Discovery input unavailable.")?;
        for packet in questions {
            let mut line = String::with_capacity(packet.len() * 2);
            for b in packet {
                let _ = write!(line, "{b:02x}");
            }
            writeln!(input, "{line}").map_err(|e| e.to_string())?;
        }
        drop(input);
        let output = child.stdout.take().ok_or("Discovery output unavailable.")?;
        for line in BufReader::new(output).lines() {
            let line = line.map_err(|e| e.to_string())?;
            if cancelled() {
                break;
            }
            if let Some(e) = line.strip_prefix("ERROR ") {
                return Err(e.to_owned());
            }
            if line.is_empty() {
                receive(0, &[]);
                continue;
            }
            let Some((index, line)) = line.split_once(':') else { continue };
            let Ok(index) = index.parse::<u32>() else { continue };
            let (bytes, odd) = line.as_bytes().as_chunks::<2>();
            if bytes.is_empty() || !odd.is_empty() || line.len() > 18000 || !line.is_ascii() {
                continue;
            }
            if let Ok(packet) = bytes
                .iter()
                .map(|pair| {
                    let digit = |c: u8| (c as char).to_digit(16).map(|v| v as u8).ok_or(());
                    Ok::<u8, ()>((digit(pair[0])? << 4) | digit(pair[1])?)
                })
                .collect::<Result<Vec<_>, _>>()
            {
                receive(index, &packet);
            }
        }
        Ok(())
    })();
    if cancelled() || result.is_err() {
        let _ = child.kill();
    }
    let exit = child.wait().map_err(|e| e.to_string())?;
    result?;
    if exit.success() || cancelled() { Ok(()) } else { Err("Windows could not browse network devices.".into()) }
}

#[cfg(not(any(
    windows,
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    target_os = "netbsd",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "dragonfly"
)))]
pub(super) fn exchange(questions: &[Vec<u8>], cancelled: &impl Fn() -> bool, mut receive: impl FnMut(u32, &[u8])) -> Result<(), String> {
    use std::net::{Ipv4Addr, UdpSocket};
    use std::time::{Duration, Instant};
    let multicast = Ipv4Addr::new(224, 0, 0, 251);
    let socket =
        UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 5353)).or_else(|_| UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))).map_err(|e| e.to_string())?;
    let _ = socket.join_multicast_v4(&multicast, &Ipv4Addr::UNSPECIFIED);
    socket.set_multicast_ttl_v4(255).map_err(|e| e.to_string())?;
    socket.set_read_timeout(Some(Duration::from_millis(100))).map_err(|e| e.to_string())?;
    let send = || -> std::io::Result<()> {
        for question in questions {
            socket.send_to(question, (multicast, 5353))?;
        }
        Ok(())
    };
    send().map_err(|e| e.to_string())?;
    let start = Instant::now();
    let mut repeated = false;
    let mut buffer = [0u8; 9000];
    while !cancelled() && start.elapsed() < Duration::from_millis(1700) {
        if !repeated && start.elapsed() >= Duration::from_millis(1000) {
            send().map_err(|e| e.to_string())?;
            repeated = true;
        }
        match socket.recv_from(&mut buffer) {
            Ok((n, peer)) if peer.port() == 5353 => receive(0, &buffer[..n]),
            Ok(_) => {}
            Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => receive(0, &[]),
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    target_os = "netbsd",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "dragonfly"
))]
mod interfaces;

#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    target_os = "netbsd",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "dragonfly"
))]
pub(super) use interfaces::exchange;
