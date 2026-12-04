//! Machine facts probing and §3 tier decision, shared with the fit check's fixture seam
//! (`RAGON_FIT_FIXTURES`). Never reads host name, user name, serial number, MAC/IP address,
//! network interface, or volume path.

use crate::table::{FitTable, TableRow, Tier, version_ge};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Raw probed inputs before rounding and table evaluation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RawProbes {
    /// `"macos"`, `"linux"`, `"windows"`, or `"other"`.
    pub os: String,
    /// Numeric version for `min_os` checks (`"26.2"`, `"24.04"`, `"10.0.26100"`), no build string.
    pub os_version: Option<String>,
    /// Human OS label without build string (`"macOS 26.2"`, `"Ubuntu 24.04"`, `"Windows 11"`).
    pub os_display: String,
    pub cpu_brand: Option<String>,
    pub gpu_names: Vec<String>,
    pub pci_devices: Vec<String>,
    pub gpu_cores: Option<u32>,
    pub memory_bytes: Option<u64>,
    pub disk_free_gb: Option<u32>,
}

/// Sanitized machine facts and tier verdict (§3, §5.2, §7.4).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MachineFacts {
    pub os: String,
    pub os_version: Option<String>,
    /// Name and version without build string (§7.4: e.g. `"macOS 26.2"`, `"Ubuntu 24.04"`, `"Windows 11"`).
    pub os_display: String,
    /// Clean chip name (with `", N-core GPU"` on Apple silicon when known, §7.4).
    pub chip: String,
    pub gpu_cores: Option<u32>,
    /// Nominal rounded memory in GB (`None` when unreadable, `Some(0)` when under smallest step).
    pub memory_gb: Option<u32>,
    /// Display label (`"128 GB"`, `"under 16 GB"`, or `"memory not read"`).
    pub memory_label: String,
    pub disk_free_gb: Option<u32>,
    pub family_id: Option<String>,
    pub tier: Tier,
    pub reason_key: String,
}

/// Evaluates `RawProbes` against a `FitTable` to produce `MachineFacts` and the matched `TableRow`.
pub fn evaluate_facts<'a>(table: &'a FitTable, raw: &RawProbes) -> (MachineFacts, Option<&'a TableRow>) {
    let smallest = table.rules.nominal_sizes_gb.first().copied().unwrap_or(16);
    let memory_gb = raw.memory_bytes.map(|b| table.nominal_gb(b));
    let memory_label = match memory_gb {
        Some(0) => format!("under {smallest} GB"),
        Some(gb) => format!("{gb} GB"),
        None => "memory not read".to_string(),
    };

    let cpu_clean = raw
        .cpu_brand
        .as_deref()
        .map(clean_chip_name)
        .filter(|s| !s.is_empty());
    let cpu_for_match = cpu_clean.as_deref().unwrap_or("");
    let matched_fam = table.match_family(&raw.os, cpu_for_match, &raw.gpu_names, &raw.pci_devices);

    let mem_tier = memory_gb
        .filter(|&gb| gb > 0)
        .map(|gb| table.tier_for_gb(gb))
        .unwrap_or(Tier::Client);

    let mut tier = Tier::Client;
    let mut row = None;
    let reason_key = match matched_fam {
        None => {
            if cpu_for_match.trim_start().starts_with("Apple M") {
                "fc.client_chip_generation".to_string()
            } else {
                "fc.client_chip".to_string()
            }
        }
        Some(fam) if !fam.engine => {
            if fam.reason.as_deref() == Some("chip_generation") {
                "fc.client_chip_generation".to_string()
            } else {
                "fc.client_chip".to_string()
            }
        }
        Some(fam) => {
            let os_too_old = fam.min_os.as_deref().is_some_and(|min_os| {
                raw.os_version
                    .as_deref()
                    .is_none_or(|ver| !version_ge(ver, min_os))
            });
            if os_too_old {
                "fc.client_os".to_string()
            } else if memory_gb.is_none() {
                "fc.client_memory_unknown".to_string()
            } else if mem_tier == Tier::Client {
                if memory_gb == Some(48) {
                    "fc.client_memory_48".to_string()
                } else {
                    "fc.client_memory".to_string()
                }
            } else {
                tier = mem_tier;
                let gb = memory_gb.unwrap_or(0);
                row = table.find_row(&fam.id, gb, &raw.os);
                format!("fc.{}", tier.as_str())
            }
        }
    };

    let base_chip = if let Some(fam) = matched_fam
        && let Some(fam_gpu) = &fam.matcher.gpu_name
    {
        raw.gpu_names
            .first()
            .map(|g| sanitize_label(g))
            .filter(|g| !g.is_empty())
            .unwrap_or_else(|| {
                if fam.id == "nvidia-gb10" {
                    "NVIDIA GB10".to_string()
                } else {
                    sanitize_label(fam_gpu)
                }
            })
    } else {
        cpu_clean.unwrap_or_else(|| "unknown chip".to_string())
    };

    let chip = match raw.gpu_cores {
        Some(cores) if cores > 0 => format!("{base_chip}, {cores}-core GPU"),
        _ => base_chip,
    };

    let os_display = if raw.os_display.trim().is_empty() {
        default_os_name(&raw.os).to_string()
    } else {
        sanitize_label(&raw.os_display)
    };

    (
        MachineFacts {
            os: raw.os.clone(),
            os_version: raw.os_version.as_deref().map(sanitize_version).filter(|s| !s.is_empty()),
            os_display,
            chip,
            gpu_cores: raw.gpu_cores,
            memory_gb,
            memory_label,
            disk_free_gb: raw.disk_free_gb,
            family_id: matched_fam.map(|f| f.id.clone()),
            tier,
            reason_key,
        },
        row,
    )
}

