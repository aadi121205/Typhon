//! MAVLink telemetry logs: each record is a big-endian count of microseconds since 1970 and one raw MAVLink frame.
//!
//! Frames are not decoded and their checksums are not verified, as that needs the message definitions.

use std::path::Path;

use crate::error::Result;

const STAMP: usize = 8;
const DAY_US: u64 = 86_400_000_000;

/// A telemetry log held in memory.
pub struct Tlog {
    data: Vec<u8>,
}

/// One MAVLink frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlogRecord<'a> {
    /// Microseconds since 1970, by the clock of the ground station. MAVProxy keeps a link number in the low two bits.
    pub time_us: u64,
    /// The complete frame from start byte to checksum or signature.
    pub frame: &'a [u8],
    pub version: u8,
    pub seq: u8,
    pub sysid: u8,
    pub compid: u8,
    pub msgid: u32,
}

/// Iterator over the records; skips damaged data and counts it.
#[derive(Debug, Clone)]
pub struct TlogIter<'a> {
    data: &'a [u8],
    at: usize,
    last_time_us: Option<u64>,
    skipped: u64,
}

impl Tlog {
    pub fn open(path: impl AsRef<Path>) -> Result<Tlog> {
        Ok(Tlog::from_bytes(std::fs::read(path)?))
    }

    pub fn from_bytes(data: Vec<u8>) -> Tlog {
        Tlog { data }
    }

    pub fn iter(&self) -> TlogIter<'_> {
        TlogIter {
            data: &self.data,
            at: 0,
            last_time_us: None,
            skipped: 0,
        }
    }
}

impl<'a> IntoIterator for &'a Tlog {
    type Item = TlogRecord<'a>;
    type IntoIter = TlogIter<'a>;
    fn into_iter(self) -> TlogIter<'a> {
        self.iter()
    }
}

/// Record at `at` and the offset after it.
fn record_at(data: &[u8], at: usize) -> Option<(TlogRecord<'_>, usize)> {
    let time_us = u64::from_be_bytes(data.get(at..at.checked_add(STAMP)?)?.try_into().ok()?);
    let rest = &data[at + STAMP..];
    let payload = *rest.get(1)? as usize;
    let (record, len) = match *rest.first()? {
        0xFE => {
            let &[_, _, seq, sysid, compid, msgid] = rest.first_chunk()?;
            (
                TlogRecord {
                    time_us,
                    frame: &[],
                    version: 1,
                    seq,
                    sysid,
                    compid,
                    msgid: msgid as u32,
                },
                6 + payload + 2,
            )
        }
        0xFD => {
            let &[_, _, incompat, _, seq, sysid, compid, a, b, c] = rest.first_chunk()?;
            // Only the "signed" flag is defined.
            if incompat & !1 != 0 {
                return None;
            }
            let signature = if incompat & 1 != 0 { 13 } else { 0 };
            let msgid = u32::from_le_bytes([a, b, c, 0]);
            (
                TlogRecord {
                    time_us,
                    frame: &[],
                    version: 2,
                    seq,
                    sysid,
                    compid,
                    msgid,
                },
                10 + payload + 2 + signature,
            )
        }
        _ => return None,
    };
    Some((
        TlogRecord {
            frame: rest.get(..len)?,
            ..record
        },
        at + STAMP + len,
    ))
}

/// Whether another record, whole or cut off by the end of the file, starts at `at`.
fn continues(data: &[u8], at: usize) -> bool {
    data.get(at + STAMP)
        .is_none_or(|b| matches!(b, 0xFE | 0xFD))
}

impl TlogIter<'_> {
    /// Bytes skipped so far; complete once the iterator has ended.
    pub fn skipped_bytes(&self) -> u64 {
        self.skipped
    }
}

impl<'a> Iterator for TlogIter<'a> {
    type Item = TlogRecord<'a>;

