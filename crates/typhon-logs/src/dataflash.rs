//! Opening and indexing of dataflash logs, and access to messages.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use crate::error::{Error, Result};
use crate::format::*;
use crate::series::Sample;

/// Damaged stretches listed individually; all of them count towards [`DataflashLog::skipped_bytes`].
const MAX_SKIPPED_RANGES: usize = 1000;
/// Real logs define about 200 formats. Only a hostile file gets here.
const MAX_FORMATS: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum LogKind {
    Binary,
    Text,
}

/// A stretch of the file that could not be read as messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct SkippedRange {
    pub offset: u64,
    pub len: u64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FieldInfo {
    pub name: String,
    /// ArduPilot format character.
    pub type_char: char,
    /// Unit of the values returned by this crate, i.e. with the multiplier already applied.
    pub unit: Option<String>,
    pub numeric: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MessageInfo {
    pub name: String,
    pub count: usize,
    pub fields: Vec<FieldInfo>,
    /// Name of the field that numbers the instances (`#` unit).
    pub instance_field: Option<String>,
    /// Instance number and message count, ascending. Empty if the message has no instances.
    pub instances: Vec<(i64, usize)>,
}

/// An indexed dataflash log.
///
/// The file is read into memory rather than mapped: a log that is still being downloaded can shrink, and touching a
/// truncated mapping kills the process. Columns are decoded on request.
pub struct DataflashLog {
    pub(crate) data: Vec<u8>,
    kind: LogKind,
    pub(crate) formats: Vec<Format>,
    by_name: HashMap<String, Vec<usize>>,
    message_count: usize,
    skipped_bytes: u64,
    skipped: Vec<SkippedRange>,
    time_range: Option<(f64, f64)>,
    time_reversals: usize,
}

/// One message.
#[derive(Clone, Copy)]
pub struct Row<'a> {
    log: &'a DataflashLog,
    pub(crate) fmt: &'a Format,
    pub(crate) offset: u64,
}

struct Indexer {
    formats: Vec<Format>,
    current: [Option<usize>; 256],
    /// Unit and multiplier ids from FMTU by index into `formats`.
    units: HashMap<usize, (String, String)>,
    /// The same by type id, for an FMTU that came before its FMT.
    early_units: HashMap<u8, (String, String)>,
    unit_names: HashMap<u8, String>,
    mult_values: HashMap<u8, f64>,
    count: usize,
    skipped_bytes: u64,
    skipped: Vec<SkippedRange>,
    t_min: f64,
    t_max: f64,
    t_last: f64,
    reversals: usize,
}

impl Indexer {
    fn new(text: bool) -> Self {
        let fmt = Format::new(
            FMT_TYPE,
            "FMT",
            89,
            "BBnNZ",
            "Type,Length,Name,Format,Columns",
            text,
        )
        .expect("constant");
        let mut current = [None; 256];
        current[FMT_TYPE as usize] = Some(0);
        Indexer {
            formats: vec![fmt],
            current,
            units: HashMap::new(),
            early_units: HashMap::new(),
            unit_names: HashMap::new(),
            mult_values: HashMap::new(),
            count: 0,
            skipped_bytes: 0,
            skipped: Vec::new(),
            t_min: f64::INFINITY,
            t_max: f64::NEG_INFINITY,
            t_last: f64::NEG_INFINITY,
            reversals: 0,
        }
    }

    fn skip(&mut self, offset: usize, len: usize) {
        if len == 0 {
            return;
        }
        self.skipped_bytes += len as u64;
        if let Some(last) = self.skipped.last_mut() {
            if last.offset + last.len == offset as u64 {
                last.len += len as u64;
                return;
            }
        }
        if self.skipped.len() < MAX_SKIPPED_RANGES {
            self.skipped.push(SkippedRange {
                offset: offset as u64,
                len: len as u64,
            });
        }
    }