/// Probes facts from `RAGON_FIT_FIXTURES` when set, otherwise from the local OS.
/// Also loads `<RAGON_FIT_FIXTURES>/fit-table.json` when present, else the embedded table.
pub fn probe_machine() -> Result<(FitTable, MachineFacts), String> {
    if let Some(dir) = std::env::var_os("RAGON_FIT_FIXTURES").filter(|v| !v.is_empty()) {
        let dir_path = Path::new(&dir);
        let table_file = dir_path.join("fit-table.json");
        let table = if table_file.is_file() {
            let text = std::fs::read_to_string(&table_file)
                .map_err(|e| format!("cannot read fixture fit-table.json: {e}"))?;
            FitTable::parse(&text)?
        } else {
            FitTable::embedded()
        };
        let raw = probe_fixture_dir(dir_path);
        let (facts, _) = evaluate_facts(&table, &raw);
        return Ok((table, facts));
    }
    let table = FitTable::embedded();
    let raw = probe_host_os();
    let (facts, _) = evaluate_facts(&table, &raw);
    Ok((table, facts))
}

/// Reads a fixture directory in either POSIX (`fit.sh`) or Windows JSON (`fit.ps1`) layout.
/// Planted identity files (`hostname`, `whoami`, `serial`, `ifconfig`, `home`, `bios.json`,
/// `computer.json`, `nic.json`, `totalphysical.json`, `user.json`) are never opened.
pub fn probe_fixture_dir(dir: &Path) -> RawProbes {
    if dir.join("os.json").is_file() || dir.join("cpu.json").is_file() || dir.join("memory.json").is_file() {
        return probe_windows_fixtures(dir);
    }
    probe_posix_fixtures(dir)
}

fn read_opt(dir: &Path, name: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(name)).ok()
}

