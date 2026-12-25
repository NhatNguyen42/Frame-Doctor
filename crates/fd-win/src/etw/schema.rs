//! Finds where each field sits inside an event.
//!
//! Windows ships a description of every event it can log. Reading the layout from there, instead
//! of hard-coding it, is what lets this keep working when a Windows update adds a field.

use std::collections::HashMap;

use windows_sys::Win32::System::Diagnostics::Etw::*;

/// A read-only view of one event's data.
#[derive(Clone, Copy)]
pub struct Ev<'a> {
    pub rec: &'a EVENT_RECORD,
    pub data: &'a [u8],
}

impl<'a> Ev<'a> {
    /// # Safety
    /// `rec` must be an event Windows is currently delivering to us.
    pub unsafe fn new(rec: &'a EVENT_RECORD) -> Self {
        let data = if rec.UserData.is_null() || rec.UserDataLength == 0 {
            &[][..]
        } else {
            // SAFETY: Windows guarantees UserDataLength bytes at UserData during the callback.
            unsafe { std::slice::from_raw_parts(rec.UserData as *const u8, rec.UserDataLength as usize) }
        };
        Ev { rec, data }
    }

    #[inline]
    pub fn id(&self) -> u16 {
        self.rec.EventHeader.EventDescriptor.Id
    }
    #[inline]
    pub fn opcode(&self) -> u8 {
        self.rec.EventHeader.EventDescriptor.Opcode
    }
    #[inline]
    pub fn version(&self) -> u8 {
        self.rec.EventHeader.EventDescriptor.Version
    }
    #[inline]
    pub fn time(&self) -> i64 {
        self.rec.EventHeader.TimeStamp
    }
    #[inline]
    pub fn pid(&self) -> u32 {
        self.rec.EventHeader.ProcessId
    }
    #[inline]
    pub fn tid(&self) -> u32 {
        self.rec.EventHeader.ThreadId
    }
    #[inline]
    pub fn cpu(&self) -> u16 {
        // SAFETY: with per-processor buffers this union always holds the processor index.
        unsafe { self.rec.BufferContext.Anonymous.ProcessorIndex }
    }
    #[inline]
    pub fn ptr_size(&self) -> usize {
        if self.rec.EventHeader.Flags as u32 & EVENT_HEADER_FLAG_32_BIT_HEADER != 0 { 4 } else { 8 }
    }

    #[inline]
    pub fn u8_at(&self, off: usize) -> u8 {
        self.data.get(off).copied().unwrap_or(0)
    }
    #[inline]
    pub fn u32_at(&self, off: usize) -> u32 {
        match self.data.get(off..off + 4) {
            Some(b) => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            None => 0,
        }
    }
    #[inline]
    pub fn u64_at(&self, off: usize) -> u64 {
        match self.data.get(off..off + 8) {
            Some(b) => u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
            None => 0,
        }
    }
    /// A NUL-terminated UTF-16 string that starts at `off`.
    pub fn wstr_at(&self, off: usize) -> String {
        let Some(b) = self.data.get(off..) else { return String::new() };
        let mut v = Vec::with_capacity(b.len() / 2);
        for c in b.chunks_exact(2) {
            let c = u16::from_le_bytes([c[0], c[1]]);
            if c == 0 {
                break;
            }
            v.push(c);
        }
        String::from_utf16_lossy(&v)
    }

    /// A NUL-terminated single-byte string that starts at `off`.
    pub fn ascii_at(&self, off: usize) -> String {
        let Some(b) = self.data.get(off..) else { return String::new() };
        let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..n]).into_owned()
    }

    /// Reads a field as an unsigned number, whatever its width.
    #[inline]
    pub fn num(&self, f: Field) -> u64 {
        let o = f.off as usize;
        match f.size {
            8 => self.u64_at(o),
            4 => self.u32_at(o) as u64,
            2 => self.data.get(o..o + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as u64),
            1 => self.u8_at(o) as u64,
            _ => 0,
        }
    }
    /// Element `i` of an array field.
    #[inline]
    pub fn elem(&self, f: Field, i: usize) -> u64 {
        self.num(Field { off: f.off + (i * f.size as usize) as u32, ..f })
    }
}

