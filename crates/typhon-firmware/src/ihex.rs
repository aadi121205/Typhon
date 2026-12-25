//! A strict reader of Intel HEX, the format SiK radio firmware comes in. The input is not trusted.

use std::collections::BTreeMap;

/// Longest file accepted; a SiK image is well under half a megabyte of text.
pub const MAX_FILE: u64 = 2 * 1024 * 1024;
/// Highest address accepted, plus one: four banks of 64 KiB.
const SPACE: u32 = 0x4_0000;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("not a usable Intel HEX file: line {line}: {reason}")]
pub struct HexError {
    pub line: usize,
    pub reason: &'static str,
}

/// The bytes of a HEX file, as separate runs in ascending address order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hex {
    pub segments: Vec<(u32, Vec<u8>)>,
    /// The file has extended address records, as firmware for chips with banked flash does.
    pub banked: bool,
}

impl Hex {
    pub fn len(&self) -> usize {
        self.segments.iter().map(|s| s.1.len()).sum()
    }
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }
}

fn digit(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

/// Read a whole file. Every record must have the right length and checksum, the file must end with the end
/// record, and no byte may be given twice.
pub fn parse(data: &[u8]) -> Result<Hex, HexError> {
    let fail = |line, reason| Err(HexError { line, reason });
    if data.len() as u64 > MAX_FILE {
        return fail(0, "the file is too large");
    }
    let mut bytes: BTreeMap<u32, u8> = BTreeMap::new();
    let (mut upper, mut banked, mut ended) = (0u32, false, false);
    for (n, line) in data.split(|&b| b == b'\n').enumerate() {
        let line = line.trim_ascii();
        let n = n + 1;
        if line.is_empty() {
            continue;
        }
        if ended {
            return fail(n, "there is data after the end record");
        }
        let Some(text) = line.strip_prefix(b":") else {
            return fail(n, "the line does not start with a colon");
        };
        // Count, address, type, up to 255 bytes and the checksum.
        if text.len() % 2 != 0 || !(10..=520).contains(&text.len()) {
            return fail(n, "the record has an impossible length");
        }
        let Some(record) = text
            .chunks(2)
            .map(|p| Some(digit(p[0])? << 4 | digit(*p.get(1)?)?))
            .collect::<Option<Vec<u8>>>()
        else {
            return fail(n, "the record has a character that is not a hex digit");
        };
        let [count, high, low, kind, ref rest @ ..] = record[..] else {
            return fail(n, "the record is too short");
        };
        if rest.len() != usize::from(count) + 1 {
            return fail(n, "the length does not match the record");
        }
        if record.iter().fold(0u8, |a, &b| a.wrapping_add(b)) != 0 {
            return fail(n, "the checksum is wrong");
        }
        let body = &rest[..usize::from(count)];
        let offset = u32::from(high) << 8 | u32::from(low);
        match kind {
            0 => {
                if offset + u32::from(count) > 0x1_0000 {
                    return fail(n, "the record runs past the end of a 64 KiB bank");
                }
                for (i, &byte) in body.iter().enumerate() {
                    let address = (upper << 16) + offset + i as u32;
                    if bytes.insert(address, byte).is_some() {
                        return fail(n, "an address is given twice");
                    }
                }
            }
            1 if count == 0 => ended = true,
            4 if count == 2 && offset == 0 => {
                upper = u32::from(body[0]) << 8 | u32::from(body[1]);
                if upper >= SPACE >> 16 {
                    return fail(n, "the address is beyond the flash of any radio");
                }
                banked = true;
            }
            // Start addresses say nothing about what to write.
            3 | 5 if count == 4 => {}
            _ => return fail(n, "the record type is not supported"),
        }
    }
    if !ended {
        return fail(0, "the end record is missing; the file is cut short");
    }
    let mut segments: Vec<(u32, Vec<u8>)> = Vec::new();
    for (address, byte) in bytes {
        match segments.last_mut() {
            Some((start, run)) if *start + run.len() as u32 == address => run.push(byte),
            _ => segments.push((address, vec![byte])),
        }
    }
    if segments.is_empty() {
        return fail(0, "there is nothing to write");
    }
    Ok(Hex { segments, banked })
}

/// One record as text, for tests and the simulator.
pub fn record(address: u16, kind: u8, data: &[u8]) -> String {
    let mut all = vec![data.len() as u8, (address >> 8) as u8, address as u8, kind];
    all.extend_from_slice(data);
    let sum = all.iter().fold(0u8, |a, &b| a.wrapping_add(b));
    all.push(sum.wrapping_neg());
    let mut out = String::from(":");
    for b in all {
        out.push_str(&format!("{b:02X}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const END: &str = ":00000001FF";

    #[test]
    fn reads_and_merges() {
        assert_eq!(record(0, 1, &[]), END);
        let text = [
            record(0x0404, 0, &[5, 6]),
            record(0x0400, 0, &[1, 2, 3, 4]),
            record(0, 4, &[0, 1]),
            record(0x8000, 0, &[9]),
            END.into(),
        ]
        .join("\r\n");
        let h = parse(text.as_bytes()).unwrap();
        assert_eq!(
            h.segments,
            vec![(0x400, vec![1, 2, 3, 4, 5, 6]), (0x1_8000, vec![9])]
        );
        assert!(h.banked);
        assert_eq!(h.len(), 7);
    }

    #[test]
    fn refuses_bad_input() {
        let good = record(0x400, 0, &[1, 2]);
        for (text, what) in [
            (format!("{good}\n"), "end record is missing"),
            (format!("{END}\n{good}"), "after the end"),
            (format!("{good}\n{good}\n{END}"), "twice"),
            ("hello".into(), "colon"),
            (":zz000001FF".into(), "hex digit"),
            (":0000000".into(), "impossible"),
            (":0200000001FD".into(), "length does not match"),
            (format!("{}0\n{END}", &good[..good.len() - 2]), "impossible"),
            (format!("{}00\n{END}", &good[..good.len() - 2]), "checksum"),
            (format!("{}\n{END}", record(0, 2, &[0, 1])), "not supported"),
            (format!("{}\n{END}", record(0, 4, &[0, 9])), "beyond"),
            (format!("{}\n{END}", record(0xffff, 0, &[1, 2])), "past the end"),
            (END.into(), "nothing to write"),
            ("é:".into(), "colon"),
        ] {
            let e = parse(text.as_bytes()).unwrap_err().to_string();
            assert!(e.contains(what), "{text:?}: {e}");
        }
        assert!(parse(&vec![b'\n'; MAX_FILE as usize + 1]).is_err());
        // Arbitrary bytes never panic.
        for i in 0..2000u32 {
            let junk: Vec<u8> = (0..40)
                .map(|j| (i.wrapping_mul(31).wrapping_add(j * 7) % 251) as u8)
                .collect();
            let mut with_colon = vec![b':'];
            with_colon.extend(&junk);
            let _ = parse(&junk);
            let _ = parse(&with_colon);
        }
    }
}
