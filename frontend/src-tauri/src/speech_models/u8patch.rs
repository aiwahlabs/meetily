//! The 8-bit fix applied on this computer after a download.
//!
//! Both models were quantized with signed 8-bit weights (`MatMulInteger` with int8 B).
//! ONNX Runtime on x86 multiplies unsigned activations by signed weights with 16-bit
//! intermediate sums that saturate on AVX2, which turns the output into nonsense. Adding
//! 128 to every weight and to its zero point gives the same product with unsigned weights,
//! which take the exact path. For an 8-bit value, adding 128 is flipping the top bit.
//!
//! The patch edits the files in place, keeping every length the same:
//! - the one-byte `data_type` field of each affected tensor goes from INT8 (3) to UINT8 (2);
//! - weight bytes (inline `raw_data` or the external data file) get their top bit flipped;
//! - zero points, stored as a packed `int32_data` run of N zeros (N bytes), become a
//!   `raw_data` run of N bytes of 128: only the one-byte field tag changes.
//! A patched tensor is no longer INT8, so running the patch again changes nothing.

use anyhow::{anyhow, Context, Result};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const INT8: u64 = 3;
const UINT8: u8 = 2;
/// Field 5 (`int32_data`) and field 9 (`raw_data`), both length-delimited.
const TAG_INT32_PACKED: u8 = (5 << 3) | 2;
const TAG_RAW: u8 = (9 << 3) | 2;

struct Reader {
    r: BufReader<File>,
    pos: u64,
}

impl Reader {
    fn byte(&mut self) -> Result<u8> {
        let mut b = [0u8; 1];
        self.r.read_exact(&mut b)?;
        self.pos += 1;
        Ok(b[0])
    }

    fn varint(&mut self) -> Result<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(anyhow!("bad varint"))
    }

    fn skip(&mut self, n: u64) -> Result<()> {
        self.r.seek_relative(n as i64)?;
        self.pos += n;
        Ok(())
    }

    fn bytes(&mut self, n: u64) -> Result<Vec<u8>> {
        let mut v = vec![0u8; n as usize];
        self.r.read_exact(&mut v)?;
        self.pos += n;
        Ok(v)
    }

    /// Skip a field's value of the given wire type.
    fn skip_value(&mut self, wire: u64) -> Result<()> {
        match wire {
            0 => {
                self.varint()?;
            }
            1 => self.skip(8)?,
            2 => {
                let n = self.varint()?;
                self.skip(n)?;
            }
            5 => self.skip(4)?,
            w => return Err(anyhow!("unsupported wire type {w}")),
        }
        Ok(())
    }
}

#[derive(Default)]
struct Tensor {
    name: String,
    data_type: u64,
    /// File offset of the one-byte `data_type` varint.
    data_type_at: Option<u64>,
    raw: Option<(u64, u64)>,
    /// Packed `int32_data`: (tag offset, data offset, data length).
    int32_packed: Option<(u64, u64, u64)>,
    external: HashMap<String, String>,
}

#[derive(Default)]
struct Scan {
    /// Weight and weight-zero-point inputs of every MatMulInteger node.
    weights: HashSet<String>,
    tensors: Vec<Tensor>,
}

fn read_string(r: &mut Reader) -> Result<String> {
    let n = r.varint()?;
    Ok(String::from_utf8_lossy(&r.bytes(n)?).into_owned())
}

fn scan_node(r: &mut Reader, end: u64, scan: &mut Scan) -> Result<()> {
    let mut inputs = Vec::new();
    let mut op = String::new();
    while r.pos < end {
        let key = r.varint()?;
        match (key >> 3, key & 7) {
            (1, 2) => inputs.push(read_string(r)?),
            (4, 2) => op = read_string(r)?,
            (_, w) => r.skip_value(w)?,
        }
    }
    if op == "MatMulInteger" {
        for i in [1usize, 3] {
            if let Some(name) = inputs.get(i).filter(|n| !n.is_empty()) {
                scan.weights.insert(name.clone());
            }
        }
    }
    Ok(())
}

fn scan_entry(r: &mut Reader, end: u64) -> Result<(String, String)> {
    let (mut k, mut v) = (String::new(), String::new());
    while r.pos < end {
        let key = r.varint()?;
        match (key >> 3, key & 7) {
            (1, 2) => k = read_string(r)?,
            (2, 2) => v = read_string(r)?,
            (_, w) => r.skip_value(w)?,
        }
    }
    Ok((k, v))
}

