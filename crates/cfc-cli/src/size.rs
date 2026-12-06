//! A number of bytes as a person writes it on a command line.

/// A number of bytes: digits, optionally followed by `K`, `M` or `G` (powers of
/// 1024; `KB`, `KiB` and lower case are read as well).
///
/// The error is a sentence for whoever wrote the text; it is what the option of a
/// command line (`--max-output`, `--max-file-size`) says about a value it refuses.
pub fn parse_size(text: &str) -> Result<u64, String> {
    let digits_end = text
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(text.len());
    let (digits, unit) = text.split_at(digits_end);
    let number: u64 = digits
        .parse()
        .map_err(|_| "expected a number of bytes, as 1048576 or 1M".to_string())?;
    let factor: u64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        _ => return Err(format!("unknown unit `{unit}`, expected K, M or G")),
    };
    number
        .checked_mul(factor)
        .ok_or_else(|| "that is more bytes than can be counted".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_bytes_with_an_optional_unit() {
        assert_eq!(parse_size("0"), Ok(0));
        assert_eq!(parse_size("1500"), Ok(1500));
        assert_eq!(parse_size("64k"), Ok(64 * 1024));
        assert_eq!(parse_size("64KiB"), Ok(64 * 1024));
        assert_eq!(parse_size("20M"), Ok(20 * 1024 * 1024));
        assert_eq!(parse_size("2gb"), Ok(2 << 30));
        assert_eq!(parse_size("7B"), Ok(7));
        for refused in ["", "k", "-1", "1.5M", "12 parsecs", "99999999999G"] {
            assert!(parse_size(refused).is_err(), "{refused:?}");
        }
    }
}
