//! Little-endian byte reading and transport frames (u16 opcode + payload).

use anyhow::{bail, Result};

pub struct Rd<'a> {
    p: &'a [u8],
    pub o: usize,
}

impl<'a> Rd<'a> {
    pub fn new(p: &'a [u8]) -> Self {
        Self { p, o: 0 }
    }
    pub fn at(p: &'a [u8], o: usize) -> Self {
        Self { p, o }
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.o + n > self.p.len() {
            bail!("truncated: need {n} at {} of {}", self.o, self.p.len());
        }
        let s = &self.p[self.o..self.o + n];
        self.o += n;
        Ok(s)
    }
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into()?))
    }
    pub fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_le_bytes(self.take(2)?.try_into()?))
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into()?))
    }
    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }
    pub fn f32(&mut self) -> Result<f32> {
        let v = f32::from_le_bytes(self.take(4)?.try_into()?);
        if !v.is_finite() {
            bail!("non-finite float at {}", self.o - 4);
        }
        Ok(v)
    }
    /// `[u16 len][UTF-8]`.
    pub fn str(&mut self) -> Result<String> {
        let n = self.u16()? as usize;
        Ok(String::from_utf8(self.take(n)?.to_vec())?)
    }
    /// `[u16 len][bytes]` read as Latin-1 (player names in peer rows).
    pub fn str_latin1(&mut self) -> Result<String> {
        let n = self.u16()? as usize;
        Ok(self.take(n)?.iter().map(|&b| b as char).collect())
    }
    pub fn skip_str(&mut self) -> Result<()> {
        let n = self.u16()? as usize;
        self.take(n)?;
        Ok(())
    }
    pub fn left(&self) -> usize {
        self.p.len() - self.o
    }
    pub fn done(&self) -> Result<()> {
        if self.o != self.p.len() {
            bail!("{} trailing bytes", self.p.len() - self.o);
        }
        Ok(())
    }
}

pub fn frame(op: u16, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(2 + payload.len());
    v.extend_from_slice(&op.to_le_bytes());
    v.extend_from_slice(payload);
    v
}

/// The standard 16-byte position block: `[u16 region][f32 x][f32 y][f32 z][u16 heading]`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pos {
    pub region: u16,
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Pos {
    pub fn read(r: &mut Rd) -> Result<(Pos, u16)> {
        let region = r.u16()?;
        let (x, y, z) = (r.f32()?, r.f32()?, r.f32()?);
        let heading = r.u16()?;
        Ok((Pos { region, x, y, z }, heading))
    }
    /// World-space distance on the ground plane; None across dungeon/outdoor spaces.
    pub fn dist(&self, o: &Pos) -> Option<f32> {
        let dungeon = |r: u16| r & 0x8000 != 0;
        if dungeon(self.region) || dungeon(o.region) {
            if self.region != o.region {
                return None;
            }
            return Some(((self.x - o.x).powi(2) + (self.z - o.z).powi(2)).sqrt());
        }
        let gx = |p: &Pos| (p.region & 0xff) as f32 * 1920.0 + p.x;
        let gz = |p: &Pos| ((p.region >> 8) & 0x7f) as f32 * 1920.0 + p.z;
        Some(((gx(self) - gx(o)).powi(2) + (gz(self) - gz(o)).powi(2)).sqrt())
    }
}