    fn time(&mut self, t: f64) {
        if !t.is_finite() {
            return;
        }
        self.t_min = self.t_min.min(t);
        self.t_max = self.t_max.max(t);
        // Messages are stamped when written or when sampled, so small steps back are normal.
        if t < self.t_last - 1.0 {
            self.reversals += 1;
        }
        self.t_last = t;
    }

    fn add_format(&mut self, f: Format) -> Option<usize> {
        if let Some(i) = self.current[f.type_id as usize] {
            let old = &self.formats[i];
            if old.name == f.name
                && old.length == f.length
                && old.format == f.format
                && old.columns == f.columns
            {
                return Some(i);
            }
        }
        // A changed definition (concatenated logs) starts a new entry, earlier messages keep the old one.
        let i = self.formats.len();
        if i >= MAX_FORMATS {
            return None;
        }
        self.current[f.type_id as usize] = Some(i);
        if let Some(u) = self.early_units.remove(&f.type_id) {
            self.units.insert(i, u);
        }
        self.formats.push(f);
        Some(i)
    }

    /// Handle the messages that describe the log itself. `get` reads a field by name.
    fn definition(
        &mut self,
        name: &str,
        text: bool,
        get: &dyn Fn(&str) -> Option<Value>,
    ) -> Option<usize> {
        let id = |v: Option<Value>| match v? {
            Value::Text(s) if s.len() == 1 => s.bytes().next(),
            Value::Text(s) => s.trim().parse::<i64>().ok().map(|v| v as u8),
            v => v.as_f64().map(|v| v as i64 as u8),
        };
        let string = |v: Option<Value>| match v {
            Some(Value::Text(s)) => Some(s),
            _ => None,
        };
        match name {
            "FMT" => {
                let length = get("Length")?.as_f64()? as usize;
                let f = Format::new(
                    id(get("Type"))?,
                    &string(get("Name"))?,
                    length,
                    &string(get("Format"))?,
                    &string(get("Columns")).unwrap_or_default(),
                    text,
                )?;
                // The parser depends on the layout of FMT itself.
                if f.name == "FMT" || f.type_id == FMT_TYPE {
                    return None;
                }
                self.add_format(f)
            }
            "FMTU" => {
                let type_id = id(get("FmtType"))?;
                let ids = (string(get("UnitIds"))?, string(get("MultIds"))?);
                match self.current[type_id as usize] {
                    Some(i) => self.units.insert(i, ids),
                    None => self.early_units.insert(type_id, ids),
                };
                None
            }
            "UNIT" => {
                self.unit_names
                    .insert(id(get("Id"))?, string(get("Label"))?);
                None
            }
            "MULT" => {
                self.mult_values
                    .insert(id(get("Id"))?, get("Mult")?.as_f64()?);
                None
            }
            _ => None,
        }
    }

    /// Length of the message at `at` if there is a known, complete one.
    #[inline]
    fn message_at(&self, data: &[u8], at: usize) -> Option<(usize, usize)> {
        let head = data.get(at..at + HEADER_LEN)?;
        if head[..2] != MAGIC {
            return None;
        }
        let i = self.current[head[2] as usize]?;
        let len = self.formats[i].length;
        (len <= data.len() - at).then_some((i, len))
    }