fn probe_posix_fixtures(dir: &Path) -> RawProbes {
    let uname = read_opt(dir, "uname_s").unwrap_or_default();
    let os = match uname.trim() {
        s if s.starts_with("Darwin") => "macos",
        s if s.starts_with("Linux") => "linux",
        _ => "other",
    }
    .to_string();

    let (os_version, os_display) = if os == "macos" {
        let ver = read_opt(dir, "sw_vers")
            .and_then(|s| s.lines().next().map(sanitize_version))
            .filter(|s| !s.is_empty());
        let disp = match &ver {
            Some(v) => format!("macOS {v}"),
            None => "macOS".to_string(),
        };
        (ver, disp)
    } else {
        let rel = read_opt(dir, "os_release").unwrap_or_default();
        parse_os_release(&rel, &os)
    };

    let cpu_brand = if os == "macos" {
        read_opt(dir, "cpu_brand")
            .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
            .filter(|s| !s.is_empty())
    } else {
        let cpuinfo = read_opt(dir, "cpuinfo").unwrap_or_default();
        parse_cpuinfo_model(&cpuinfo).or_else(|| {
            let lscpu = read_opt(dir, "lscpu").unwrap_or_default();
            parse_lscpu_model(&lscpu)
        })
    };

    let gpu_names = if os == "linux" {
        read_opt(dir, "gpu_name")
            .into_iter()
            .flat_map(|s| s.lines().next().map(|l| l.trim().to_string()))
            .filter(|s| !s.is_empty())
            .collect()
    } else {
        Vec::new()
    };

    let pci_devices = if os == "linux" {
        read_opt(dir, "pci_devices")
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    } else {
        Vec::new()
    };

    let gpu_cores = if os == "macos" {
        read_opt(dir, "ioreg_agx").and_then(|s| parse_ioreg_gpu_cores(&s))
    } else {
        None
    };

    let memory_bytes = if os == "macos" {
        read_opt(dir, "memsize")
            .and_then(|s| s.lines().next()?.trim().parse::<u64>().ok())
    } else {
        let meminfo = read_opt(dir, "meminfo").unwrap_or_default();
        parse_meminfo_bytes(&meminfo, cpu_brand.as_deref(), || {
            read_opt(dir, "vram")
                .and_then(|s| s.lines().next()?.trim().parse::<u64>().ok())
                .unwrap_or(0)
        })
    };

    let disk_free_gb = read_opt(dir, "df").and_then(|s| parse_df_free_gb(&s));

    RawProbes {
        os,
        os_version,
        os_display,
        cpu_brand,
        gpu_names,
        pci_devices,
        gpu_cores,
        memory_bytes,
        disk_free_gb,
    }
}

fn probe_windows_fixtures(dir: &Path) -> RawProbes {
    let read_json = |name: &str| -> Option<Value> {
        let text = std::fs::read_to_string(dir.join(format!("{name}.json"))).ok()?;
        serde_json::from_str(&text).ok()
    };

    let os_obj = read_json("os");
    let caption = os_obj
        .as_ref()
        .and_then(|v| v.get("Caption"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let os_version = os_obj
        .as_ref()
        .and_then(|v| v.get("Version"))
        .and_then(Value::as_str)
        .map(sanitize_version)
        .filter(|s| !s.is_empty());
    let os_display = parse_windows_caption(caption);

    let cpu_brand = read_json("cpu").and_then(|v| match v {
        Value::Array(items) => items
            .first()
            .and_then(|i| i.get("Name"))
            .and_then(Value::as_str)
            .map(String::from),
        Value::Object(_) => v.get("Name").and_then(Value::as_str).map(String::from),
        _ => None,
    });

    let gpu_names = match read_json("gpu") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|i| i.get("Name").and_then(Value::as_str).map(String::from))
            .collect(),
        Some(Value::Object(obj)) => obj
            .get("Name")
            .and_then(Value::as_str)
            .map(|s| vec![s.to_string()])
            .unwrap_or_default(),
        _ => Vec::new(),
    };

    // §3.3: sum of Win32_PhysicalMemory.Capacity across modules (the GPU carve-out is included).
    let memory_bytes = read_json("memory").and_then(|v| {
        let items = match v {
            Value::Array(a) => a,
            other => vec![other],
        };
        let mut sum: u64 = 0;
        for item in items {
            let cap = item
                .get("Capacity")
                .and_then(|c| c.as_u64().or_else(|| c.as_f64().map(|f| f as u64)))
                .unwrap_or(0);
            sum = sum.saturating_add(cap);
        }
        (sum > 0).then_some(sum)
    });

    let disk_free_gb = read_json("disk")
        .and_then(|v| v.get("FreeBytes")?.as_f64())
        .map(|b| (b / 1_073_741_824.0).floor() as u32);

    RawProbes {
        os: "windows".to_string(),
        os_version,
        os_display,
        cpu_brand,
        gpu_names,
        pci_devices: Vec::new(),
        gpu_cores: None,
        memory_bytes,
        disk_free_gb,
    }
}

