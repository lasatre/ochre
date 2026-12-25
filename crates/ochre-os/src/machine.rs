//! This computer's own name and what sort of computer it is.

use ochre_wire::machine::{MachineKind, shown_name};

/// The computer's name: never its domain, its user or an address. `None` when it has none.
pub fn name() -> Option<String> {
    #[cfg(windows)]
    let name = crate::win::machine::name();
    #[cfg(target_os = "linux")]
    let name = pretty_name(&std::fs::read_to_string("/etc/machine-info").unwrap_or_default())
        .or_else(host_name);
    #[cfg(all(unix, not(target_os = "linux")))]
    let name = host_name();
    shown_name(&name?)
}

/// `None` when the hardware does not say.
pub fn kind() -> Option<MachineKind> {
    static KIND: std::sync::OnceLock<Option<MachineKind>> = std::sync::OnceLock::new();
    *KIND.get_or_init(|| {
        #[cfg(windows)]
        {
            let (maker, product) = crate::win::machine::product();
            if is_virtual(&maker, &product) {
                return Some(MachineKind::Cloud);
            }
            crate::win::machine::role()
        }
        #[cfg(target_os = "linux")]
        {
            let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
            // WSL looks like a Hyper-V machine, and is on the desk all the same.
            if read("/proc/sys/kernel/osrelease")
                .to_lowercase()
                .contains("microsoft")
            {
                return None;
            }
            let dmi = |name: &str| read(&format!("/sys/class/dmi/id/{name}"));
            if is_virtual(&dmi("sys_vendor"), &dmi("product_name")) {
                return Some(MachineKind::Cloud);
            }
            chassis(dmi("chassis_type").trim())
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        None
    })
}

/// The kernel's name for the computer up to the first dot: what follows is its network's.
#[cfg(unix)]
fn host_name() -> Option<String> {
    let mut buffer = [0u8; 256];
    // SAFETY: the pointer and length describe `buffer`, which outlives the call.
    let done = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
    if done != 0 {
        return None;
    }
    let end = buffer.iter().position(|b| *b == 0)?;
    let full = String::from_utf8_lossy(&buffer[..end]).into_owned();
    Some(full.split('.').next().unwrap_or_default().to_owned())
}

/// `PRETTY_HOSTNAME` of `/etc/machine-info`, as systemd quotes it.
#[cfg(any(target_os = "linux", test))]
fn pretty_name(info: &str) -> Option<String> {
    let value = info
        .lines()
        .find_map(|line| line.trim().strip_prefix("PRETTY_HOSTNAME="))?
        .trim();
    let quoted = |q: char| value.strip_prefix(q).and_then(|v| v.strip_suffix(q));
    let name = if let Some(inner) = quoted('"') {
        let mut out = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            out.push(if c == '\\' { chars.next()? } else { c });
        }
        out
    } else {
        quoted('\'').unwrap_or(value).to_owned()
    };
    (!name.trim().is_empty()).then_some(name)
}

/// T3's `VIRTUALIZATION_MARKERS`. Hyper-V is known by its product: Surface has the same maker.
#[cfg(any(windows, target_os = "linux", test))]
fn is_virtual(maker: &str, product: &str) -> bool {
    const MARKERS: [&str; 18] = [
        "qemu",
        "kvm",
        "bochs",
        "vmware",
        "virtualbox",
        "innotek",
        "xen",
        "parallels",
        "amazon ec2",
        "google compute engine",
        "digitalocean",
        "hetzner",
        "linode",
        "vultr",
        "scaleway",
        "openstack",
        "cloud",
        "virtual machine",
    ];
    let both = format!("{maker} {product}").to_lowercase();
    MARKERS.iter().any(|marker| both.contains(marker))
}

/// The SMBIOS enclosure types (T3's `DMI_CHASSIS_KINDS`).
#[cfg(any(target_os = "linux", test))]
fn chassis(number: &str) -> Option<MachineKind> {
    Some(match number.parse::<u8>().ok()? {
        3..=7 | 13 | 15 | 16 | 35 => MachineKind::Desktop,
        8..=10 | 14 | 31 | 32 => MachineKind::Laptop,
        17..=24 | 28 => MachineKind::Server,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_is_the_computers_alone() {
        let name = name().expect("this computer has a name");
        assert!(!name.contains(['.', '\\', '/', '@']) || cfg!(target_os = "linux"));
    }

    #[test]
    fn a_pretty_name_is_read_as_systemd_writes_it() {
        let named = |text: &str| pretty_name(text);
        assert_eq!(
            named("# x\nICON_NAME=a\nPRETTY_HOSTNAME=\"Ada's \\\"box\\\"\"\n"),
            Some("Ada's \"box\"".into())
        );
        assert_eq!(named("PRETTY_HOSTNAME='box'"), Some("box".into()));
        assert_eq!(named("PRETTY_HOSTNAME=box"), Some("box".into()));
        assert_eq!(named("PRETTY_HOSTNAME=\"\""), None);
        assert_eq!(named(""), None);
    }

    #[test]
    fn the_kind_comes_from_the_enclosure_unless_there_is_none() {
        assert_eq!(chassis("10"), Some(MachineKind::Laptop));
        assert_eq!(chassis("3"), Some(MachineKind::Desktop));
        assert_eq!(chassis("23"), Some(MachineKind::Server));
        assert_eq!(chassis("1"), None);
        assert_eq!(chassis(""), None);
        assert!(is_virtual("Microsoft Corporation", "Virtual Machine"));
        assert!(!is_virtual("Microsoft Corporation", "Surface Laptop"));
    }
}