    fn index_binary(&mut self, data: &[u8]) {
        let mut at = 0;
        let mut in_sync = false;
        while at < data.len() {
            // Accept a message only if another one, or the end of the file, follows it. This drops messages that lost
            // bytes in the middle, whose fields would show up as wild spikes in plots.
            let found = self
                .message_at(data, at)
                .filter(|&(_, len)| match &data[at + len..] {
                    [] => true,
                    [a] => *a == MAGIC[0],
                    [a, b, ..] => [*a, *b] == MAGIC,
                });
            let Some((i, len)) = found else {
                let from = at;
                // Next possible header. In sync there may be an unknown type here, which has to be stepped over too.
                at += 1;
                at = match data[at..].iter().position(|&b| b == MAGIC[0]) {
                    Some(p) => at + p,
                    None => data.len(),
                };
                self.skip(from, at - from);
                in_sync = false;
                continue;
            };
            // While resynchronising be stricter: the following header must be of a known type as well.
            if !in_sync {
                if let Some(&next) = data.get(at + len + 2) {
                    // ... or of the type that this very message defines.
                    let defined_here =
                        self.formats[i].type_id == FMT_TYPE && data[at + HEADER_LEN] == next;
                    if self.current[next as usize].is_none() && !defined_here {
                        self.skip(at, 1);
                        at += 1;
                        continue;
                    }
                }
                in_sync = true;
            }
            self.formats[i].rows.push(at as u64);
            self.count += 1;
            if let Some((f, unit)) = self.formats[i].time_field {
                let field = &self.formats[i].fields[f];
                if let Some(v) = binary_number(data, at + field.offset, field.ty) {
                    self.time(v * unit);
                }
            }
            if matches!(
                self.formats[i].name.as_str(),
                "FMT" | "FMTU" | "UNIT" | "MULT"
            ) {
                let fields = self.formats[i].fields.clone();
                let name = self.formats[i].name.clone();
                self.definition(&name, false, &|n| {
                    let f = fields.iter().find(|f| f.name == n)?;
                    binary_value(data, at + f.offset, f.ty)
                });
            }
            at += len;
        }
    }

    fn index_text(&mut self, data: &[u8]) {
        let mut names: HashMap<Vec<u8>, usize> = HashMap::from([(b"FMT".to_vec(), 0)]);
        let mut at = 0;
        while at < data.len() {
            let end = data[at..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(data.len(), |p| at + p);
            let next = (end + 1).min(data.len());
            let line = data[at..end].trim_ascii();
            let name = line
                .split(|&b| b == b',')
                .next()
                .unwrap_or_default()
                .trim_ascii();
            if line.is_empty() {
                at = next;
                continue;
            }
            let Some(&i) = names.get(name) else {
                self.skip(at, next - at);
                at = next;
                continue;
            };
            self.formats[i].rows.push(at as u64);
            self.count += 1;
            if let Some((f, unit)) = self.formats[i].time_field {
                if let Some(v) = text_field(line, f, self.formats[i].fields.len())
                    .and_then(|s| s.parse::<f64>().ok())
                {
                    self.time(v * unit);
                }
            }
            if matches!(name, b"FMT" | b"FMTU" | b"UNIT" | b"MULT") {
                let fields = self.formats[i].fields.clone();
                let defined = self.definition(&String::from_utf8_lossy(name), true, &|n| {
                    let i = fields.iter().position(|f| f.name == n)?;
                    text_value(text_field(line, i, fields.len())?, fields[i].ty)
                });
                if let Some(new) = defined {
                    names.insert(self.formats[new].name.clone().into_bytes(), new);
                }
            }
            at = next;
        }
    }

    fn finish(mut self, data: Vec<u8>, kind: LogKind) -> Result<DataflashLog> {
        if self.count == 0 {
            return Err(Error::NoMessages(self.skipped_bytes));
        }
        let unit = |id: u8| {
            self.unit_names
                .get(&id)
                .cloned()
                .or_else(|| default_unit(id).map(str::to_string))
        };
        let mult = |id: u8| {
            self.mult_values
                .get(&id)
                .copied()
                .or_else(|| default_multiplier(id))
        };
        for (i, (units, mults)) in &self.units {
            self.formats[*i].apply_units(units, mults, &unit, &mult);
        }
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, f) in self.formats.iter().enumerate() {
            if !f.rows.is_empty() {
                by_name.entry(f.name.clone()).or_default().push(i);
            }
        }
        Ok(DataflashLog {
            data,
            kind,
            formats: self.formats,
            by_name,
            message_count: self.count,
            skipped_bytes: self.skipped_bytes,
            skipped: self.skipped,
            time_range: (self.t_min <= self.t_max).then_some((self.t_min, self.t_max)),
            time_reversals: self.reversals,
        })
    }
}