fn probe_host_os() -> RawProbes {
    if cfg!(target_os = "macos") {
        probe_host_macos()
    } else if cfg!(target_os = "linux") {
        probe_host_linux()
    } else if cfg!(target_os = "windows") {
        probe_host_windows()
    } else {
        RawProbes {
            os: "other".to_string(),
            os_display: "unknown OS".to_string(),
            ..RawProbes::default()
        }
    }
}

fn run_bounded(program: &str, args: &[&str]) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let out = child.wait_with_output().ok()?;
                return Some(String::from_utf8_lossy(&out.stdout).into_owned());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => return None,
        }
    }
}

fn probe_host_macos() -> RawProbes {
    let os_version = run_bounded("sw_vers", &["-productVersion"])
        .and_then(|s| s.lines().next().map(sanitize_version))
        .filter(|s| !s.is_empty());
    let os_display = match &os_version {
        Some(v) => format!("macOS {v}"),
        None => "macOS".to_string(),
    };
    let cpu_brand = run_bounded("sysctl", &["-n", "machdep.cpu.brand_string"])
        .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
        .filter(|s| !s.is_empty());
    let gpu_cores =
        run_bounded("ioreg", &["-rc", "AGXAccelerator"]).and_then(|s| parse_ioreg_gpu_cores(&s));
    let memory_bytes = run_bounded("sysctl", &["-n", "hw.memsize"])
        .and_then(|s| s.lines().next()?.trim().parse::<u64>().ok());
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_string());
    let disk_free_gb = run_bounded("df", &["-Pk", &home]).and_then(|s| parse_df_free_gb(&s));
    RawProbes {
        os: "macos".to_string(),
        os_version,
        os_display,
        cpu_brand,
        gpu_names: Vec::new(),
        pci_devices: Vec::new(),
        gpu_cores,
        memory_bytes,
        disk_free_gb,
    }
}

