//! Port parsing and conflict detection.
//!
//! The Python implementation only understood `"HOST:CONTAINER"` strings. This module
//! handles the full Compose grammar:
//!
//! * short syntax: `80`, `8080:80`, `127.0.0.1:8080:80`, `[::1]:8080:80`,
//!   `8000-8010:8000-8010`, `53:53/udp`,
//! * long syntax: `{target: 80, published: 8080, protocol: udp, host_ip: 127.0.0.1}`,
//! * plain integers (`- 3142`).
//!
//! Entries containing unresolved `${VARIABLES}` are kept for display but ignored by
//! the conflict analysis.

use std::fmt;

use crate::error::{DdfError, Result};
use crate::yaml::{self, Mapping, Value};

/// Transport protocol of a published port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Protocol {
    /// TCP (default).
    Tcp,
    /// UDP.
    Udp,
    /// SCTP.
    Sctp,
}

impl Protocol {
    /// Lower-case name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
            Self::Sctp => "sctp",
        }
    }

    /// Parse `tcp`/`udp`/`sctp` (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "tcp" => Some(Self::Tcp),
            "udp" => Some(Self::Udp),
            "sctp" => Some(Self::Sctp),
            _ => None,
        }
    }
}

/// Inclusive port range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortRange {
    /// First port.
    pub start: u16,
    /// Last port.
    pub end: u16,
}

impl PortRange {
    /// A range containing one port.
    pub fn single(p: u16) -> Self {
        Self { start: p, end: p }
    }

    /// Parse `8080` or `8000-8010`.
    pub fn parse(s: &str) -> Result<Self> {
        let num = |t: &str| -> Result<u16> {
            t.trim()
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or_else(|| DdfError::invalid(format!("invalid port number `{t}`")))
        };
        match s.split_once('-') {
            Some((a, b)) => {
                let (start, end) = (num(a)?, num(b)?);
                if start > end {
                    return Err(DdfError::invalid(format!("invalid port range `{s}`")));
                }
                Ok(Self { start, end })
            }
            None => Ok(Self::single(num(s)?)),
        }
    }

    /// Does the range contain `p`?
    pub fn contains(&self, p: u16) -> bool {
        self.start <= p && p <= self.end
    }

    /// Intersection with another range.
    pub fn overlap(&self, other: &Self) -> Option<Self> {
        let start = self.start.max(other.start);
        let end = self.end.min(other.end);
        (start <= end).then_some(Self { start, end })
    }
}

impl fmt::Display for PortRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.start == self.end {
            write!(f, "{}", self.start)
        } else {
            write!(f, "{}-{}", self.start, self.end)
        }
    }
}

/// One parsed `ports:` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortMapping {
    /// Text as written (or synthesised for the long syntax).
    pub raw: String,
    /// Bound host address, if any.
    pub host_ip: Option<String>,
    /// Published host port(s); `None` = ephemeral.
    pub host: Option<PortRange>,
    /// Container port(s).
    pub container: PortRange,
    /// Protocol.
    pub protocol: Protocol,
}

impl PortMapping {
    /// Does `port` appear on the host or container side (protocol filter optional)?
    pub fn involves(&self, port: u16, protocol: Option<Protocol>) -> bool {
        if protocol.is_some_and(|p| p != self.protocol) {
            return false;
        }
        self.host.is_some_and(|h| h.contains(port)) || self.container.contains(port)
    }

    /// Does the *host* side publish `port`?
    pub fn publishes(&self, port: u16) -> bool {
        self.host.is_some_and(|h| h.contains(port))
    }
}