/// Field `n` of a text line (0 = first after the message name). The last field keeps its commas, and commas inside
/// brackets do not separate.
fn text_field(line: &[u8], n: usize, count: usize) -> Option<&str> {
    let mut depth = 0i32;
    let mut index = 0; // 0 is the message name
    let mut start = 0;
    for (i, &b) in line.iter().enumerate() {
        match b {
            b'[' if index > 0 => depth += 1,
            b']' if index > 0 => depth -= 1,
            b',' if depth <= 0 => {
                if index == n + 1 {
                    return std::str::from_utf8(line[start..i].trim_ascii()).ok();
                }
                index += 1;
                start = i + 1;
                if index == n + 1 && index == count {
                    break;
                }
            }
            _ => {}
        }
    }
    (index == n + 1)
        .then(|| std::str::from_utf8(line[start..].trim_ascii()).ok())
        .flatten()
}

fn text_value(s: &str, ty: u8) -> Option<Value> {
    Some(match ty {
        b'n' | b'N' | b'Z' => Value::Text(s.to_string()),
        b'a' => {
            let inner = s.trim_matches(|c: char| !c.is_ascii_digit() && c != '-');
            let items = inner
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|t| !t.is_empty());
            Value::Array(
                items
                    .map(|t| t.parse().ok())
                    .collect::<Option<Vec<i16>>>()?,
            )
        }
        b'Q' => s
            .parse()
            .map(Value::UInt)
            .or_else(|_| s.parse().map(Value::Float))
            .ok()?,
        b'f' | b'd' | b'g' | b'c' | b'C' | b'e' | b'E' | b'L' => Value::Float(s.parse().ok()?),
        // Text logs may hold the mode name instead of its number.
        b'M' => s
            .parse()
            .map(Value::Int)
            .unwrap_or_else(|_| Value::Text(s.to_string())),
        _ => s
            .parse()
            .map(Value::Int)
            .or_else(|_| s.parse().map(Value::Float))
            .ok()?,
    })
}