fn probe_host_linux() -> RawProbes {
    let rel = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let (os_version, os_display) = parse_os_release(&rel, "linux");
    let cpuinfo = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let cpu_brand = parse_cpuinfo_model(&cpuinfo)
        .or_else(|| run_bounded("lscpu", &[]).and_then(|s| parse_lscpu_model(&s)));
    let gpu_names = run_bounded("nvidia-smi", &["--query-gpu=name", "--format=csv,noheader"])
        .into_iter()
        .flat_map(|s| s.lines().next().map(|l| l.trim().to_string()))
        .filter(|s| !s.is_empty())
        .collect();

    let mut pci_devices = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/sys/bus/pci/devices") {
        for entry in entries.flatten() {
            let p = entry.path();
            if let (Ok(v), Ok(d)) = (
                std::fs::read_to_string(p.join("vendor")),
                std::fs::read_to_string(p.join("device")),
            ) {
                let v = v.trim().trim_start_matches("0x");
                let d = d.trim().trim_start_matches("0x");
                if !v.is_empty() && !d.is_empty() {
                    pci_devices.push(format!("{v}:{d}"));
                }
            }
        }
    }

    let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let memory_bytes = parse_meminfo_bytes(&meminfo, cpu_brand.as_deref(), || {
        let mut total = 0u64;
        if let Ok(cards) = std::fs::read_dir("/sys/class/drm") {
            for card in cards.flatten() {
                let name = card.file_name();
                if !name.to_string_lossy().starts_with("card") {
                    continue;
                }
                let p = card.path().join("device").join("mem_info_vram_total");
                if let Ok(s) = std::fs::read_to_string(p)
                    && let Ok(v) = s.trim().parse::<u64>()
                {
                    total = total.saturating_add(v);
                }
            }
        }
        total
    });

    let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_string());
    let disk_free_gb = run_bounded("df", &["-Pk", &home]).and_then(|s| parse_df_free_gb(&s));

    RawProbes {
        os: "linux".to_string(),
        os_version,
        os_display,
        cpu_brand,
        gpu_names,
        pci_devices,
        gpu_cores: None,
        memory_bytes,
        disk_free_gb,
    }
}

fn probe_host_windows() -> RawProbes {
    let script = concat!(
        "$ErrorActionPreference='SilentlyContinue';",
        "$o=Get-CimInstance -ClassName Win32_OperatingSystem -OperationTimeoutSec 5;",
        "$c=@(Get-CimInstance -ClassName Win32_Processor -OperationTimeoutSec 5)[0];",
        "$g=@(Get-CimInstance -ClassName Win32_VideoController -OperationTimeoutSec 5 | ForEach-Object { $_.Name });",
        "$m=0; foreach($x in @(Get-CimInstance -ClassName Win32_PhysicalMemory -OperationTimeoutSec 5)){ $m += [uint64]$x.Capacity };",
        "[pscustomobject]@{Caption=$o.Caption;Version=$o.Version;Cpu=$c.Name;Gpus=$g;Mem=$m} | ConvertTo-Json -Compress"
    );
    let Some(out) = run_bounded("powershell", &["-NoProfile", "-NonInteractive", "-Command", script])
    else {
        return RawProbes {
            os: "windows".to_string(),
            os_display: "Windows".to_string(),
            ..RawProbes::default()
        };
    };
    let Ok(v) = serde_json::from_str::<Value>(out.trim()) else {
        return RawProbes {
            os: "windows".to_string(),
            os_display: "Windows".to_string(),
            ..RawProbes::default()
        };
    };
    let caption = v.get("Caption").and_then(Value::as_str).unwrap_or("");
    let os_version = v
        .get("Version")
        .and_then(Value::as_str)
        .map(sanitize_version)
        .filter(|s| !s.is_empty());
    let os_display = parse_windows_caption(caption);
    let cpu_brand = v
        .get("Cpu")
        .and_then(Value::as_str)
        .map(String::from)
        .filter(|s| !s.is_empty());
    let gpu_names = match v.get("Gpus") {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect(),
        Some(Value::String(s)) if !s.is_empty() => vec![s.clone()],
        _ => Vec::new(),
    };
    let memory_bytes = v
        .get("Mem")
        .and_then(|m| m.as_u64().or_else(|| m.as_f64().map(|f| f as u64)))
        .filter(|&b| b > 0);
    RawProbes {
        os: "windows".to_string(),
        os_version,
        os_display,
        cpu_brand,
        gpu_names,
        pci_devices: Vec::new(),
        gpu_cores: None,
        memory_bytes,
        disk_free_gb: None,
    }
}