/// Where a field is. `size` is the width of one element, `count` how many there are.
#[derive(Clone, Copy, Debug, Default)]
pub struct Field {
    pub off: u32,
    pub size: u8,
    pub count: u16,
}

impl Field {
    pub fn found(&self) -> bool {
        self.size != 0
    }
}

#[derive(Clone, Copy, Debug)]
enum Num {
    Fixed(u16),
    FromProp(u16),
}

#[derive(Clone, Debug)]
struct Prop {
    name: String,
    in_type: u16,
    len: Num,
    count: Num,
}

#[derive(Debug, Default)]
struct Schema {
    props: Vec<Prop>,
}

const MAX_FIELDS: usize = 6;

struct Layout {
    schema: Schema,
    want: Vec<Option<usize>>,
    /// Set when no field we want sits behind variable-length data.
    fixed: Option<[Field; MAX_FIELDS]>,
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct Key {
    provider: u32,
    id: u16,
    opcode: u8,
    version: u8,
    ptr32: bool,
}

#[derive(Default)]
pub struct Decoder {
    layouts: HashMap<Key, Layout>,
}

impl Decoder {
    /// Locates the fields named in `want` (at most six). Missing ones come back with size 0.
    pub fn fields(&mut self, ev: &Ev, want: &[&str]) -> [Field; MAX_FIELDS] {
        debug_assert!(want.len() <= MAX_FIELDS);
        let h = &ev.rec.EventHeader;
        let key = Key {
            provider: h.ProviderId.data1,
            id: ev.id(),
            opcode: ev.opcode(),
            version: ev.version(),
            ptr32: ev.ptr_size() == 4,
        };
        let layout = self.layouts.entry(key).or_insert_with(|| {
            let schema = load_schema(ev).unwrap_or_default();
            let want: Vec<_> = want.iter().map(|w| schema.props.iter().position(|p| p.name == *w)).collect();
            let fixed = fixed_offsets(&schema, &want, ev.ptr_size());
            Layout { schema, want, fixed }
        });
        match &layout.fixed {
            Some(f) => *f,
            None => walk(&layout.schema, &layout.want, ev),
        }
    }
}

const IN_UNICODE: u16 = 1;
const IN_ANSI: u16 = 2;

fn type_size(in_type: u16, ptr: usize) -> Option<usize> {
    Some(match in_type {
        3 | 4 => 1,
        5 | 6 => 2,
        7 | 8 | 11 | 13 | 20 => 4,
        9 | 10 | 12 | 17 | 21 => 8,
        15 | 18 => 16,
        16 => ptr,
        _ => return None,
    })
}

fn fixed_offsets(s: &Schema, want: &[Option<usize>], ptr: usize) -> Option<[Field; MAX_FIELDS]> {
    let last = want.iter().flatten().copied().max().unwrap_or(0);
    let mut off = 0usize;
    let mut out = [Field::default(); MAX_FIELDS];
    for (i, p) in s.props.iter().enumerate() {
        if i > last {
            break;
        }
        let Num::Fixed(count) = p.count else { return None };
        let size = type_size(p.in_type, ptr)?;
        for (slot, w) in want.iter().enumerate() {
            if *w == Some(i) {
                out[slot] = Field { off: off as u32, size: size as u8, count };
            }
        }
        off += size * count as usize;
    }
    Some(out)
}

fn walk(s: &Schema, want: &[Option<usize>], ev: &Ev) -> [Field; MAX_FIELDS] {
    let mut out = [Field::default(); MAX_FIELDS];
    let ptr = ev.ptr_size();
    let last = want.iter().flatten().copied().max().unwrap_or(0);
    // Numbers seen so far, because array lengths refer back to them.
    let mut nums = [0u64; 64];
    let mut off = 0usize;
    for (i, p) in s.props.iter().enumerate() {
        if i > last {
            break;
        }
        let get = |n: Num, nums: &[u64; 64]| match n {
            Num::Fixed(v) => v as usize,
            Num::FromProp(j) => nums.get(j as usize).copied().unwrap_or(0) as usize,
        };
        let count = get(p.count, &nums);
        let (size, total) = match type_size(p.in_type, ptr) {
            Some(sz) => (sz, sz * count),
            None => {
                let len = match p.in_type {
                    IN_UNICODE => match p.len {
                        Num::Fixed(0) => (ev.wstr_len(off) + 1) * 2,
                        n => get(n, &nums) * 2,
                    },
                    IN_ANSI => match p.len {
                        Num::Fixed(0) => ev.data.get(off..).map_or(0, |b| b.iter().position(|&c| c == 0).map_or(b.len(), |n| n + 1)),
                        n => get(n, &nums),
                    },
                    // Security identifiers: 8 bytes plus 4 for each part.
                    19 => 8 + 4 * ev.u8_at(off + 1) as usize,
                    _ => get(p.len, &nums),
                };
                (0, len)
            }
        };
        let f = Field { off: off as u32, size: size as u8, count: count.min(u16::MAX as usize) as u16 };
        if i < nums.len() && size != 0 && count == 1 {
            nums[i] = ev.num(f);
        }
        for (slot, w) in want.iter().enumerate() {
            if *w == Some(i) {
                out[slot] = f;
            }
        }
        off += total;
        if off > ev.data.len() {
            break;
        }
    }
    out
}

impl Ev<'_> {
    fn wstr_len(&self, off: usize) -> usize {
        self.data.get(off..).map_or(0, |b| b.chunks_exact(2).take_while(|c| c[0] != 0 || c[1] != 0).count())
    }
}