fn scan_tensor(r: &mut Reader, end: u64) -> Result<Tensor> {
    let mut t = Tensor::default();
    while r.pos < end {
        let tag_at = r.pos;
        let key = r.varint()?;
        match (key >> 3, key & 7) {
            (5, 2) => {
                debug_assert_eq!(r.pos - tag_at, 1);
                let n = r.varint()?;
                t.int32_packed = Some((tag_at, r.pos, n));
                r.skip(n)?;
            }
            (2, 0) => {
                t.data_type_at = Some(r.pos);
                t.data_type = r.varint()?;
            }
            (8, 2) => t.name = read_string(r)?,
            (9, 2) => {
                let n = r.varint()?;
                t.raw = Some((r.pos, n));
                r.skip(n)?;
            }
            (13, 2) => {
                let n = r.varint()?;
                let e = r.pos + n;
                let (k, v) = scan_entry(r, e)?;
                t.external.insert(k, v);
            }
            (_, w) => r.skip_value(w)?,
        }
    }
    Ok(t)
}

fn scan_graph(r: &mut Reader, end: u64, scan: &mut Scan) -> Result<()> {
    while r.pos < end {
        let key = r.varint()?;
        match (key >> 3, key & 7) {
            (1, 2) => {
                let n = r.varint()?;
                let e = r.pos + n;
                scan_node(r, e, scan)?;
            }
            (5, 2) => {
                let n = r.varint()?;
                let e = r.pos + n;
                scan.tensors.push(scan_tensor(r, e)?);
            }
            (_, w) => r.skip_value(w)?,
        }
    }
    Ok(())
}

fn scan_model(path: &Path) -> Result<Scan> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let len = file.metadata()?.len();
    let mut r = Reader { r: BufReader::with_capacity(1 << 16, file), pos: 0 };
    let mut scan = Scan::default();
    while r.pos < len {
        let key = r.varint()?;
        match (key >> 3, key & 7) {
            (7, 2) => {
                let n = r.varint()?;
                let e = r.pos + n;
                scan_graph(&mut r, e, &mut scan)?;
            }
            (_, w) => r.skip_value(w)?,
        }
    }
    Ok(scan)
}

/// Flip the top bit of `len` bytes at `offset`.
fn flip(file: &mut File, offset: u64, len: u64) -> Result<()> {
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    while done < len {
        let n = (len - done).min(buf.len() as u64) as usize;
        file.seek(SeekFrom::Start(offset + done))?;
        file.read_exact(&mut buf[..n])?;
        for b in &mut buf[..n] {
            *b ^= 0x80;
        }
        file.seek(SeekFrom::Start(offset + done))?;
        file.write_all(&buf[..n])?;
        done += n as u64;
    }
    Ok(())
}

