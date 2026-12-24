use std::io::{Cursor, Read};

/// Contents of the first zip entry whose lower-case name satisfies `wanted`. Fails on entries over `limit` bytes.
pub(crate) fn unzip_first(bytes: &[u8], limit: u64, wanted: impl Fn(&str) -> bool) -> Result<Option<Vec<u8>>, String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let found = zip.file_names().position(|n| n.is_ok_and(|n| wanted(&n.to_ascii_lowercase())));
    let Some(index) = found else { return Ok(None) };
    let mut out = Vec::new();
    // One byte more than allowed is enough to notice.
    zip.by_index(index).map_err(|e| e.to_string())?.take(limit + 1).read_to_end(&mut out).map_err(|e| e.to_string())?;
    if out.len() as u64 > limit {
        return Err(format!("the file inside is larger than {} MB", limit >> 20));
    }
    Ok(Some(out))
}
