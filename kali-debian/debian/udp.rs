
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

const OPENVPN_DIR: &str = "/etc/openvpn/client";
const AUTH_DEST: &str = "/etc/openvpn/client/auth.txt";
const RESOLV_CONF: &str = "/etc/resolv.conf";
const KILLSWITCH_SCRIPT: &str = "/etc/openvpn/client/vpn-killswitch.sh";
const KILLSWITCH_SERVICE: &str = "/etc/systemd/system/vpn-killswitch.service";
const DNS_VPN: &str = "10.96.0.1";

fn run(cmd: &str, args: &[&str]) -> (bool, String, String) {
    match Command::new(cmd).args(args).output() {
        Ok(o) => (
            o.status.success(),
                  String::from_utf8_lossy(&o.stdout).to_string(),
                  String::from_utf8_lossy(&o.stderr).to_string(),
        ),
        Err(e) => (false, String::new(), format!("failed to run {}: {}", cmd, e)),
    }
}

fn run_ok(cmd: &str, args: &[&str]) -> bool {
    run(cmd, args).0
}

fn must(cmd: &str, args: &[&str], label: &str) -> bool {
    let (ok, out, err) = run(cmd, args);
    if ok {
        println!("  [OK] {}", label);
        true
    } else {
        println!("  [FAIL] {}", label);
        if !out.trim().is_empty() {
            println!("         stdout: {}", out.trim());
        }
        if !err.trim().is_empty() {
            println!("         stderr: {}", err.trim());
        }
        false
    }
}

fn die(msg: &str) -> ! {
    println!("\nERROR: {}", msg);
    println!("Installer stopped. No further changes were made.");
    std::process::exit(1);
}

fn prompt(label: &str) -> String {
    print!("{}: ", label);
    io::stdout().flush().unwrap();
    let mut s = String::new();
    io::stdin().read_line(&mut s).expect("failed to read input");
    s.trim().to_string()
}

fn confirm(label: &str) -> bool {
    let ans = prompt(&format!("{} [y/N]", label));
    ans.eq_ignore_ascii_case("y") || ans.eq_ignore_ascii_case("ya")
}

fn validate_ovpn_name(path: &Path) -> Result<(), String> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let lower = name.to_lowercase();

    if !lower.ends_with(".ovpn") {
        return Err(format!("file must have .ovpn extension (got: {})", name));
    }
    if !lower.contains("protonvpn") {
        return Err(format!("filename must contain 'protonvpn' (got: {})", name));
    }
    if !lower.contains("udp") {
        return Err(format!("filename must contain 'udp' (got: {})", name));
    }
    Ok(())
}

struct OvpnInfo {
    remotes: Vec<(String, String)>,
}

fn validate_ovpn_content(path: &Path) -> Result<OvpnInfo, String> {
    let content = fs::read_to_string(path)
    .map_err(|e| format!("failed to read file: {}", e))?;

    let mut has_client = false;
    let mut has_dev_tun = false;
    let mut has_proto_udp = false;
    let mut has_ca = false;
    let mut has_tls_crypt = false;
    let mut remotes: Vec<(String, String)> = Vec::new();

    for line in content.lines() {
        let l = line.trim();
        if l == "client" { has_client = true; }
        if l == "dev tun" { has_dev_tun = true; }
        if l == "proto udp" { has_proto_udp = true; }
        if l.starts_with("<ca>") { has_ca = true; }
        if l.starts_with("<tls-crypt>") { has_tls_crypt = true; }

        if l.starts_with("remote ") {
            let parts: Vec<&str> = l.split_whitespace().collect();
            if parts.len() >= 3 {
                let ip = parts[1].to_string();
                let port = parts[2].to_string();
                if !remotes.iter().any(|(i, p)| i == &ip && p == &port) {
                    remotes.push((ip, port));
                }
            }
        }
    }

    if !has_client { return Err("file does not contain 'client'".into()); }
    if !has_dev_tun { return Err("file does not contain 'dev tun'".into()); }
    if !has_proto_udp { return Err("file does not contain 'proto udp'".into()); }
    if !has_ca { return Err("file does not contain <ca> block".into()); }
    if !has_tls_crypt { return Err("file does not contain <tls-crypt> block".into()); }
    if remotes.is_empty() { return Err("file does not contain any 'remote <IP> <PORT>' line".into()); }

    Ok(OvpnInfo { remotes })
}

fn validate_auth(path: &Path) -> Result<(), String> {
    let content = fs::read_to_string(path)
    .map_err(|e| format!("failed to read auth.txt: {}", e))?;
    let lines: Vec<&str> = content.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.len() != 2 {
        return Err(format!(
            "auth.txt must contain exactly 2 non-empty lines (username & password), got {}",
                           lines.len()
        ));
    }
    Ok(())
}

fn require_root() {
    let (_, uid, _) = run("id", &["-u"]);
    if uid.trim() != "0" {
        die("installer must be run as root (sudo ./udp)");
    }
}