/// Parse the short syntax.
pub fn parse_short(spec: &str) -> Result<PortMapping> {
    let raw = spec.trim();
    if raw.is_empty() {
        return Err(DdfError::invalid("empty port specification"));
    }
    if raw.contains('$') {
        return Err(DdfError::invalid(format!("port `{raw}` contains an unresolved variable")));
    }
    let (body, protocol) = match raw.rsplit_once('/') {
        Some((b, p)) => (
            b,
            Protocol::parse(p)
                .ok_or_else(|| DdfError::invalid(format!("unknown protocol `{p}` in `{raw}`")))?,
        ),
        None => (raw, Protocol::Tcp),
    };

    let bad = || DdfError::invalid(format!("cannot parse port specification `{raw}`"));
    let mut ip: Option<String> = None;
    let mut rest = body;
    if let Some(r) = body.strip_prefix('[') {
        let (addr, after) = r.split_once(']').ok_or_else(bad)?;
        ip = Some(addr.to_string());
        rest = after.strip_prefix(':').ok_or_else(bad)?;
    }
    let parts: Vec<&str> = rest.split(':').collect();
    let (host, container) = match (ip.is_some(), parts.as_slice()) {
        (_, [c]) => (None, *c),
        (_, [h, c]) => (Some(*h), *c),
        (false, [i, h, c]) => {
            ip = Some((*i).to_string());
            (Some(*h), *c)
        }
        _ => return Err(bad()),
    };
    let host = match host {
        Some(h) if !h.trim().is_empty() => Some(PortRange::parse(h)?),
        _ => None,
    };
    Ok(PortMapping {
        raw: raw.to_string(),
        host_ip: ip.filter(|s| !s.is_empty()),
        host,
        container: PortRange::parse(container)?,
        protocol,
    })
}

/// Parse a `ports:` item of any shape.
pub fn from_value(v: &Value) -> Result<PortMapping> {
    match v {
        Value::String(s) => parse_short(s),
        Value::Number(n) => parse_short(&n.to_string()),
        Value::Mapping(m) => {
            let get = |k: &str| m.get(k).and_then(yaml::scalar);
            let target =
                get("target").ok_or_else(|| DdfError::invalid("long-syntax port without `target`"))?;
            if target.contains('$') {
                return Err(DdfError::invalid("unresolved variable in port"));
            }
            let container = PortRange::parse(&target)?;
            let host = match get("published") {
                Some(p) if p.contains('$') => return Err(DdfError::invalid("unresolved variable in port")),
                Some(p) if !p.trim().is_empty() => Some(PortRange::parse(&p)?),
                _ => None,
            };
            let protocol = match get("protocol") {
                Some(p) => {
                    Protocol::parse(&p).ok_or_else(|| DdfError::invalid(format!("unknown protocol `{p}`")))?
                }
                None => Protocol::Tcp,
            };
            let host_ip = get("host_ip").filter(|s| !s.is_empty());
            let raw = format!(
                "{}{}{}/{}",
                host_ip.as_ref().map(|i| format!("{i}:")).unwrap_or_default(),
                host.map(|h| format!("{h}:")).unwrap_or_default(),
                container,
                protocol.as_str()
            );
            Ok(PortMapping { raw, host_ip, host, container, protocol })
        }
        _ => Err(DdfError::invalid("unsupported port entry")),
    }
}

/// One entry of a service's `ports:` list (parsed when possible).
#[derive(Debug, Clone)]
pub struct PortEntry {
    /// Display text.
    pub raw: String,
    /// Parsed form, `None` when the entry could not be understood.
    pub mapping: Option<PortMapping>,
}

/// All ports of one service.
#[derive(Debug, Clone)]
pub struct ServicePorts {
    /// Service name.
    pub service: String,
    /// `image:` of the service, if any.
    pub image: Option<String>,
    /// Entries in file order.
    pub entries: Vec<PortEntry>,
}

fn display_raw(v: &Value) -> String {
    yaml::scalar(v).unwrap_or_else(|| yaml::dump(v).map(|s| s.trim().replace('\n', " ")).unwrap_or_default())
}

/// Collect the ports of every service (services without ports are omitted).
pub fn service_ports(services: &Mapping) -> Vec<ServicePorts> {
    let mut out = Vec::new();
    for (name, svc) in services {
        let (Some(name), Some(svc)) = (name.as_str(), svc.as_mapping()) else { continue };
        let Some(list) = svc.get("ports").and_then(Value::as_sequence) else { continue };
        if list.is_empty() {
            continue;
        }
        let entries = list
            .iter()
            .map(|item| match from_value(item) {
                Ok(m) => PortEntry {
                    raw: if matches!(item, Value::Mapping(_)) { m.raw.clone() } else { display_raw(item) },
                    mapping: Some(m),
                },
                Err(_) => PortEntry { raw: display_raw(item), mapping: None },
            })
            .collect();
        out.push(ServicePorts {
            service: name.to_string(),
            image: svc.get("image").and_then(yaml::scalar),
            entries,
        });
    }
    out
}