/// The full field list of an event as text, for development.
pub fn describe(ev: &Ev) -> String {
    let Some(s) = load_schema(ev) else { return "?".into() };
    let mut off = Some(0usize);
    let mut out = Vec::new();
    for p in &s.props {
        let size = type_size(p.in_type, ev.ptr_size());
        out.push(format!("{}@{}:t{}{}", p.name, off.map_or("?".into(), |o| o.to_string()), p.in_type, match p.count {
            Num::Fixed(1) => String::new(),
            Num::Fixed(n) => format!("[{n}]"),
            Num::FromProp(j) => format!("[{}]", s.props.get(j as usize).map_or("?", |p| p.name.as_str())),
        }));
        off = match (off, size, p.count) {
            (Some(o), Some(sz), Num::Fixed(n)) => Some(o + sz * n as usize),
            _ => None,
        };
    }
    out.join(", ")
}

fn load_schema(ev: &Ev) -> Option<Schema> {
    let mut size = 0u32;
    // SAFETY: first call asks for the size only.
    unsafe { TdhGetEventInformation(ev.rec, 0, std::ptr::null(), std::ptr::null_mut(), &mut size) };
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u64; size as usize / 8 + 1];
    let base = buf.as_mut_ptr() as *mut u8;
    // SAFETY: the buffer is at least `size` bytes and 8-byte aligned.
    let st = unsafe { TdhGetEventInformation(ev.rec, 0, std::ptr::null(), base as *mut TRACE_EVENT_INFO, &mut size) };
    if st != 0 {
        return None;
    }
    // SAFETY: Windows filled the structure; the property array has PropertyCount entries.
    unsafe {
        let info = &*(base as *const TRACE_EVENT_INFO);
        let arr = std::slice::from_raw_parts(info.EventPropertyInfoArray.as_ptr(), info.TopLevelPropertyCount as usize);
        let props = arr
            .iter()
            .map(|p| {
                let flags = p.Flags as u32;
                let is_struct = flags & 1 != 0;
                Prop {
                    name: crate::util::from_wide_ptr(base.add(p.NameOffset as usize) as *const u16),
                    // Structures inside events are not used by anything we read; 0 marks them as unknown.
                    in_type: if is_struct { 0 } else { p.Anonymous1.nonStructType.InType },
                    len: if flags & 2 != 0 { Num::FromProp(p.Anonymous3.lengthPropertyIndex) } else { Num::Fixed(p.Anonymous3.length) },
                    count: if flags & 4 != 0 { Num::FromProp(p.Anonymous2.countPropertyIndex) } else { Num::Fixed(p.Anonymous2.count.max(1)) },
                }
            })
            .collect();
        Some(Schema { props })
    }
}