impl DataflashLog {
    /// Read and index a `.bin` or `.log` file. The contents decide the kind, not the extension.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::from_bytes(std::fs::read(path)?)
    }

    pub fn from_bytes(data: Vec<u8>) -> Result<Self> {
        let head = &data[..data.len().min(65536)];
        let binary = head.windows(2).position(|w| w == MAGIC);
        let text = head.windows(4).position(|w| w == b"FMT,");
        let kind = match (binary, text) {
            (None, Some(_)) => LogKind::Text,
            (Some(b), Some(t)) if t < b => LogKind::Text,
            _ => LogKind::Binary,
        };
        let mut indexer = Indexer::new(kind == LogKind::Text);
        match kind {
            LogKind::Binary => indexer.index_binary(&data),
            LogKind::Text => indexer.index_text(&data),
        }
        indexer.finish(data, kind)
    }

    pub fn kind(&self) -> LogKind {
        self.kind
    }
    /// Size of the file in bytes.
    pub fn size(&self) -> u64 {
        self.data.len() as u64
    }
    pub fn message_count(&self) -> usize {
        self.message_count
    }
    /// Bytes that belong to no readable message.
    pub fn skipped_bytes(&self) -> u64 {
        self.skipped_bytes
    }
    /// Where they are (the first 1000 stretches).
    pub fn skipped_ranges(&self) -> &[SkippedRange] {
        &self.skipped
    }
    /// First and last timestamp, seconds since boot.
    pub fn time_range(&self) -> Option<(f64, f64)> {
        self.time_range
    }
    /// Seconds from first to last timestamp.
    pub fn duration(&self) -> Option<f64> {
        self.time_range.map(|(a, b)| b - a)
    }
    /// How often the time stepped back by more than a second: several boots or remains of an older log in one file.
    pub fn time_reversals(&self) -> usize {
        self.time_reversals
    }

    pub fn has_message(&self, name: &str) -> bool {
        self.by_name.contains_key(name)
    }

    pub(crate) fn formats_of<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a Format> + 'a {
        let ids = self
            .by_name
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_default();
        ids.iter().map(|&i| &self.formats[i])
    }

    fn format_instances<'a>(&self, f: &'a Format) -> &'a [(i64, usize)] {
        f.instances.get_or_init(|| {
            let Some(field) = f.instance_field else {
                return Vec::new();
            };
            let mut counts = BTreeMap::new();
            for &offset in &f.rows {
                if let Some(n) = (Row {
                    log: self,
                    fmt: f,
                    offset,
                })
                .number(field)
                {
                    *counts.entry(n as i64).or_insert(0usize) += 1;
                }
            }
            counts.into_iter().collect()
        })
    }

    /// Message types present in the log, by name.
    pub fn message_types(&self) -> Vec<MessageInfo> {
        let mut names: Vec<&str> = self.by_name.keys().map(String::as_str).collect();
        names.sort_unstable();
        names
            .into_iter()
            .filter_map(|n| self.message_info(n))
            .collect()
    }

    pub fn message_info(&self, name: &str) -> Option<MessageInfo> {
        // With several definitions of one name, describe the one in most use.
        let main = self.formats_of(name).max_by_key(|f| f.rows.len())?;
        Some(MessageInfo {
            name: name.to_string(),
            count: self.formats_of(name).map(|f| f.rows.len()).sum(),
            fields: main
                .fields
                .iter()
                .map(|f| FieldInfo {
                    name: f.name.clone(),
                    type_char: f.ty as char,
                    unit: f.unit.clone(),
                    numeric: f.is_numeric(),
                })
                .collect(),
            instance_field: main.instance_field.map(|i| main.fields[i].name.clone()),
            instances: self.instances(name),
        })
    }

    /// Instance numbers of a message with their counts, ascending. Empty if it has no instances.
    pub fn instances(&self, name: &str) -> Vec<(i64, usize)> {
        let mut all = BTreeMap::new();
        for f in self.formats_of(name) {
            for (i, n) in self.format_instances(f) {
                *all.entry(*i).or_insert(0) += n;
            }
        }
        all.into_iter().collect()
    }

    /// Unit of a field, after scaling.
    pub fn unit(&self, name: &str, field: &str) -> Option<&str> {
        self.formats_of(name)
            .find_map(|f| f.fields[f.field_index(field)?].unit.as_deref())
    }

    /// All messages of a type in file order; `instance` `None` means every instance.
    pub fn rows<'a>(
        &'a self,
        name: &str,
        instance: Option<i64>,
    ) -> impl Iterator<Item = Row<'a>> + 'a {
        self.formats_of(name).flat_map(move |fmt| {
            fmt.rows
                .iter()
                .map(move |&offset| Row {
                    log: self,
                    fmt,
                    offset,
                })
                .filter(move |r| match instance {
                    None => true,
                    Some(want) => fmt
                        .instance_field
                        .and_then(|i| r.number(i))
                        .is_some_and(|n| n as i64 == want),
                })
        })
    }

    /// Time series of a numeric field: (seconds since boot, value with multiplier applied).
    ///
    /// For a message with instances, `instance` `None` selects the lowest one present, so that sensors never get mixed
    /// into one line. Samples that are not finite are left out: ArduPilot logs NaN for "no value".
    pub fn series(&self, name: &str, instance: Option<i64>, field: &str) -> Result<Vec<Sample>> {
        if !self.has_message(name) {
            return Err(Error::UnknownMessage(name.to_string()));
        }
        let instances = self.instances(name);
        let instance = match instance {
            Some(i) if instances.iter().all(|(n, _)| *n != i) => {
                return Err(Error::UnknownInstance {
                    message: name.to_string(),
                    instance: i,
                })
            }
            Some(i) => Some(i),
            None => instances.first().map(|(i, _)| *i),
        };
        let mut found = false;
        let mut numeric = false;
        let mut timed = false;
        let mut out = Vec::new();
        for fmt in self.formats_of(name) {
            let Some(column) = fmt.field_index(field) else {
                continue;
            };
            found = true;
            if !fmt.fields[column].is_numeric() {
                continue;
            }
            numeric = true;
            let Some((time, unit)) = fmt.time_field else {
                continue;
            };
            timed = true;
            let scale = fmt.fields[column].scale;
            for &offset in &fmt.rows {
                let row = Row {
                    log: self,
                    fmt,
                    offset,
                };
                if let (Some(want), Some(i)) = (instance, fmt.instance_field) {
                    if row.number(i).map(|n| n as i64) != Some(want) {
                        continue;
                    }
                }
                if let (Some(t), Some(v)) = (row.number(time), row.number(column)) {
                    let v = scale.apply(v);
                    if v.is_finite() && t.is_finite() {
                        out.push((t * unit, v));
                    }
                }
            }
        }
        let (message, field) = (name.to_string(), field.to_string());
        match (found, numeric, timed) {
            (false, ..) => Err(Error::UnknownField { message, field }),
            (_, false, _) => Err(Error::NotNumeric { message, field }),
            (.., false) => Err(Error::NoTime(message)),
            _ => Ok(out),
        }
    }
}

