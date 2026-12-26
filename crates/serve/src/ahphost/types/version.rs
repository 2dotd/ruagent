//! Hand-written companion: protocol version negotiation (Go
//! `version.generated.go`).

/// Go `ahptypes.ProtocolVersion`: the protocol revision this build speaks.
pub const PROTOCOL_VERSION: &str = "1.1.0";

/// Go `ahptypes.SupportedProtocolVersions`: released compatibility
/// baselines, most-preferred-first. A fresh copy per call (Go copies the
/// unexported backing slice).
pub fn supported_protocol_versions() -> Vec<&'static str> {
    vec!["1.0.0", "0.9.0"]
}

/// Go `ahptypes.NegotiateProtocolVersion(offered []string) (string, error)`.
///
/// Selects the highest offered version inside a supported caret range.
/// `Ok(None)` is the Go empty-string result: the peer must be told
/// `UnsupportedProtocolVersion` and the connection closed. Malformed
/// versions (not three dot-separated decimal parts, empty part, leading
/// zero, u64 overflow) are errors.
pub fn negotiate_protocol_version(offered: &[String]) -> Result<Option<String>, String> {
    fn parse(version: &str) -> Result<[u64; 3], String> {
        let invalid = || format!("invalid protocol version: {version}");
        let parts: Vec<&str> = version.split('.').collect();
        if parts.len() != 3 {
            return Err(invalid());
        }
        let mut result = [0u64; 3];
        for (i, part) in parts.into_iter().enumerate() {
            if part.is_empty() || (part.len() > 1 && part.starts_with('0')) {
                return Err(invalid());
            }
            if !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            result[i] = part.parse::<u64>().map_err(|_| invalid())?;
        }
        Ok(result)
    }

    fn compare(a: [u64; 3], b: [u64; 3]) -> std::cmp::Ordering {
        for i in 0..3 {
            match a[i].cmp(&b[i]) {
                std::cmp::Ordering::Equal => {}
                other => return other,
            }
        }
        std::cmp::Ordering::Equal
    }

    let mut baselines = Vec::new();
    for baseline in supported_protocol_versions() {
        baselines.push(parse(baseline)?);
    }

    let mut selected: Option<String> = None;
    let mut previous = [0u64; 3];
    for version in offered {
        let parts = parse(version)?;
        for base in &baselines {
            if parts[0] == base[0]
                && (parts[0] > 0 || parts[1] == base[1])
                && (parts[0] > 0 || parts[1] > 0 || parts[2] == base[2])
                && compare(parts, *base) != std::cmp::Ordering::Less
                && (selected.is_none() || compare(parts, previous) == std::cmp::Ordering::Greater)
            {
                selected = Some(version.clone());
                previous = parts;
            }
        }
    }
    Ok(selected)
}
