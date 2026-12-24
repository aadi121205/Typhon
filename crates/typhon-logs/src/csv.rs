//! CSV export.

use std::io::{BufWriter, Write};
use std::path::Path;

use crate::dataflash::{DataflashLog, Row};
use crate::error::{Error, Result};
use crate::format::{Scale, Value};

impl DataflashLog {
    /// Write one message type as CSV. `instance` `None` writes all instances.
    ///
    /// The header holds the field names. Values have their multiplier applied, except `TimeUS` which stays in
    /// microseconds as its name says. NaN becomes an empty cell.
    pub fn write_csv(&self, name: &str, instance: Option<i64>, out: &mut dyn Write) -> Result<()> {
        let info = self
            .message_info(name)
            .ok_or_else(|| Error::UnknownMessage(name.to_string()))?;
        if let Some(i) = instance {
            if info.instances.iter().all(|(n, _)| *n != i) {
                return Err(Error::UnknownInstance {
                    message: name.to_string(),
                    instance: i,
                });
            }
        }
        let mut line = String::new();
        for (i, f) in info.fields.iter().enumerate() {
            if i > 0 {
                line.push(',');
            }
            push_text(&mut line, &f.name);
        }
        line.push('\n');
        out.write_all(line.as_bytes())?;
        for row in self.rows(name, instance) {
            line.clear();
            for (i, f) in info.fields.iter().enumerate() {
                if i > 0 {
                    line.push(',');
                }
                push_cell(&mut line, &row, &f.name, i);
            }
            line.push('\n');
            out.write_all(line.as_bytes())?;
        }
        Ok(())
    }

    /// [`write_csv`](Self::write_csv) to a file.
    pub fn export_csv(
        &self,
        name: &str,
        instance: Option<i64>,
        path: impl AsRef<Path>,
    ) -> Result<()> {
        // Check first so that a typo leaves no empty file behind.
        if !self.has_message(name) {
            return Err(Error::UnknownMessage(name.to_string()));
        }
        let mut out = BufWriter::new(std::fs::File::create(path)?);
        self.write_csv(name, instance, &mut out)?;
        out.flush()?;
        Ok(())
    }
}

fn push_cell(line: &mut String, row: &Row, name: &str, guess: usize) {
    let fields = &row.fmt.fields;
    let index = if fields.get(guess).is_some_and(|f| f.name == name) {
        Some(guess)
    } else {
        row.fmt.field_index(name)
    };
    let Some(index) = index else { return };
    let field = &fields[index];
    let scale = if name == "TimeUS" {
        Scale::One
    } else {
        field.scale
    };
    let Some(value) = row.raw_value(index) else {
        return;
    };
    match value {
        Value::Text(s) => push_text(line, &s),
        Value::Array(a) => {
            let items: Vec<String> = a.iter().map(i16::to_string).collect();
            line.push_str(&items.join(" "));
        }
        v => {
            if scale == Scale::One {
                match v {
                    Value::Int(i) => return line.push_str(&i.to_string()),
                    Value::UInt(i) => return line.push_str(&i.to_string()),
                    _ => {}
                }
            }
            let Some(n) = v.as_f64().map(|n| scale.apply(n)).filter(|n| n.is_finite()) else {
                return;
            };
            // The shortest text for the precision that was logged.
            let single = matches!(field.ty, b'f' | b'g') && (n as f32).is_finite();
            let plain = n == 0.0 || (1e-6..1e15).contains(&n.abs());
            line.push_str(&match (single, plain) {
                (true, true) => (n as f32).to_string(),
                (true, false) => format!("{:e}", n as f32),
                (false, true) => n.to_string(),
                (false, false) => format!("{n:e}"),
            });
        }
    }
}

fn push_text(line: &mut String, s: &str) {
    if s.contains([',', '"', '\n', '\r']) {
        line.push('"');
        line.push_str(&s.replace('"', "\"\""));
        line.push('"');
    } else {
        line.push_str(s);
    }
}