impl<'a> Row<'a> {
    fn line(&self) -> &'a [u8] {
        let rest = self
            .log
            .data
            .get(self.offset as usize..)
            .unwrap_or_default();
        let end = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
        rest[..end].trim_ascii()
    }

    /// Unscaled number of field `i`.
    pub(crate) fn number(&self, i: usize) -> Option<f64> {
        let field = self.fmt.fields.get(i)?;
        match self.log.kind {
            LogKind::Binary => binary_number(
                &self.log.data,
                self.offset as usize + field.offset,
                field.ty,
            ),
            LogKind::Text => text_field(self.line(), i, self.fmt.fields.len())?
                .parse()
                .ok(),
        }
    }

    /// Unscaled value of field `i`.
    pub(crate) fn raw_value(&self, i: usize) -> Option<Value> {
        let field = self.fmt.fields.get(i)?;
        match self.log.kind {
            LogKind::Binary => binary_value(
                &self.log.data,
                self.offset as usize + field.offset,
                field.ty,
            ),
            LogKind::Text => {
                text_value(text_field(self.line(), i, self.fmt.fields.len())?, field.ty)
            }
        }
    }

    /// Unscaled number by field name.
    pub(crate) fn raw(&self, field: &str) -> Option<f64> {
        self.number(self.fmt.field_index(field)?)
            .filter(|v| v.is_finite())
    }

    pub(crate) fn text(&self, field: &str) -> Option<String> {
        match self.raw_value(self.fmt.field_index(field)?)? {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }

    /// Message type name.
    pub fn name(&self) -> Cow<'a, str> {
        Cow::Borrowed(&self.fmt.name)
    }

    /// Seconds since boot, `None` for messages without timestamp.
    pub fn time(&self) -> Option<f64> {
        let (i, unit) = self.fmt.time_field?;
        Some(self.number(i)? * unit)
    }

    /// Value by field name, multiplier applied. `None` for an unknown field or a value logged as NaN.
    pub fn get(&self, field: &str) -> Option<Value> {
        self.value_at(self.fmt.field_index(field)?)
    }

    /// All values in column order.
    pub fn values(&self) -> Vec<Option<Value>> {
        (0..self.fmt.fields.len())
            .map(|i| self.value_at(i))
            .collect()
    }

    fn value_at(&self, i: usize) -> Option<Value> {
        let scale = self.fmt.fields.get(i)?.scale;
        match (self.raw_value(i)?, scale) {
            (Value::Float(v), _) if !v.is_finite() => None,
            (v, Scale::One) => Some(v),
            (v, s) => match v.as_f64() {
                Some(n) => Some(Value::Float(s.apply(n))),
                None => Some(v),
            },
        }
    }
}