/// One published host port (range) of a service.
#[derive(Debug, Clone)]
pub struct HostUse {
    /// Service name.
    pub service: String,
    /// Published range.
    pub range: PortRange,
    /// Protocol.
    pub protocol: Protocol,
    /// Bound address.
    pub host_ip: Option<String>,
    /// Display text of the entry.
    pub raw: String,
}

/// Flatten all published host ports.
pub fn host_uses(all: &[ServicePorts]) -> Vec<HostUse> {
    let mut out = Vec::new();
    for sp in all {
        for e in &sp.entries {
            if let Some(m) = &e.mapping {
                if let Some(range) = m.host {
                    out.push(HostUse {
                        service: sp.service.clone(),
                        range,
                        protocol: m.protocol,
                        host_ip: m.host_ip.clone(),
                        raw: e.raw.clone(),
                    });
                }
            }
        }
    }
    out
}

fn is_wildcard(ip: Option<&str>) -> bool {
    ip.map_or(true, |s| {
        let s = s.trim();
        s.is_empty() || s == "0.0.0.0" || s == "::" || s == "*"
    })
}

fn ips_overlap(a: Option<&str>, b: Option<&str>) -> bool {
    is_wildcard(a) || is_wildcard(b) || a.zip(b).is_some_and(|(x, y)| x.eq_ignore_ascii_case(y))
}

/// Two services (or entries) publishing the same host port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// The later service (the one that cannot start).
    pub service: String,
    /// The service that claimed the port first.
    pub other: String,
    /// The overlapping port(s).
    pub range: PortRange,
    /// Protocol.
    pub protocol: Protocol,
    /// Entry text of `service`.
    pub raw: String,
    /// Entry text of `other`.
    pub other_raw: String,
}

/// Find host-port conflicts. Each later entry is paired with the first earlier entry it
/// collides with, in file order - exactly what the Python tool reported.
pub fn find_conflicts(uses: &[HostUse]) -> Vec<Conflict> {
    let mut out = Vec::new();
    for (j, u) in uses.iter().enumerate() {
        let hit = uses[..j].iter().find_map(|e| {
            if e.protocol != u.protocol || !ips_overlap(e.host_ip.as_deref(), u.host_ip.as_deref()) {
                return None;
            }
            e.range.overlap(&u.range).map(|r| (e, r))
        });
        if let Some((first, range)) = hit {
            out.push(Conflict {
                service: u.service.clone(),
                other: first.service.clone(),
                range,
                protocol: u.protocol,
                raw: u.raw.clone(),
                other_raw: first.raw.clone(),
            });
        }
    }
    out
}