fn parse_os_release(rel: &str, os: &str) -> (Option<String>, String) {
    let mut name = None;
    let mut ver = None;
    for line in rel.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("NAME=") {
            name = Some(rest.trim_matches('"').trim().to_string());
        } else if let Some(rest) = line.strip_prefix("VERSION_ID=") {
            ver = Some(sanitize_version(rest.trim_matches('"')));
        }
    }
    let ver = ver.filter(|v| !v.is_empty());
    let name = name.map(|n| sanitize_label(&n)).filter(|n| !n.is_empty());
    let disp = match (&name, &ver) {
        (Some(n), Some(v)) => format!("{n} {v}"),
        (Some(n), None) => n.clone(),
        (None, Some(v)) => format!("{} {v}", default_os_name(os)),
        (None, None) => default_os_name(os).to_string(),
    };
    (ver, disp)
}

fn parse_windows_caption(caption: &str) -> String {
    let lower = caption.to_ascii_lowercase();
    if let Some(idx) = lower.find("windows ") {
        let after = &caption[idx + "windows ".len()..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            return format!("Windows {digits}");
        }
    }
    "Windows".to_string()
}

fn parse_cpuinfo_model(cpuinfo: &str) -> Option<String> {
    for line in cpuinfo.lines() {
        if let Some((k, v)) = line.split_once(':')
            && k.trim() == "model name"
        {
            let val = v.trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn parse_lscpu_model(lscpu: &str) -> Option<String> {
    for line in lscpu.lines() {
        if let Some(rest) = line.strip_prefix("Model name:") {
            let val = rest.trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn parse_ioreg_gpu_cores(ioreg: &str) -> Option<u32> {
    for line in ioreg.lines() {
        if let Some(idx) = line.find("\"gpu-core-count\"") {
            let after = &line[idx + "\"gpu-core-count\"".len()..];
            let digits: String = after
                .chars()
                .skip_while(|c| !c.is_ascii_digit())
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(n) = digits.parse::<u32>() {
                return Some(n);
            }
        }
    }
    None
}

fn parse_meminfo_bytes(
    meminfo: &str,
    cpu_brand: Option<&str>,
    read_vram: impl FnOnce() -> u64,
) -> Option<u64> {
    let mut kb = None;
    for line in meminfo.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let num: String = rest
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            kb = num.parse::<u64>().ok();
            break;
        }
    }
    let kb = kb?;
    let is_ryzen_ai_max = cpu_brand
        .is_some_and(|c| c.to_ascii_lowercase().contains("ryzen ai max"));
    let vram = if is_ryzen_ai_max { read_vram() } else { 0 };
    Some(kb.saturating_mul(1024).saturating_add(vram))
}

fn parse_df_free_gb(df: &str) -> Option<u32> {
    let mut avail_kb = None;
    for line in df.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 4
            && let Ok(v) = cols[cols.len() - 3].parse::<u64>()
        {
            avail_kb = Some(v);
        }
    }
    avail_kb.map(|kb| (kb / 1_048_576) as u32)
}

/// Cleans processor brand strings (`(R)`, `(TM)`, `w/ Radeon ...`) and strips non-label chars.
pub fn clean_chip_name(raw: &str) -> String {
    let mut s = raw
        .replace("(R)", "")
        .replace("(TM)", "")
        .replace("(tm)", "");
    if let Some(idx) = find_with_clause(&s) {
        s.truncate(idx);
    }
    let filtered = sanitize_label(&s);
    filtered.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_with_clause(s: &str) -> Option<usize> {
    let lower = s.to_ascii_lowercase();
    for pat in [" w/ ", "\tw/ "] {
        if let Some(idx) = lower.find(pat) {
            return Some(idx);
        }
    }
    None
}

fn sanitize_label(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '+' | '(' | ')' | '-'))
        .collect::<String>()
        .trim()
        .to_string()
}

fn sanitize_version(s: &str) -> String {
    s.trim()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect::<String>()
        .trim_matches('.')
        .to_string()
}

fn default_os_name(os: &str) -> &'static str {
    match os {
        "macos" => "macOS",
        "linux" => "Linux",
        "windows" => "Windows",
        _ => "unknown OS",
    }
}