fn tun0_exists() -> bool {
    let (ok, out, _) = run("ip", &["link", "show", "tun0"]);
    ok && out.contains("tun0")
}

fn wait_tun0(timeout_secs: u64) -> bool {
    let mut elapsed = 0;
    while elapsed < timeout_secs {
        if tun0_exists() {
            return true;
        }
        sleep(Duration::from_secs(2));
        elapsed += 2;
        print!(".");
        io::stdout().flush().unwrap();
    }
    println!();
    false
}

fn main() {
    require_root();

    let ovpn_input = prompt("Path to .ovpn file");
    let ovpn_path = PathBuf::from(&ovpn_input);
    if !ovpn_path.is_file() {
        die(&format!("file not found: {}", ovpn_input));
    }
    if let Err(e) = validate_ovpn_name(&ovpn_path) {
        die(&format!("filename validation failed: {}", e));
    }
    let info = match validate_ovpn_content(&ovpn_path) {
        Ok(i) => i,
        Err(e) => die(&format!("content validation failed: {}", e)),
    };
    println!("  [OK] .ovpn file is valid ({} remote entries found)", info.remotes.len());

    let auth_input = prompt("Path to auth.txt file");
    let auth_path = PathBuf::from(&auth_input);
    if !auth_path.is_file() {
        die(&format!("file not found: {}", auth_input));
    }
    if let Err(e) = validate_auth(&auth_path) {
        die(&format!("auth.txt validation failed: {}", e));
    }
    println!("  [OK] auth.txt is valid");

    let stem = ovpn_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let conf_name = format!("{}.conf", stem);
    let conf_dest = format!("{}/{}", OPENVPN_DIR, conf_name);
    let service_name = format!("openvpn-client@{}", stem);

    println!("\nSummary:");
    println!("   config destination : {}", conf_dest);
    println!("   auth destination   : {}", AUTH_DEST);
    println!("   VPN service        : {}", service_name);
    println!("   remote server      : {:?}", info.remotes);

    if !confirm("\nProceed with installation?") {
        println!("Cancelled.");
        return;
    }

    if !Path::new(OPENVPN_DIR).is_dir() {
        die(&format!("directory does not exist: {}", OPENVPN_DIR));
    }

    if Path::new(&conf_dest).exists() {
        die(&format!("destination file already exists: {}", conf_dest));
    }
    if Path::new(AUTH_DEST).exists() {
        die(&format!("destination file already exists: {}", AUTH_DEST));
    }

    if tun0_exists() {
        die("tun0 already exists - a VPN is currently running. Stop it first.");
    }

    println!("\nStep 1: Copy files...");
    if !must("cp", &[ovpn_path.to_str().unwrap(), &conf_dest], "copy .ovpn -> .conf") {
        die("copy config failed");
    }
    if !must("cp", &[auth_path.to_str().unwrap(), AUTH_DEST], "copy auth.txt") {
        die("copy auth failed");
    }

    println!("\nStep 2: Insert auth-user-pass directive...");
    let conf_content = fs::read_to_string(&conf_dest).unwrap_or_default();
    if !conf_content.contains("auth-user-pass") {
        let mut new_content = String::new();
        let mut inserted = false;
        for line in conf_content.lines() {
            new_content.push_str(line);
            new_content.push('\n');
            if !inserted && line.trim() == "remote-cert-tls server" {
                new_content.push_str(&format!("auth-user-pass {}\n", AUTH_DEST));
                inserted = true;
            }
        }
        if !inserted {
            new_content.push_str(&format!("auth-user-pass {}\n", AUTH_DEST));
        }
        fs::write(&conf_dest, new_content).expect("failed to write conf");
        println!("  [OK] auth-user-pass directive added");
    } else {
        println!("  [SKIP] auth-user-pass already present");
    }

    println!("\nStep 3: Set auth.txt permissions...");
    if !must("chmod", &["600", AUTH_DEST], "chmod 600 auth.txt") {
        die("chmod failed");
    }

    println!("\nStep 4: Enable and start VPN...");
    if !must("systemctl", &["enable", &service_name], "enable VPN service") {
        die("enable failed");
    }
    if !must("systemctl", &["start", &service_name], "start VPN service") {
        die("start failed");
    }

    println!("\nStep 5: Waiting for tun0 (max 30s)...");
    if !wait_tun0(30) {
        println!("  [FAIL] tun0 did not appear. Rolling back: stopping VPN.");
        run("systemctl", &["stop", &service_name]);
        die("VPN failed to connect. Check: sudo journalctl -u <service> -n 50");
    }
    println!("  [OK] tun0 is up");

    println!("\nStep 6: Verifying routing...");
    let (_, r1, _) = run("ip", &["route", "show", "dev", "tun0"]);
    let (_, r2, _) = run("ip", &["route"]);
    println!("--- ip route show dev tun0 ---\n{}", r1.trim());
    println!("--- ip route ---\n{}", r2.trim());

    println!("\nStep 7: Replacing resolv.conf with {}...", DNS_VPN);
    let resolv_content = format!("# Locked manually - ProtonVPN DNS\nnameserver {}\n", DNS_VPN);
    if let Err(e) = fs::write(RESOLV_CONF, resolv_content) {
        die(&format!("failed to write resolv.conf: {}", e));
    }
    println!("  [OK] resolv.conf written");

    println!("\nStep 8: Locking resolv.conf...");
    if !must("chattr", &["+i", RESOLV_CONF], "chattr +i resolv.conf") {
        die("chattr failed - resolv.conf NOT locked");
    }

    println!("\nStep 9: Verifying lock...");
    let (ok, out, _) = run("lsattr", &[RESOLV_CONF]);
    if !ok || !out.contains('i') {
        die("lsattr verification failed - resolv.conf not locked");
    }
    println!("  [OK] lsattr: {}", out.trim());

    println!("\nStep 10: Creating killswitch script...");
    let mut ips: Vec<String> = Vec::new();
    for (ip, _) in &info.remotes {
        if !ips.contains(ip) {
            ips.push(ip.clone());
        }
    }
    let ip_list = ips.join(" ");

    let script = format!(
        r#"#!/bin/bash
        # ProtonVPN Killswitch - Debian 13
        # Auto-generated by udp.rs
        set -e
        VPN_IPS="{ips}"
        VPN_IF="tun0"

        case "$1" in
        start)
    echo "[killswitch] installing rules..."
    iptables -F
    iptables -X
    iptables -P INPUT   DROP
    iptables -P FORWARD DROP
    iptables -P OUTPUT  DROP
    iptables -A INPUT  -i lo -j ACCEPT
    iptables -A OUTPUT -o lo -j ACCEPT
    iptables -A INPUT  -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT
    iptables -A OUTPUT -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT
    for ip in $VPN_IPS; do
        iptables -A OUTPUT -d "$ip" -j ACCEPT
        done
        iptables -A OUTPUT -o "$VPN_IF" -j ACCEPT
        iptables -A INPUT  -i "$VPN_IF" -j ACCEPT
        iptables -A OUTPUT -p udp --sport 68 --dport 67 -j ACCEPT
        iptables -A INPUT  -p udp --sport 67 --dport 68 -j ACCEPT
        echo "[killswitch] done. internet only via $VPN_IF."
        ;;
    stop)
    echo "[killswitch] clearing rules..."
    iptables -F
    iptables -X
    iptables -P INPUT   ACCEPT
    iptables -P FORWARD ACCEPT
    iptables -P OUTPUT  ACCEPT
    echo "[killswitch] done. internet restored."
    ;;
    status)
    iptables -L -n -v --line-numbers
    ;;
    *)
    echo "Usage: $0 {{start|stop|status}}"
    exit 1
    ;;
    esac
    "#,
    ips = ip_list
    );

    if let Err(e) = fs::write(KILLSWITCH_SCRIPT, script) {
        die(&format!("failed to write killswitch script: {}", e));
    }
    if !must("chmod", &["755", KILLSWITCH_SCRIPT], "chmod 755 killswitch script") {
        die("chmod failed");
    }

    println!("\nStep 11: Creating systemd service...");
    let service_content = format!(
        r#"[Unit]
        Description=Kill switch ProtonVPN (iptables)
    After=network-online.target
    Wants=network-online.target

    [Service]
    Type=oneshot
    RemainAfterExit=yes
    ExecStart={script} start
    ExecStop={script} stop

    [Install]
    WantedBy=multi-user.target
    "#,
    script = KILLSWITCH_SCRIPT
    );

    if let Err(e) = fs::write(KILLSWITCH_SERVICE, service_content) {
        die(&format!("failed to write service file: {}", e));
    }
    if !must("systemctl", &["daemon-reload"], "systemctl daemon-reload") {
        die("daemon-reload failed");
    }

    println!("\nStep 12: Enable and start killswitch...");
    if !must("systemctl", &["enable", "vpn-killswitch.service"], "enable killswitch") {
        die("enable failed");
    }
    if !must("systemctl", &["start", "vpn-killswitch.service"], "start killswitch") {
        die("start failed");
    }

    println!("\nStep 13: Final verification...");
    let (ok, out, _) = run("curl", &["-s", "--max-time", "8", "https://ipinfo.io/ip"]);
    if ok && !out.trim().is_empty() {
        println!("  [OK] internet via VPN: {}", out.trim());
    } else {
        println!("  [WARN] curl failed (DNS may not be ready yet, test manually)");
    }

    let (ok, out, _) = run(
        "curl",
        &["-s", "--max-time", "5", "--interface", "wlp0s20f3", "https://ipinfo.io/ip"],
    );
    if ok && !out.trim().is_empty() {
        println!("  [WARN] WiFi is NOT blocked. Output: {}", out.trim());
    } else {
        println!("  [OK] WiFi is blocked (no leak)");
    }

    println!("\n[OK] Install Complete");
}
