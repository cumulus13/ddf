//! End-of-life hints for well-known base images.
//!
//! A small **static, best-effort** table (verify against <https://endoflife.date> before relying on it).
//! Used by `ddf search -i` to flag `ubuntu:18.04`, `node:16`, `alpine:3.17`, ... 🪦.

/// `(year, month, day)`.
pub type Date = (i32, u32, u32);

/// Days since 1970-01-01 (proleptic Gregorian).
pub fn days_from_civil(d: Date) -> i64 {
    let (y, m, day) = (i64::from(d.0), i64::from(d.1), i64::from(d.2));
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of [`days_from_civil`].
pub fn civil_from_days(z: i64) -> Date {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        i32::try_from(if m <= 2 { y + 1 } else { y }).unwrap_or(1970),
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

/// Today (UTC).
pub fn today() -> Date {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    civil_from_days(secs.div_euclid(86_400))
}

/// `YYYY-MM-DD`.
pub fn fmt(d: Date) -> String {
    format!("{:04}-{:02}-{:02}", d.0, d.1, d.2)
}

/// Parse `YYYY-MM-DD`.
pub fn parse_date(s: &str) -> Option<Date> {
    let mut it = s.trim().splitn(3, '-');
    let (y, m, d) = (it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?.parse().ok()?);
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then_some((y, m, d))
}

/// Support state of an image release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Support ended on this date.
    Eol(Date),
    /// Support ends within 90 days.
    Soon(Date, i64),
}

impl Status {
    /// Short badge text.
    pub fn badge(self) -> String {
        match self {
            Self::Eol(d) => format!("🪦 EOL {}", fmt(d)),
            Self::Soon(d, n) => format!("⏳ EOL in {n}d ({})", fmt(d)),
        }
    }
}

// (image, cycle, end of support). Cycle is `major` or `major.minor` as the image tags use it.
const TABLE: &[(&str, &str, &str)] = &[
    ("ubuntu", "14.04", "2019-04-30"),
    ("ubuntu", "16.04", "2021-04-30"),
    ("ubuntu", "18.04", "2023-05-31"),
    ("ubuntu", "20.04", "2025-05-31"),
    ("ubuntu", "22.04", "2027-04-30"),
    ("ubuntu", "24.04", "2029-04-30"),
    ("debian", "8", "2020-06-30"),
    ("debian", "9", "2022-06-30"),
    ("debian", "10", "2024-06-30"),
    ("debian", "11", "2026-08-31"),
    ("debian", "12", "2028-06-30"),
    ("debian", "13", "2030-06-30"),
    ("alpine", "3.12", "2022-05-01"),
    ("alpine", "3.13", "2022-11-01"),
    ("alpine", "3.14", "2023-05-01"),
    ("alpine", "3.15", "2023-11-01"),
    ("alpine", "3.16", "2024-05-23"),
    ("alpine", "3.17", "2024-11-22"),
    ("alpine", "3.18", "2025-05-09"),
    ("alpine", "3.19", "2025-11-01"),
    ("alpine", "3.20", "2026-04-01"),
    ("alpine", "3.21", "2026-11-01"),
    ("alpine", "3.22", "2027-05-01"),
    ("node", "10", "2021-04-30"),
    ("node", "12", "2022-04-30"),
    ("node", "14", "2023-04-30"),
    ("node", "16", "2023-09-11"),
    ("node", "18", "2025-04-30"),
    ("node", "20", "2026-04-30"),
    ("node", "22", "2027-04-30"),
    ("node", "24", "2028-04-30"),
    ("python", "3.6", "2021-12-23"),
    ("python", "3.7", "2023-06-27"),
    ("python", "3.8", "2024-10-07"),
    ("python", "3.9", "2025-10-31"),
    ("python", "3.10", "2026-10-31"),
    ("python", "3.11", "2027-10-31"),
    ("python", "3.12", "2028-10-31"),
    ("php", "7.4", "2022-11-28"),
    ("php", "8.0", "2023-11-26"),
    ("php", "8.1", "2025-12-31"),
    ("php", "8.2", "2026-12-31"),
    ("php", "8.3", "2027-12-31"),
    ("centos", "6", "2020-11-30"),
    ("centos", "7", "2024-06-30"),
    ("centos", "8", "2021-12-31"),
    ("postgres", "9.6", "2021-11-11"),
    ("postgres", "10", "2022-11-10"),
    ("postgres", "11", "2023-11-09"),
    ("postgres", "12", "2024-11-14"),
    ("postgres", "13", "2025-11-13"),
    ("postgres", "14", "2026-11-12"),
    ("postgres", "15", "2027-11-11"),
    ("postgres", "16", "2028-11-09"),
    ("mysql", "5.7", "2023-10-31"),
    ("mysql", "8.0", "2026-04-30"),
];

const CODENAMES: &[(&str, &str, &str)] = &[
    ("ubuntu", "xenial", "16.04"),
    ("ubuntu", "bionic", "18.04"),
    ("ubuntu", "focal", "20.04"),
    ("ubuntu", "jammy", "22.04"),
    ("ubuntu", "noble", "24.04"),
    ("debian", "jessie", "8"),
    ("debian", "stretch", "9"),
    ("debian", "buster", "10"),
    ("debian", "bullseye", "11"),
    ("debian", "bookworm", "12"),
    ("debian", "trixie", "13"),
];

/// The release number named by `tag` (`22.04-slim` → `22.04`, `jammy` → `22.04`).
fn cycles(image: &str, tag: &str) -> Vec<String> {
    let t = tag.to_ascii_lowercase();
    let mut out = Vec::new();
    for (img, name, cycle) in CODENAMES {
        if *img == image && t.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == *name) {
            out.push((*cycle).to_string());
        }
    }
    let t = t.strip_prefix('v').unwrap_or(&t);
    let nums: String = t.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let parts: Vec<&str> = nums.split('.').filter(|p| !p.is_empty()).collect();
    if let Some(major) = parts.first() {
        out.push((*major).to_string());
        if let Some(minor) = parts.get(1) {
            out.push(format!("{major}.{minor}"));
        }
    }
    out
}

