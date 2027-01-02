//! Local JVM enumeration and Tracy's IPv4 discovery broadcast.
use anyhow::{Context, Result, ensure};
use insights_tools::process::run_with_timeout;
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::process::Command;
use std::time::{Duration, Instant};

fn jdk_tool(name: &str) -> std::path::PathBuf {
    let mut path = super::java_executable().with_file_name(name);
    if cfg!(windows) {
        path.set_extension("exe");
    }
    path
}

pub fn java_processes() -> Result<BTreeMap<u32, String>> {
    let jps = jdk_tool("jps");
    let output = run_with_timeout(Command::new(&jps).arg("-l"), Duration::from_secs(5))
        .with_context(|| format!("{} -l", jps.display()))?;
    ensure!(
        output.status.success(),
        "jps ({}): {}",
        output.status,
        output.stderr_lossy()
    );
    Ok(parse_jps(&String::from_utf8_lossy(&output.stdout)))
}

fn parse_jps(output: &str) -> BTreeMap<u32, String> {
    output
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let (pid, name) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            let pid: u32 = pid.parse().ok()?;
            let name = name.trim();
            (pid != 0 && !matches!(name, "jdk.jcmd/sun.tools.jps.Jps" | "sun.tools.jps.Jps"))
                .then(|| (pid, name.to_owned()))
        })
        .collect()
}

pub fn recording_jvms() -> Result<BTreeSet<u32>> {
    let output = run_with_timeout(
        Command::new(jdk_tool("jcmd")).args(["0", "JFR.check"]),
        Duration::from_secs(5),
    )
    .context("jcmd JFR.check")?;
    // jcmd may fail to attach to one VM after reporting other VMs successfully.
    let recordings = parse_recordings(&String::from_utf8_lossy(&output.stdout));
    ensure!(
        output.status.success() || !recordings.is_empty(),
        "jcmd ({}): {}",
        output.status,
        output.stderr_lossy()
    );
    Ok(recordings)
}

fn parse_recordings(output: &str) -> BTreeSet<u32> {
    let mut pid = None;
    let mut recordings = BTreeSet::new();
    for line in output.lines().map(str::trim) {
        if let Some(n) = line.strip_suffix(':').and_then(|s| s.parse().ok()) {
            pid = Some(n);
        } else if line.starts_with("Recording ")
            && line.ends_with("(running)")
            && let Some(pid) = pid
        {
            recordings.insert(pid);
        }
    }
    recordings
}

pub fn tracy_endpoints() -> Result<BTreeMap<u32, SocketAddr>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 8086)).context("UDP 8086")?;
    // A client advertises every three seconds, even on a custom capture port.
    let announcements = receive_announcements(&socket, Duration::from_secs(4))?;
    Ok(announcements
        .into_iter()
        .filter(|(addr, _)| {
            let ip = addr.ip();
            // PIDs are host-local. Accept only senders on a local interface.
            !ip.is_unspecified()
                && !ip.is_multicast()
                && (ip.is_loopback() || UdpSocket::bind((ip, 0)).is_ok())
        })
        .map(|(addr, pid)| (pid, addr))
        .collect())
}

fn receive_announcements(
    socket: &UdpSocket,
    duration: Duration,
) -> Result<BTreeMap<SocketAddr, u32>> {
    let mut endpoints = BTreeMap::new();
    let deadline = Instant::now() + duration;
    // Large enough for any IPv4 UDP payload, including unrelated traffic on this port.
    let mut buffer = vec![0; 65536];
    while let Some(remaining) = deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
    {
        socket.set_read_timeout(Some(remaining))?;
        match socket.recv_from(&mut buffer) {
            Ok((len, sender)) => {
                if let Some((port, available, pid)) = announcement(&buffer[..len]) {
                    let addr = SocketAddr::new(sender.ip(), port);
                    if !available {
                        endpoints.remove(&addr);
                    } else if endpoints.len() < 1024 || endpoints.contains_key(&addr) {
                        endpoints.insert(addr, pid);
                    }
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => break,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(endpoints)
}

fn announcement(packet: &[u8]) -> Option<(u16, bool, u32)> {
    // Packed BroadcastMessage v3, matching the vendored TracyProtocol.hpp.
    if !(21..=84).contains(&packet.len())
        || packet[..2] != 3u16.to_le_bytes()
        || packet[4..8] != 83u32.to_le_bytes()
    {
        return None;
    }
    let port = u16::from_le_bytes(packet[2..4].try_into().ok()?);
    let active = i32::from_le_bytes(packet[16..20].try_into().ok()?);
    let pid = u32::try_from(u64::from_le_bytes(packet[8..16].try_into().ok()?)).ok()?;
    (port != 0 && pid != 0 && packet[20..].contains(&0)).then_some((port, active >= 0, pid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jps_omits_its_own_vm_and_preserves_jar_names() {
        let output = "4 jdk.jcmd/sun.tools.jps.Jps\n6 sun.tools.jps.Jps\n12 C:/a b/game.jar\r\n17\ninvalid\n";
        assert_eq!(
            parse_jps(output),
            [(12, "C:/a b/game.jar".into()), (17, String::new())].into()
        );
    }

    #[test]
    fn recording_tags_require_a_running_recording_for_that_pid() {
        let output = "1:\nNo available recordings.\n2:\nRecording 3: name=demo (running)\n3:\nRecording 1: name=slow (delayed)\n";
        assert_eq!(parse_recordings(output), [2].into());
    }

    #[test]
    fn tracy_uses_advertised_port_and_removes_withdrawn_clients() {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let send = |port: u16, active: i32| {
            let mut msg = vec![3, 0];
            msg.extend(port.to_le_bytes());
            msg.extend(83u32.to_le_bytes());
            msg.extend(42u64.to_le_bytes());
            msg.extend(active.to_le_bytes());
            msg.extend(b"game\0");
            sender.send_to(&msg, socket.local_addr().unwrap()).unwrap();
        };
        send(9010, 1);
        send(9010, 4);
        send(9011, 0);
        send(9011, -1);
        assert_eq!(
            receive_announcements(&socket, Duration::from_millis(50)).unwrap(),
            [((Ipv4Addr::LOCALHOST, 9010).into(), 42)].into()
        );
        assert!(announcement(&[3, 0]).is_none());
    }
}