    fn next(&mut self) -> Option<TlogRecord<'a>> {
        while self.at < self.data.len() {
            if let Some((record, end)) = record_at(self.data, self.at) {
                // Only trust a record that is followed by another and is close in time to the one before or after it:
                // start bytes occur in payloads too. The one after matters when a ground station without battery-backed
                // clock gets the time and jumps by years.
                let near = |t: u64| t.abs_diff(record.time_us) < DAY_US;
                let good = continues(self.data, end)
                    && (self.last_time_us.is_some_and(near)
                        || match record_at(self.data, end) {
                            Some((next, after)) => {
                                near(next.time_us) && continues(self.data, after)
                            }
                            None => end + STAMP >= self.data.len() && self.last_time_us.is_none(),
                        });
                if good {
                    self.at = end;
                    self.last_time_us = Some(record.time_us);
                    return Some(record);
                }
            }
            self.at += 1;
            self.skipped += 1;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v1(t: u64, msgid: u8, payload: &[u8]) -> Vec<u8> {
        let mut r = t.to_be_bytes().to_vec();
        r.extend([0xFE, payload.len() as u8, 7, 1, 2, msgid]);
        r.extend(payload);
        r.extend([0xAA, 0xBB]);
        r
    }

    fn v2(t: u64, msgid: u32, payload: &[u8], signed: bool) -> Vec<u8> {
        let mut r = t.to_be_bytes().to_vec();
        let id = msgid.to_le_bytes();
        r.extend([
            0xFD,
            payload.len() as u8,
            signed as u8,
            0,
            9,
            3,
            4,
            id[0],
            id[1],
            id[2],
        ]);
        r.extend(payload);
        r.extend([0xAA, 0xBB]);
        r.extend(vec![0x55; if signed { 13 } else { 0 }]);
        r
    }

    #[test]
    fn both_versions_and_signature() {
        let t = 1_700_000_000_000_000;
        let data = [
            v1(t, 0, &[1; 9]),
            v2(t + 5, 70_000, &[2; 30], true),
            v2(t + 9, 33, &[], false),
        ]
        .concat();
        let log = Tlog::from_bytes(data);
        let mut it = log.iter();
        let r: Vec<_> = it.by_ref().collect();
        assert_eq!(it.skipped_bytes(), 0);
        assert_eq!(
            r.iter()
                .map(|r| (r.time_us - t, r.msgid, r.version))
                .collect::<Vec<_>>(),
            [(0, 0, 1), (5, 70_000, 2), (9, 33, 2)]
        );
        assert_eq!(
            (r[0].sysid, r[0].compid, r[0].seq, r[0].frame.len()),
            (1, 2, 7, 17)
        );
        assert_eq!(
            (r[1].sysid, r[1].compid, r[1].seq, r[1].frame.len()),
            (3, 4, 9, 55)
        );
    }

    #[test]
    fn clock_set_during_the_log() {
        let data = [
            v1(5, 0, &[1; 9]),
            v1(9, 1, &[1; 9]),
            v1(1_700_000_000_000_000, 2, &[]),
            v1(1_700_000_000_000_009, 3, &[]),
        ]
        .concat();
        assert_eq!(Tlog::from_bytes(data).iter().count(), 4);
    }

    #[test]
    fn resync_and_truncation() {
        let t = 1_700_000_000_000_000;
        let good: Vec<Vec<u8>> = (0..20)
            .map(|i| v2(t + i, i as u32, &[0xFD; 20], false))
            .collect();
        let record = good[0].len();
        let mut data = good[..10].concat();
        data.extend([0xFE; 100]);
        data.extend(good[10..].concat());
        data.truncate(data.len() - 5);
        let log = Tlog::from_bytes(data);
        let mut it = log.iter();
        let ids: Vec<u32> = it.by_ref().map(|r| r.msgid).collect();
        assert_eq!(ids, (0..19).collect::<Vec<_>>());
        assert_eq!(it.skipped_bytes(), 100 + record as u64 - 5);
    }
}