/// Parse a user supplied port such as `8080` or `53/udp`.
pub fn parse_query(s: &str) -> Result<(u16, Option<Protocol>)> {
    let (num, proto) = match s.split_once('/') {
        Some((n, p)) => {
            (n, Some(Protocol::parse(p).ok_or_else(|| DdfError::invalid(format!("unknown protocol `{p}`")))?))
        }
        None => (s, None),
    };
    let port = num
        .trim()
        .parse::<u16>()
        .map_err(|_| DdfError::invalid(format!("`{s}` is not a valid port number")))?;
    Ok((port, proto))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PortMapping {
        parse_short(s).unwrap()
    }

    #[test]
    fn short_syntax_variants() {
        let m = p("8080:80");
        assert_eq!(
            (m.host, m.container, m.protocol),
            (Some(PortRange::single(8080)), PortRange::single(80), Protocol::Tcp)
        );
        let m = p("53:53/udp");
        assert_eq!(m.protocol, Protocol::Udp);
        let m = p("80");
        assert_eq!(m.host, None);
        let m = p("127.0.0.1:8080:80");
        assert_eq!(m.host_ip.as_deref(), Some("127.0.0.1"));
        let m = p("[::1]:8080:80/tcp");
        assert_eq!(m.host_ip.as_deref(), Some("::1"));
        assert_eq!(m.host, Some(PortRange::single(8080)));
        let m = p("8000-8010:9000-9010");
        assert_eq!(m.host, Some(PortRange { start: 8000, end: 8010 }));
        let m = p("127.0.0.1::80");
        assert_eq!(m.host, None);
        assert_eq!(m.host_ip.as_deref(), Some("127.0.0.1"));
    }

    #[test]
    fn invalid_specs() {
        for s in [
            "",
            "abc",
            "80:abc",
            "1:2:3:4",
            "70000:80",
            "0:80",
            "8010-8000:80",
            "80/xyz",
            "${PORT}:80",
            "[::1:80",
        ] {
            assert!(parse_short(s).is_err(), "{s}");
        }
    }

    #[test]
    fn long_syntax_and_numbers() {
        let v = yaml::parse("{target: 80, published: 8080, protocol: udp, host_ip: 10.0.0.1}").unwrap();
        let m = from_value(&v).unwrap();
        assert_eq!(m.host, Some(PortRange::single(8080)));
        assert_eq!(m.protocol, Protocol::Udp);
        assert_eq!(m.raw, "10.0.0.1:8080:80/udp");
        let v = yaml::parse("3142").unwrap();
        assert_eq!(from_value(&v).unwrap().container, PortRange::single(3142));
        assert!(from_value(&yaml::parse("{published: 1}").unwrap()).is_err());
    }

    #[test]
    fn involvement_checks_both_sides_and_protocol() {
        let m = p("8080:80");
        assert!(m.involves(80, None) && m.involves(8080, None));
        assert!(!m.involves(81, None));
        assert!(!m.involves(80, Some(Protocol::Udp)));
        assert!(m.publishes(8080) && !m.publishes(80));
    }

    fn compose(yaml_text: &str) -> Vec<ServicePorts> {
        let v = yaml::parse(yaml_text).unwrap();
        service_ports(v.get("services").unwrap().as_mapping().unwrap())
    }

    #[test]
    fn detects_the_example_from_the_readme() {
        let all = compose("services:\n  web:\n    ports: ['8080:80']\n  api:\n    ports: ['8080:8000']\n  db:\n    ports: ['5432:5432']\n");
        let c = find_conflicts(&host_uses(&all));
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].service.as_str(), c[0].other.as_str()), ("api", "web"));
        assert_eq!(c[0].range, PortRange::single(8080));
    }

    #[test]
    fn udp_and_tcp_do_not_collide_but_same_protocol_does() {
        let all = compose("services:\n  a:\n    ports: ['53:53/udp']\n  b:\n    ports: ['53:53/tcp']\n  c:\n    ports: ['53:5353/udp']\n");
        let c = find_conflicts(&host_uses(&all));
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].service.as_str(), c[0].protocol), ("c", Protocol::Udp));
    }

    #[test]
    fn distinct_host_ips_do_not_collide_but_wildcards_do() {
        let all = compose("services:\n  a:\n    ports: ['127.0.0.1:80:80']\n  b:\n    ports: ['127.0.0.2:80:80']\n  c:\n    ports: ['80:80']\n");
        let c = find_conflicts(&host_uses(&all));
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].service, "c");
        assert_eq!(c[0].other, "a");
    }

    #[test]
    fn ranges_overlap() {
        let all =
            compose("services:\n  a:\n    ports: ['8000-8010:8000-8010']\n  b:\n    ports: ['8005:80']\n");
        let c = find_conflicts(&host_uses(&all));
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].range, PortRange::single(8005));
    }

    #[test]
    fn variables_and_ephemeral_ports_are_ignored() {
        let all =
            compose("services:\n  a:\n    ports: ['${P}:80', '80']\n  b:\n    ports: ['${P}:80', '80']\n");
        assert!(find_conflicts(&host_uses(&all)).is_empty());
        // assert_eq!(find_conflicts(&host_uses(&all)), [] as [ports::Conflict; 0]);
        assert!(all[0].entries[0].mapping.is_none());
        assert_eq!(all[0].entries[0].raw, "${P}:80");
    }

    #[test]
    fn mixed_entries_in_one_service_are_all_analysed() {
        // The Python tool skipped a whole service if *any* entry lacked a colon.
        let all = compose("services:\n  a:\n    ports: ['3000', '8080:80']\n  b:\n    ports: ['8080:80']\n");
        let c = find_conflicts(&host_uses(&all));
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn query_parsing() {
        assert_eq!(parse_query("8080").unwrap(), (8080, None));
        assert_eq!(parse_query("53/udp").unwrap(), (53, Some(Protocol::Udp)));
        assert!(parse_query("x").is_err());
        assert!(parse_query("99999").is_err());
    }

    #[test]
    fn range_display() {
        assert_eq!(PortRange { start: 1, end: 3 }.to_string(), "1-3");
        assert_eq!(PortRange::single(7).to_string(), "7");
    }
}