/// Support status of `image:tag` on `today`; `None` when unknown or still comfortably supported.
pub fn status(image: &str, tag: &str, today: Date) -> Option<Status> {
    let name = image.rsplit('/').next().unwrap_or(image).to_ascii_lowercase();
    let cands = cycles(&name, tag);
    // prefer the most specific cycle (major.minor) present in the table
    let mut best: Option<Date> = None;
    for c in cands.iter().rev() {
        if let Some((_, _, d)) = TABLE.iter().find(|(i, cy, _)| *i == name && cy == c) {
            best = parse_date(d);
            break;
        }
    }
    let end = best?;
    let left = days_from_civil(end) - days_from_civil(today);
    if left < 0 {
        Some(Status::Eol(end))
    } else if left <= 90 {
        Some(Status::Soon(end, left))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Date = (2026, 12, 30);

    #[test]
    fn calendar_round_trips() {
        for d in [(1970, 1, 1), (2000, 2, 29), (2024, 12, 31), (2026, 12, 30), (1999, 12, 31)] {
            assert_eq!(civil_from_days(days_from_civil(d)), d);
        }
        assert_eq!(days_from_civil((1970, 1, 2)), 1);
        assert_eq!(days_from_civil((2026, 12, 30)) - days_from_civil((2026, 12, 1)), 29);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert!(today().0 >= 2025);
        assert_eq!(parse_date("2026-04-30"), Some((2026, 4, 30)));
        assert_eq!(parse_date("2026-13-01"), None);
        assert_eq!(fmt((2026, 4, 3)), "2026-04-03");
    }

    #[test]
    fn known_releases() {
        assert_eq!(status("ubuntu", "18.04", T), Some(Status::Eol((2023, 5, 31))));
        assert_eq!(status("library/ubuntu", "20.04", T), Some(Status::Eol((2025, 5, 31))));
        assert_eq!(status("ubuntu", "22.04", T), None, "supported until 2027");
        assert_eq!(status("ubuntu", "focal", T), Some(Status::Eol((2025, 5, 31))), "codename");
        assert_eq!(status("debian", "bullseye-slim", T), Some(Status::Eol((2026, 8, 31))));
        assert_eq!(status("debian", "12", T), None);
        assert_eq!(status("alpine", "3.17.2", T), Some(Status::Eol((2024, 11, 22))));
        assert_eq!(status("alpine", "3.22", T), None);
        assert_eq!(status("node", "16-alpine", T), Some(Status::Eol((2023, 9, 11))));
        assert_eq!(status("node", "v18.20.1", T), Some(Status::Eol((2025, 4, 30))));
        assert_eq!(status("python", "3.8-slim", T), Some(Status::Eol((2024, 10, 7))));
        assert_eq!(status("python", "3.9", T), Some(Status::Eol((2025, 10, 31))));
        assert_eq!(status("python", "3.13", T), None, "unknown cycle: no claim");
        assert_eq!(status("php", "8.2-fpm", T), Some(Status::Soon((2026, 12, 31), 1)));
        assert_eq!(status("ghcr.io/me/myapp", "1.0", T), None);
        assert_eq!(status("ubuntu", "latest", T), None);
        assert_eq!(status("ubuntu", "", T), None);
    }

    #[test]
    fn badges() {
        assert_eq!(Status::Eol((2023, 5, 31)).badge(), "🪦 EOL 2023-05-31");
        assert_eq!(Status::Soon((2026, 12, 31), 1).badge(), "⏳ EOL in 1d (2026-12-31)");
    }
}