/// Patch `model` (and the external data files it names, relative to its folder).
/// Returns how many tensors changed; 0 when it was already patched.
pub fn patch(model: &Path) -> Result<usize> {
    let scan = scan_model(model)?;
    let dir = model.parent().map(Path::to_path_buf).unwrap_or_default();
    let targets: Vec<&Tensor> = scan
        .tensors
        .iter()
        .filter(|t| t.data_type == INT8 && scan.weights.contains(&t.name))
        .collect();
    if targets.is_empty() {
        return Ok(0);
    }

    let mut model_file = OpenOptions::new().read(true).write(true).open(model)?;
    let mut externals: HashMap<PathBuf, File> = HashMap::new();
    for t in &targets {
        // Bytes first: if this is interrupted, the tensor is still marked INT8 and is
        // flipped again on the next run, so a half-patched file is never left looking done.
        if let Some((off, len)) = t.raw {
            flip(&mut model_file, off, len)?;
        } else if let Some((tag_at, off, len)) = t.int32_packed {
            // Only all-zero zero points (one 0x00 byte per value) fit in place.
            let mut tag = [0u8; 1];
            model_file.seek(SeekFrom::Start(tag_at))?;
            model_file.read_exact(&mut tag)?;
            if tag[0] != TAG_INT32_PACKED {
                return Err(anyhow!("{}: unexpected zero point encoding", t.name));
            }
            let mut data = vec![0u8; len as usize];
            model_file.seek(SeekFrom::Start(off))?;
            model_file.read_exact(&mut data)?;
            if data.iter().any(|&b| b != 0) {
                return Err(anyhow!("{}: non-zero 8-bit zero point; this patch only handles zeros", t.name));
            }
            model_file.seek(SeekFrom::Start(off))?;
            model_file.write_all(&vec![0x80u8; len as usize])?;
            model_file.seek(SeekFrom::Start(tag_at))?;
            model_file.write_all(&[TAG_RAW])?;
        } else if let Some(location) = t.external.get("location") {
            let off: u64 = t.external.get("offset").and_then(|v| v.parse().ok()).unwrap_or(0);
            let len: u64 = t
                .external
                .get("length")
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| anyhow!("{}: external tensor without a length", t.name))?;
            let path = dir.join(location);
            let file = match externals.entry(path.clone()) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => e.insert(
                    OpenOptions::new().read(true).write(true).open(&path).with_context(|| format!("open {}", path.display()))?,
                ),
            };
            flip(file, off, len)?;
        } else {
            return Err(anyhow!("{}: 8-bit weights stored in a form this patch does not handle", t.name));
        }
        let at = t.data_type_at.ok_or_else(|| anyhow!("{}: no data_type", t.name))?;
        model_file.seek(SeekFrom::Start(at))?;
        model_file.write_all(&[UINT8])?;
    }
    model_file.sync_all()?;
    for f in externals.values() {
        f.sync_all()?;
    }
    Ok(targets.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                break;
            }
            out.push(b | 0x80);
        }
    }
    fn field(n: u64, wire: u64, out: &mut Vec<u8>) {
        varint((n << 3) | wire, out);
    }
    fn bytes_field(n: u64, data: &[u8], out: &mut Vec<u8>) {
        field(n, 2, out);
        varint(data.len() as u64, out);
        out.extend_from_slice(data);
    }

    /// A model with one MatMulInteger whose weight and zero point are inline INT8.
    fn tiny_model() -> Vec<u8> {
        let mut node = Vec::new();
        for i in ["x_q", "w", "x_zp", "w_zp"] {
            bytes_field(1, i.as_bytes(), &mut node);
        }
        bytes_field(4, b"MatMulInteger", &mut node);
        let tensor = |name: &str, data: &[u8]| {
            let mut t = Vec::new();
            field(2, 0, &mut t);
            varint(INT8, &mut t);
            bytes_field(8, name.as_bytes(), &mut t);
            bytes_field(9, data, &mut t);
            t
        };
        let mut graph = Vec::new();
        bytes_field(1, &node, &mut graph);
        bytes_field(5, &tensor("w", &[0x00, 0x7f, 0x80, 0xff]), &mut graph);
        let mut zp = Vec::new();
        field(2, 0, &mut zp);
        varint(INT8, &mut zp);
        bytes_field(8, b"w_zp", &mut zp);
        bytes_field(5, &[0x00, 0x00, 0x00], &mut zp);
        bytes_field(5, &zp, &mut graph);
        bytes_field(5, &tensor("other", &[0x01]), &mut graph);
        let mut model = Vec::new();
        field(1, 0, &mut model);
        varint(8, &mut model);
        bytes_field(7, &graph, &mut model);
        model
    }

    #[test]
    fn patches_weights_once_and_leaves_other_tensors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.onnx");
        let original = tiny_model();
        std::fs::write(&path, &original).unwrap();

        assert_eq!(patch(&path).unwrap(), 2);
        let after = std::fs::read(&path).unwrap();
        assert_eq!(after.len(), original.len());
        // int8 0, 127, -128, -1 -> uint8 128, 255, 0, 127
        assert!(after.windows(4).any(|w| w == [0x80, 0xff, 0x00, 0x7f]));
        let scan = scan_model(&path).unwrap();
        let zp = scan.tensors.iter().find(|t| t.name == "w_zp").unwrap();
        assert!(zp.int32_packed.is_none());
        let (off, len) = zp.raw.unwrap();
        assert_eq!(&after[off as usize..(off + len) as usize], &[0x80, 0x80, 0x80]);
        let ty = |n: &str| scan.tensors.iter().find(|t| t.name == n).unwrap().data_type;
        assert_eq!((ty("w"), ty("w_zp"), ty("other")), (2, 2, INT8));

        assert_eq!(patch(&path).unwrap(), 0);
        assert_eq!(std::fs::read(&path).unwrap(), after);
    }
}
